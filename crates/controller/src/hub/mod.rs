//! One owner's live state: every agent's sessions, the declared agents, the UI state feed,
//! session subscription fan-out, connected UI clients and their focus, and the event bus.
//!
//! The state sits behind one `std::sync::Mutex` that is never held across an `.await`. Store
//! writes that produce feed events run under it too (lock order: hub, then store), so the feed
//! order matches the store's. Subsystems react to changes through the [`bus`] instead of
//! adding state here.
//!
//! Everything about a session is keyed by its agent too: the agent comes from the link the
//! session arrived on ([`sessions`]), and calls about a session go to that agent's link only.

mod agents;
mod bus;
mod clients;
mod credentials;
mod feed;
mod held;
mod sessions;
mod terminals;
#[cfg(test)]
pub(crate) mod tests;
mod timeline;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use controlroom_protocol::agentd::SessionEventsParams;
use controlroom_protocol::error::Resource;
use controlroom_protocol::ids::{
    AgentId, ContactGrantId, DeviceId, ScheduleId, SessionId, SubscriptionId, TaskId,
};
use controlroom_protocol::session::SessionSummary;
use controlroom_protocol::ui::notifications::{SessionEvents, StateEvents};
use controlroom_protocol::ui::{
    Device, Schedule, StateChange, StateEvent, StateEventsParams, StateSnapshot, Task,
};
use controlroom_protocol::{ErrorData, RpcError};
use tokio::sync::{Notify, broadcast, watch};
use tokio::time::Instant;

pub(crate) use agents::{Agents, Rest};
pub(crate) use bus::BusEvent;
pub use clients::CloseReason;
pub(crate) use clients::{ClientEntry, ClientId, ClientSink, Credentials, Focus, close_once};
pub(crate) use held::deliver_read_marks;
pub(crate) use sessions::{SessionChange, SessionEntry, Sessions};
pub(crate) use terminals::{TerminalEntry, TerminalRoute};
pub(crate) use timeline::{Delivery, Fanout, JoinPlan, TimelineKey};

use crate::agentd::client::DaemonClient;
use crate::config::Services;
use crate::errors::{internal, invalid_params, not_found, store_error};
use crate::limits::BoundedSummary;
use crate::store::{OwnerId, OwnerRepo};

/// The hub's mutable state.
pub(crate) struct HubState {
    /// The UI state feed.
    pub feed: feed::StateFeed,
    /// Every agent's sessions.
    pub sessions: Sessions,
    /// The declared agents, by name.
    pub agents: Agents,
    pub clients: HashMap<ClientId, ClientEntry>,
    pub timelines: HashMap<TimelineKey, Fanout>,
    /// Which agent owns each terminal.
    terminal_owners: terminals::TerminalOwners,
    /// Attached terminal streams.
    terminal_streams: HashMap<ClientId, TerminalEntry>,
    bus: broadcast::Sender<BusEvent>,
    /// Changes whenever an agent's state does (or it is no longer declared): calls held for an
    /// agent to wake watch it.
    agents_changed: watch::Sender<()>,
}

/// One owner's hub.
pub(crate) struct Hub {
    pub owner: OwnerId,
    pub services: Arc<Services>,
    state: Mutex<HubState>,
    /// Saves the sessions' summaries one save at a time, so an older one can't land last.
    saving: Mutex<()>,
    /// Fires the owner's schedules.
    pub scheduler: crate::schedules::Scheduler,
    /// Makes the agent manager look at the agents now.
    pub agents_wake: Arc<Notify>,
    /// The agent manager task.
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    next_client: AtomicU64,
}

impl Hub {
    /// Starts the notifier, the scheduler and the agent manager.
    pub(crate) fn start(services: Arc<Services>, owner: OwnerId) -> Result<Arc<Self>, RpcError> {
        services.store.ensure_owner(&owner).map_err(store_error)?;
        let owned = services
            .store
            .owner(&owner)
            .session_agents()
            .list()
            .map_err(store_error)?;
        let (bus, _) = broadcast::channel(bus::BUS_CAPACITY);
        let hub = Arc::new(Self {
            owner,
            services: services.clone(),
            state: Mutex::new(HubState {
                feed: feed::StateFeed::new(feed::RETAINED_CHANGES),
                sessions: Sessions::new(owned),
                agents: BTreeMap::new(),
                clients: HashMap::new(),
                timelines: HashMap::new(),
                terminal_owners: terminals::TerminalOwners::default(),
                terminal_streams: HashMap::new(),
                bus,
                agents_changed: watch::Sender::new(()),
            }),
            saving: Mutex::new(()),
            scheduler: crate::schedules::Scheduler::default(),
            agents_wake: Arc::default(),
            tasks: Mutex::new(Vec::new()),
            next_client: AtomicU64::new(1),
        });
        if let Some(push) = services.push.clone() {
            let events = hub.subscribe_bus();
            tokio::spawn(crate::notify::run(Arc::downgrade(&hub), push, events));
        }
        hub.scheduler.start(&hub);
        let manager = tokio::spawn(crate::agents::run(Arc::downgrade(&hub)));
        *hub.tasks.lock().unwrap_or_else(|p| p.into_inner()) = vec![manager];
        Ok(hub)
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The owner's store repositories.
    pub(crate) fn repo(&self) -> OwnerRepo<'_> {
        self.services.store.owner(&self.owner)
    }

    /// Subscribes to the event bus.
    pub(crate) fn subscribe_bus(&self) -> broadcast::Receiver<BusEvent> {
        self.lock().bus.subscribe()
    }

    /// Stops the scheduler and the agent manager (and with it the links), saves the sessions'
    /// summaries, and closes every UI client and terminal stream.
    pub(crate) async fn shutdown(&self) {
        self.scheduler.stop().await;
        for task in self
            .tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
        {
            task.abort();
        }
        self.save_summaries(None);
        let mut st = self.lock();
        for client in st.clients.values() {
            client.sink.close(CloseReason::Shutdown);
        }
        for stream in st.terminal_streams.values() {
            close_once(&stream.close, CloseReason::Shutdown);
        }
        for agent in st.agents.values_mut() {
            if let Some(client) = agent.client.take() {
                client.close();
            }
        }
    }

    /// A cached session with its agent.
    pub(crate) fn session(&self, session: SessionId) -> Option<SessionEntry> {
        self.lock().sessions.get(session).cloned()
    }

    /// Applies a batch of `agent`'s session changes (from its intake): activity of the agent,
    /// for the idle policy.
    pub(crate) fn apply_sessions(&self, agent: &AgentId, changes: Vec<(SessionId, SessionChange)>) {
        let max = self.services.tuning.max_sessions_per_agent;
        let mut st = self.lock();
        if let Some(entry) = st.agents.get_mut(agent) {
            entry.last_active = self.services.tuning.clock.now();
        }
        st.apply_sessions(&self.repo(), max, agent, changes);
    }

    /// A session `agent`'s daemon just created (its answer to `session.create`): the agent's
    /// from now on, unless its feed brought it first.
    pub(crate) fn session_created(&self, agent: &AgentId, summary: &SessionSummary) {
        if self.lock().sessions.get(summary.id).is_none()
            && let Some(bounded) = BoundedSummary::new(summary.clone())
        {
            let change = SessionChange::Upsert(Box::new(bounded));
            self.apply_sessions(agent, vec![(summary.id, change)]);
        }
    }

    /// Routes `agent`'s session subscription events to its fanout.
    pub(crate) fn timeline_events(&self, agent: &AgentId, p: &SessionEventsParams) {
        let st = &mut *self.lock();
        let key = st
            .timelines
            .iter()
            .find(|(k, f)| k.agent == *agent && f.daemon_sub() == Some(p.subscription_id))
            .map(|(k, _)| k.clone());
        if let Some(key) = key {
            let deliveries = st
                .timelines
                .get_mut(&key)
                .map(|f| f.deliver(p))
                .unwrap_or_default();
            st.send_timeline(&key, deliveries);
        }
    }

    // --- Agents -------------------------------------------------------------------------------

    /// `agent`'s daemon said hello: its feed isn't in sync until its subscription's result is
    /// applied.
    pub(crate) fn agent_connected(&self, agent: &AgentId, client: DaemonClient) {
        let mut st = self.lock();
        let Some(entry) = st.agents.get_mut(agent) else {
            client.close();
            return;
        };
        let now = self.services.tuning.clock.now();
        entry.client = Some(client);
        entry.feed_synced = false;
        entry.incompatible = None;
        entry.last_active = now;
        // It is back after all.
        if matches!(entry.rest, Rest::NotWoken(_)) {
            st.set_rest(&self.repo(), agent, Rest::Awake, now);
        }
        st.refresh_agent(agent);
        let _ = st.bus.send(BusEvent::Agent { connected: true });
    }

    /// `agent`'s daemon connection `client` is gone (a newer one is left alone).
    pub(crate) fn agent_disconnected(&self, agent: &AgentId, client: &DaemonClient) {
        let mut st = self.lock();
        let current = st.agents.get(agent).is_some_and(|entry| {
            entry
                .client
                .as_ref()
                .is_some_and(|c| c.same_connection(client))
        });
        if current {
            st.drop_connection(agent);
        }
    }

    /// `agent`'s link ended (the manager relinks it): its connection, if any, goes with it.
    pub(crate) fn link_ended(&self, agent: &AgentId) {
        self.lock().drop_connection(agent);
    }

    /// `agent`'s sessions feed caught up with its daemon's subscription (see
    /// [`crate::agentd::intake`]).
    pub(crate) fn feed_synced(&self, agent: &AgentId, intake: &crate::agentd::intake::Intake) {
        let mut st = self.lock();
        if !intake.take_synced() {
            return;
        }
        let Some(entry) = st.agents.get_mut(agent) else {
            return;
        };
        if entry.client.is_some() {
            entry.feed_synced = true;
            entry.feed_error = None;
            // A waking agent is back: the calls it holds go through.
            if matches!(entry.rest, Rest::Waking { .. }) {
                tracing::info!(%agent, "the agent woke");
                let now = self.services.tuning.clock.now();
                st.set_rest(&self.repo(), agent, Rest::Awake, now);
            }
            st.refresh_agent(agent);
        }
    }

    /// `agent`'s sessions feed can't be taken (its subscription's result is over the link's
    /// line limit): the agent is failed until its feed syncs.
    pub(crate) fn agent_feed_failed(&self, agent: &AgentId, why: &str) {
        tracing::warn!(%agent, "{why}");
        let mut st = self.lock();
        if let Some(entry) = st.agents.get_mut(agent) {
            entry.feed_error = Some(why.to_owned());
            st.refresh_agent(agent);
        }
    }

    /// `agent`'s daemon refused this controller's protocol: the agent is failed until it
    /// connects, and the manager looks at it now (a newer configuration restarts it).
    pub(crate) fn agent_incompatible(&self, agent: &AgentId, why: String) {
        let mut st = self.lock();
        if let Some(entry) = st.agents.get_mut(agent) {
            if entry.incompatible.as_ref() != Some(&why) {
                tracing::warn!(%agent, "{why}");
            }
            entry.incompatible = Some(why);
            st.refresh_agent(agent);
        }
        self.agents_wake.notify_one();
    }

    /// Saves the summaries of `agent`'s sessions (or every agent's) that changed since they
    /// were last saved.
    pub(crate) fn save_summaries(&self, agent: Option<&AgentId>) {
        let _one_at_a_time = self.saving.lock().unwrap_or_else(|p| p.into_inner());
        let summaries = self.lock().sessions.take_unsaved(agent);
        if summaries.is_empty() {
            return;
        }
        if let Err(e) = self.repo().session_agents().save_summaries(&summaries) {
            tracing::warn!(error = %e, "saving the sessions' summaries");
        }
    }

    /// Serializes session subscription changes on `agent`'s daemon (one agent's slow daemon
    /// doesn't hold up the others'). An agent no longer declared gets a lock of its own.
    pub(crate) fn subscription_lock(&self, agent: &AgentId) -> Arc<tokio::sync::Mutex<()>> {
        self.lock()
            .agents
            .get(agent)
            .map(|a| a.subscription_lock.clone())
            .unwrap_or_default()
    }

    /// `agent`'s daemon connection, or why a call to the agent can't go through (an agent that
    /// isn't declared is `invalid_params`). It never wakes a sleeping agent: calls addressed to
    /// an agent take [`Self::agent_ready`].
    pub(crate) fn agent_client(&self, agent: &AgentId) -> Result<DaemonClient, RpcError> {
        self.lock()
            .agents
            .get(agent)
            .ok_or_else(|| invalid_params(format!("no agent {agent} is declared")))?
            .connection()
    }

    /// The agent a session runs on, or `unknown_session`.
    pub(crate) fn session_agent(&self, session: SessionId) -> Result<AgentId, RpcError> {
        self.lock()
            .sessions
            .agent_of(session)
            .cloned()
            .ok_or_else(|| {
                RpcError::new(
                    ErrorData::UnknownSession { id: session },
                    format!("no agent has session {session}"),
                )
            })
    }

    /// The connection to the daemon of the agent a session runs on, waking it if it sleeps
    /// ([`Self::agent_ready`]).
    pub(crate) async fn session_ready(
        self: &Arc<Self>,
        session: SessionId,
    ) -> Result<(AgentId, DaemonClient), RpcError> {
        let agent = self.session_agent(session)?;
        let client = self.agent_ready(&agent).await?;
        Ok((agent, client))
    }

    /// Every agent's daemon connection that is up.
    pub(crate) fn connected_agents(&self) -> Vec<(AgentId, DaemonClient)> {
        self.lock()
            .agents
            .iter()
            .filter_map(|(name, a)| Some((name.clone(), a.client.clone()?)))
            .collect()
    }

    // --- UI clients ---------------------------------------------------------------------

    /// Registers a UI connection.
    pub(crate) fn add_client(&self, sink: ClientSink, auth_token_hash: Option<String>) -> ClientId {
        let id = ClientId(self.next_client.fetch_add(1, Ordering::Relaxed));
        self.lock().clients.insert(
            id,
            ClientEntry {
                sink,
                state_subs: HashMap::new(),
                focus: None,
                last_input: None,
                credentials: Credentials {
                    device: None,
                    auth_token_hash,
                },
            },
        );
        id
    }

    /// Drops a client's subscriptions and focus; ends session subscriptions nobody needs
    /// anymore.
    pub(crate) fn remove_client(&self, id: ClientId) {
        let ended = {
            let mut st = self.lock();
            let removed = st.clients.remove(&id);
            if removed.is_some_and(|c| c.focus.is_some_and(|f| f.visible)) {
                let _ = st.bus.send(BusEvent::PresenceChanged);
            }
            let mut ended = Vec::new();
            st.timelines.retain(|key, fanout| {
                if fanout.remove_client(id) {
                    ended.extend(fanout.daemon_sub().map(|sub| (key.agent.clone(), sub)));
                    false
                } else {
                    true
                }
            });
            ended
        };
        for (agent, sub) in ended {
            self.unsubscribe(&agent, sub);
        }
    }

    /// Ends a session subscription on `agent`'s daemon in the background.
    pub(crate) fn unsubscribe(&self, agent: &AgentId, sub: SubscriptionId) {
        if let Ok(daemon) = self.agent_client(agent) {
            tokio::spawn(async move {
                let params = controlroom_protocol::agentd::UnsubscribeParams {
                    subscription_id: sub,
                };
                let _ = daemon
                    .call::<controlroom_protocol::agentd::methods::Unsubscribe>(&params)
                    .await;
            });
        }
    }

    /// Closes every UI client and terminal stream whose credentials match `pred`.
    pub(crate) fn close_clients(&self, reason: CloseReason, pred: impl Fn(&Credentials) -> bool) {
        let st = self.lock();
        for client in st.clients.values().filter(|c| pred(&c.credentials)) {
            client.sink.close(reason);
        }
        for stream in st.terminal_streams.values() {
            if pred(&stream.credentials) {
                close_once(&stream.close, reason);
            }
        }
    }

    /// Records what a client shows; the user may have left (hidden or blurred).
    pub(crate) fn set_focus(&self, client: ClientId, focus: Focus) {
        let mut st = self.lock();
        if let Some(entry) = st.clients.get_mut(&client) {
            entry.focus = Some(focus);
            let _ = st.bus.send(BusEvent::PresenceChanged);
        }
    }

    /// Records user input on a client, now.
    pub(crate) fn record_input(&self, client: ClientId) {
        if let Some(entry) = self.lock().clients.get_mut(&client) {
            entry.last_input = Some(Instant::now());
        }
    }

    /// Until when the owner is active, if anyone is now: the latest end of the idle window
    /// (`idle` after the last input) over the visible clients. Hidden, blurred and
    /// disconnected clients don't count.
    pub(crate) fn active_until(&self, idle: Duration) -> Option<Instant> {
        let now = Instant::now();
        self.lock()
            .clients
            .values()
            .filter(|c| c.focus.as_ref().is_some_and(|f| f.visible))
            .filter_map(|c| c.last_input.map(|at| at + idle))
            .filter(|until| *until > now)
            .max()
    }

    /// Devices with a visible client focused on a session.
    pub(crate) fn focused_devices(&self, session: SessionId) -> Vec<DeviceId> {
        self.lock()
            .clients
            .values()
            .filter_map(|c| {
                let f = c.focus.as_ref()?;
                (f.visible && f.session_id == Some(session)).then(|| f.device_id.clone())
            })
            .collect()
    }

    /// Emits a device's current state (or its removal).
    pub(crate) fn device_changed(&self, device: &DeviceId) {
        let mut st = self.lock();
        match self.repo().devices().get(device) {
            Ok(Some(device)) => st.emit_device(device),
            Ok(None) => st.device_removed(device),
            Err(e) => tracing::warn!(error = %e, "reading a device"),
        }
    }

    /// The full state, for a snapshot.
    pub(crate) fn snapshot(&self, st: &HubState) -> Result<StateSnapshot, RpcError> {
        let repo = self.repo();
        Ok(StateSnapshot {
            sessions: st.sessions.feed(),
            tasks: repo.tasks().list().map_err(store_error)?,
            contact_grants: repo.contact_grants().list().map_err(store_error)?,
            schedules: repo.schedules().list().map_err(store_error)?,
            devices: repo.devices().list().map_err(store_error)?,
            agents: st.agents_info(),
        })
    }

    /// A stored task, or `not_found`.
    pub(crate) fn task(&self, id: TaskId) -> Result<Task, RpcError> {
        self.repo()
            .tasks()
            .get(id)
            .map_err(store_error)?
            .ok_or_else(|| not_found(Resource::Task, id))
    }

    // --- Controller data ------------------------------------------------------------------

    /// Emits a task.
    pub(crate) fn emit_task(&self, st: &mut HubState, task: &Task) {
        st.emit(StateEvent::TaskUpserted { task: task.clone() });
    }

    /// Emits a task's removal.
    pub(crate) fn emit_task_removed(&self, st: &mut HubState, task_id: TaskId) {
        st.emit(StateEvent::TaskRemoved { task_id });
    }
}

impl HubState {
    /// Closes and forgets `agent`'s daemon connection: its session subscriptions wait for the
    /// next one, and its feed is no longer in sync.
    pub(crate) fn drop_connection(&mut self, agent: &AgentId) {
        let Some(entry) = self.agents.get_mut(agent) else {
            return;
        };
        entry.feed_synced = false;
        let Some(client) = entry.client.take() else {
            return;
        };
        client.close();
        for (key, fanout) in self.timelines.iter_mut() {
            if key.agent == *agent {
                fanout.disconnected();
            }
        }
        self.refresh_agent(agent);
        let _ = self.bus.send(BusEvent::Agent { connected: false });
    }

    /// Records a change of the state feed and fans it out to its subscriptions.
    pub(crate) fn emit(&mut self, event: StateEvent) {
        let change: StateChange = self.feed.push(event);
        for client in self.clients.values_mut() {
            for (sub, buffer) in client.state_subs.iter_mut() {
                match buffer {
                    Some(buffer) => buffer.push(change.clone()),
                    None => client.sink.notify::<StateEvents>(StateEventsParams {
                        subscription_id: *sub,
                        changes: vec![change.clone()],
                    }),
                }
            }
        }
    }

    /// Emits a device.
    pub(crate) fn emit_device(&mut self, device: Device) {
        self.emit(StateEvent::DeviceUpserted { device });
    }

    /// Emits a device's removal.
    pub(crate) fn device_removed(&mut self, device_id: &DeviceId) {
        self.emit(StateEvent::DeviceRemoved {
            device_id: device_id.clone(),
        });
    }

    /// Emits a schedule.
    pub(crate) fn emit_schedule(&mut self, schedule: &Schedule) {
        self.emit(StateEvent::ScheduleUpserted {
            schedule: schedule.clone(),
        });
    }

    /// Emits a schedule's removal.
    pub(crate) fn emit_schedule_removed(&mut self, schedule_id: ScheduleId) {
        self.emit(StateEvent::ScheduleRemoved { schedule_id });
    }

    /// Emits a contact grant's removal.
    pub(crate) fn emit_contact_grant_removed(&mut self, contact_grant_id: ContactGrantId) {
        self.emit(StateEvent::ContactGrantRemoved { contact_grant_id });
    }

    /// Sends timeline deliveries to their clients.
    pub(crate) fn send_timeline(&self, key: &TimelineKey, deliveries: Vec<Delivery>) {
        for d in deliveries {
            let Some(client) = self.clients.get(&d.client) else {
                continue;
            };
            let params = SessionEventsParams {
                subscription_id: d.subscription_id,
                id: key.session_id,
                head_seq: d.batch.head_seq,
                ops: d.batch.ops,
                raw: d.batch.raw,
                detail: d.batch.detail,
            };
            client.sink.notify::<SessionEvents>(params);
        }
    }
}

/// The error for a request whose connection closed while it ran.
pub(crate) fn client_gone() -> RpcError {
    internal("the connection closed")
}

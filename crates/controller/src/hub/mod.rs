//! One owner's live state: the agent daemon's sessions, the UI state feed, session
//! subscription fan-out, connected UI clients and their focus, and the event bus.
//!
//! The state sits behind one `std::sync::Mutex` that is never held across an `.await`. Store
//! writes that produce feed events run under it too (lock order: hub, then store), so the feed
//! order matches the store's. Subsystems react to changes through the [`bus`] instead of
//! adding state here.

mod bus;
mod clients;
mod feed;
mod global;
mod timeline;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use controlroom_protocol::agentd::SessionEventsParams;
use controlroom_protocol::error::Resource;
use controlroom_protocol::ids::{
    ContactGrantId, DeviceId, ScheduleId, SessionId, SubscriptionId, TaskId,
};
use controlroom_protocol::session::SessionSummary;
use controlroom_protocol::ui::notifications::{SessionEvents, StateEvents};
use controlroom_protocol::ui::{
    AgentLink, Device, Schedule, StateChange, StateEvent, StateEventsParams, StateSnapshot, Task,
};
use controlroom_protocol::{ErrorData, RpcError};
use tokio::sync::broadcast;
use tokio::time::Instant;

pub(crate) use bus::BusEvent;
pub use clients::CloseReason;
pub(crate) use clients::{ClientEntry, ClientId, ClientSink, Credentials, Focus};
pub(crate) use global::GlobalSessions;
pub(crate) use timeline::{Delivery, Fanout, JoinPlan, TimelineKey};

use crate::agentd::client::DaemonClient;
use crate::config::Services;
use crate::errors::{internal, not_found, store_error};
use crate::store::{OwnerId, OwnerRepo};

/// The hub's mutable state.
pub(crate) struct HubState {
    /// The UI state feed.
    pub feed: feed::StateFeed,
    /// The agent daemon's sessions.
    pub global: GlobalSessions,
    /// The connection to the agent daemon, while it is up.
    pub agentd: Option<DaemonClient>,
    /// The agent sessions run on, and whether its daemon is reached.
    pub agent: AgentLink,
    pub clients: HashMap<ClientId, ClientEntry>,
    pub timelines: HashMap<TimelineKey, Fanout>,
    bus: broadcast::Sender<BusEvent>,
}

/// One owner's hub.
pub(crate) struct Hub {
    pub owner: OwnerId,
    pub services: Arc<Services>,
    state: Mutex<HubState>,
    /// Serializes session subscription changes on the agent daemon.
    pub agentd_sub_lock: Arc<tokio::sync::Mutex<()>>,
    /// Fires the owner's schedules.
    pub scheduler: crate::schedules::Scheduler,
    /// The agent daemon link task.
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    next_client: AtomicU64,
}

impl Hub {
    /// Starts the notifier, the scheduler and the agent daemon link.
    pub(crate) fn start(services: Arc<Services>, owner: OwnerId) -> Result<Arc<Self>, RpcError> {
        services.store.ensure_owner(&owner).map_err(store_error)?;
        let (bus, _) = broadcast::channel(bus::BUS_CAPACITY);
        let hub = Arc::new(Self {
            owner,
            services: services.clone(),
            state: Mutex::new(HubState {
                feed: feed::StateFeed::new(feed::RETAINED_CHANGES),
                global: GlobalSessions::default(),
                agentd: None,
                agent: AgentLink {
                    name: services.agent.as_ref().map(|a| a.name.clone()),
                    reachable: false,
                },
                clients: HashMap::new(),
                timelines: HashMap::new(),
                bus,
            }),
            agentd_sub_lock: Arc::default(),
            scheduler: crate::schedules::Scheduler::default(),
            tasks: Mutex::new(Vec::new()),
            next_client: AtomicU64::new(1),
        });
        if let Some(push) = services.push.clone() {
            let events = hub.subscribe_bus();
            tokio::spawn(crate::notify::run(Arc::downgrade(&hub), push, events));
        }
        hub.scheduler.start(&hub);
        let mut tasks = Vec::new();
        if let Some(agent) = services.agent.clone() {
            tasks.push(tokio::spawn(crate::agentd::run(
                Arc::downgrade(&hub),
                agent,
            )));
        }
        *hub.tasks.lock().unwrap_or_else(|p| p.into_inner()) = tasks;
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

    /// Stops the scheduler and the agent daemon link, and closes every UI client.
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
        let mut st = self.lock();
        for client in st.clients.values() {
            client.sink.close(CloseReason::Shutdown);
        }
        if let Some(agentd) = st.agentd.take() {
            agentd.close();
        }
    }

    /// A cached session summary.
    pub(crate) fn session(&self, session: SessionId) -> Option<SessionSummary> {
        self.lock().global.sessions.get(&session).cloned()
    }

    /// Routes a session subscription's events to its fanout.
    pub(crate) fn timeline_events(&self, p: &SessionEventsParams) {
        let st = &mut *self.lock();
        let key = st
            .timelines
            .iter()
            .find(|(_, f)| f.daemon_sub() == Some(p.subscription_id))
            .map(|(k, _)| *k);
        if let Some(key) = key {
            let deliveries = st
                .timelines
                .get_mut(&key)
                .map(|f| f.deliver(p))
                .unwrap_or_default();
            st.send_timeline(key, deliveries);
        }
    }

    // --- The agent daemon -------------------------------------------------------------------

    /// The agent daemon said hello.
    pub(crate) fn agentd_connected(&self, client: DaemonClient) {
        let mut st = self.lock();
        st.agentd = Some(client);
        st.set_reachable(true);
        let _ = st.bus.send(BusEvent::Agentd { connected: true });
    }

    /// The agent daemon connection `client` is gone (a newer one is left alone).
    pub(crate) fn agentd_disconnected(&self, client: &DaemonClient) {
        let mut st = self.lock();
        let current = st
            .agentd
            .as_ref()
            .is_some_and(|c| c.same_connection(client));
        if !current {
            return;
        }
        st.agentd = None;
        st.global.sub = None;
        for fanout in st.timelines.values_mut() {
            fanout.disconnected();
        }
        st.set_reachable(false);
        let _ = st.bus.send(BusEvent::Agentd { connected: false });
    }

    /// The agent daemon connection, or `timeout` (the protocol's answer while it can't be
    /// reached).
    pub(crate) fn agentd(&self) -> Result<DaemonClient, RpcError> {
        self.agentd_client().ok_or_else(agentd_unavailable)
    }

    /// The agent daemon connection, while it is up.
    pub(crate) fn agentd_client(&self) -> Option<DaemonClient> {
        self.lock().agentd.clone()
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
            st.timelines.retain(|_, fanout| {
                if fanout.remove_client(id) {
                    ended.extend(fanout.daemon_sub());
                    false
                } else {
                    true
                }
            });
            ended
        };
        for sub in ended {
            self.unsubscribe(sub);
        }
    }

    /// Ends a session subscription on the agent daemon in the background.
    pub(crate) fn unsubscribe(&self, sub: SubscriptionId) {
        if let Ok(daemon) = self.agentd() {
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

    /// Closes every UI client whose credentials match `pred`.
    pub(crate) fn close_clients(&self, reason: CloseReason, pred: impl Fn(&Credentials) -> bool) {
        let st = self.lock();
        for client in st.clients.values().filter(|c| pred(&c.credentials)) {
            client.sink.close(reason);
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
            sessions: st.global.feed(),
            tasks: repo.tasks().list().map_err(store_error)?,
            contact_grants: repo.contact_grants().list().map_err(store_error)?,
            schedules: repo.schedules().list().map_err(store_error)?,
            devices: repo.devices().list().map_err(store_error)?,
            agent: st.agent.clone(),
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

/// The error while the agent daemon can't be reached.
pub(crate) fn agentd_unavailable() -> RpcError {
    RpcError::new(ErrorData::Timeout, "the agent daemon can't be reached")
}

impl HubState {
    /// Records whether the agent's daemon is reached, emitting the change.
    fn set_reachable(&mut self, reachable: bool) {
        if self.agent.reachable != reachable {
            self.agent.reachable = reachable;
            let agent = self.agent.clone();
            self.emit(StateEvent::AgentChanged { agent });
        }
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
    pub(crate) fn send_timeline(&self, key: TimelineKey, deliveries: Vec<Delivery>) {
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

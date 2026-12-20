//! One user's live state: their UI state feed, session subscription fan-out, connected UI
//! clients and their focus, their read marks, and their event bus.
//!
//! **What the user sees.** The agents live in the fleet (`crate::fleet`), shared by every
//! user's hub; a hub sees the agents its user may use ([`HubState::usable`], kept by the
//! fleet), with their sessions and schedules, plus the user's own tasks (their links to the
//! sessions of those agents only) and devices. Every call is checked against it ([`access`]).
//!
//! The state sits behind one `std::sync::Mutex` that is never held across an `.await`. Store
//! writes that produce feed events run under it too (lock order: the fleet, then the hub, then
//! the store), so the feed order matches the store's. Nothing holding the hub's lock takes the
//! fleet's. Subsystems react to changes through the [`bus`] instead of adding state here.

mod access;
mod bus;
mod clients;
mod feed;
mod read_marks;
mod timeline;

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use controlroom_protocol::RpcError;
use controlroom_protocol::Seq;
use controlroom_protocol::agentd::SessionEventsParams;
use controlroom_protocol::error::Resource;
use controlroom_protocol::ids::{AgentId, DeviceId, SessionId, SubscriptionId, TaskId};
use controlroom_protocol::session::SessionSummary;
use controlroom_protocol::ui::notifications::{SessionEvents, StateEvents};
use controlroom_protocol::ui::{
    Device, StateChange, StateEvent, StateEventsParams, StateSnapshot, Task, UiSessionSummary,
};
use tokio::sync::broadcast;
use tokio::time::Instant;

pub(crate) use bus::{BUS_CAPACITY, BusEvent};
pub use clients::CloseReason;
pub(crate) use clients::{ClientEntry, ClientId, ClientSink, Credentials, Focus, close_once};
pub(crate) use timeline::{Delivery, Fanout, JoinPlan, TimelineKey};

use crate::agentd::client::DaemonClient;
use crate::config::Services;
use crate::errors::{internal, not_found, store_error};
use crate::fleet::{Fleet, FleetState, SessionEntry, Viewer};
use crate::store::{OwnerId, OwnerRepo};

/// The hub's mutable state.
pub(crate) struct HubState {
    /// The UI state feed.
    pub feed: feed::StateFeed,
    pub clients: HashMap<ClientId, ClientEntry>,
    pub timelines: HashMap<TimelineKey, Fanout>,
    /// The agents the user may use: the fleet keeps it current (`crate::fleet::Viewer`).
    pub usable: BTreeSet<AgentId>,
    /// The user is an admin, as of their latest sign-in's groups: the fleet keeps it current.
    pub admin: bool,
    /// The user's read cursor per session (none: nothing read).
    read_marks: HashMap<SessionId, Seq>,
    bus: broadcast::Sender<BusEvent>,
}

/// One user's hub.
pub(crate) struct Hub {
    pub owner: OwnerId,
    pub services: Arc<Services>,
    /// Every agent.
    pub fleet: Arc<Fleet>,
    state: Mutex<HubState>,
    next_client: AtomicU64,
}

impl Hub {
    /// Starts the user's hub (and the notifier) and joins it to the fleet as `viewer`.
    pub(crate) fn start(
        fleet: &Arc<Fleet>,
        owner: OwnerId,
        viewer: Viewer,
    ) -> Result<Arc<Self>, RpcError> {
        let services = fleet.services.clone();
        let read_marks = services
            .store
            .owner(&owner)
            .read_marks()
            .list()
            .map_err(store_error)?
            .into_iter()
            .collect();
        let (bus, _) = broadcast::channel(BUS_CAPACITY);
        let hub = Arc::new(Self {
            owner,
            services: services.clone(),
            fleet: fleet.clone(),
            state: Mutex::new(HubState {
                feed: feed::StateFeed::new(feed::RETAINED_CHANGES),
                clients: HashMap::new(),
                timelines: HashMap::new(),
                usable: BTreeSet::new(),
                admin: false,
                read_marks,
                bus,
            }),
            next_client: AtomicU64::new(1),
        });
        if let Some(push) = services.push.clone() {
            let events = hub.subscribe_bus();
            tokio::spawn(crate::notify::run(Arc::downgrade(&hub), push, events));
        }
        fleet.lock().join(&hub, viewer);
        Ok(hub)
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The user's store repositories.
    pub(crate) fn repo(&self) -> OwnerRepo<'_> {
        self.services.store.owner(&self.owner)
    }

    /// Subscribes to the user's event bus.
    pub(crate) fn subscribe_bus(&self) -> broadcast::Receiver<BusEvent> {
        self.lock().bus.subscribe()
    }

    /// Closes every UI client.
    pub(crate) fn shutdown(&self) {
        for client in self.lock().clients.values() {
            client.sink.close(CloseReason::Shutdown);
        }
    }

    /// A session of an agent the user may use, as the user sees it (their read marks).
    pub(crate) fn session(&self, session: SessionId) -> Option<SessionEntry> {
        let mut entry = self.fleet.session(session)?;
        let st = self.lock();
        if !st.usable.contains(&entry.agent) {
            return None;
        }
        entry.summary = st.overlaid(entry.summary);
        Some(entry)
    }

    /// How many agents the user may use.
    pub(crate) fn agent_count(&self) -> usize {
        self.lock().usable.len()
    }

    /// Routes `agent`'s session subscription events to the hub's fanout of that subscription.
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

    /// `agent`'s daemon connection is gone: the hub's session subscriptions on it wait for the
    /// next one.
    pub(crate) fn agent_disconnected(&self, agent: &AgentId) {
        for (key, fanout) in self.lock().timelines.iter_mut() {
            if key.agent == *agent {
                fanout.disconnected();
            }
        }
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
        if let Ok(daemon) = self.fleet.agent_client(agent) {
            unsubscribe_on(daemon, sub);
        }
    }

    /// Closes every UI client and terminal stream of the user whose credentials match `pred`.
    pub(crate) fn close_clients(&self, reason: CloseReason, pred: impl Fn(&Credentials) -> bool) {
        for client in self
            .lock()
            .clients
            .values()
            .filter(|c| pred(&c.credentials))
        {
            client.sink.close(reason);
        }
        self.fleet.close_terminal_streams(&self.owner, reason, pred);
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

    /// Until when the user is active, if anyone is now: the latest end of the idle window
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

    /// The full state the user sees, for a snapshot (under the fleet's lock and the hub's).
    pub(crate) fn snapshot(
        &self,
        fleet: &FleetState,
        st: &HubState,
    ) -> Result<StateSnapshot, RpcError> {
        let repo = self.repo();
        let schedules = self
            .services
            .store
            .schedules()
            .list()
            .map_err(store_error)?
            .into_iter()
            .filter(|s| st.usable.contains(&s.agent))
            .collect();
        Ok(StateSnapshot {
            sessions: fleet
                .sessions
                .feed(&st.usable)
                .into_iter()
                .map(|s| st.overlaid_shown(s))
                .collect(),
            tasks: repo
                .tasks()
                .list()
                .map_err(store_error)?
                .into_iter()
                .map(|t| st.shown_task(t))
                .collect(),
            schedules,
            devices: repo.devices().list().map_err(store_error)?,
            agents: fleet.agents_info(&st.usable),
        })
    }

    /// A stored task of the user (with every link), or `not_found`.
    pub(crate) fn task(&self, id: TaskId) -> Result<Task, RpcError> {
        self.repo()
            .tasks()
            .get(id)
            .map_err(store_error)?
            .ok_or_else(|| not_found(Resource::Task, id))
    }

    // --- Controller data ------------------------------------------------------------------

    /// Emits a task (its links to the sessions of agents the user may use).
    pub(crate) fn emit_task(&self, st: &mut HubState, task: &Task) {
        let task = st.shown_task(task.clone());
        st.emit(StateEvent::TaskUpserted { task });
    }

    /// Emits a task's removal.
    pub(crate) fn emit_task_removed(&self, st: &mut HubState, task_id: TaskId) {
        st.emit(StateEvent::TaskRemoved { task_id });
    }

    /// Emits the tasks linking a session of `agent` again: whether the user may use it
    /// changed.
    pub(crate) fn emit_tasks_linking(&self, st: &mut HubState, agent: &AgentId) {
        let tasks = match self.repo().tasks().list() {
            Ok(tasks) => tasks,
            Err(e) => {
                tracing::warn!(error = %e, "reading the tasks");
                return;
            }
        };
        for task in tasks
            .iter()
            .filter(|t| t.links.iter().any(|l| l.agent == *agent))
        {
            self.emit_task(st, task);
        }
    }
}

impl HubState {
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

    /// A task as the user sees it: its links to the sessions of agents they may use.
    pub(crate) fn shown_task(&self, mut task: Task) -> Task {
        task.links.retain(|l| self.usable.contains(&l.agent));
        task
    }

    /// A session of an agent the user may use changed (`previous` is its last summary, if the
    /// fleet saw one): it goes into the feed and onto the bus (attention and pushes), as the
    /// user sees it.
    pub(crate) fn session_changed(
        &mut self,
        shown: UiSessionSummary,
        previous: Option<&SessionSummary>,
        current: &SessionSummary,
    ) {
        let _ = self.bus.send(BusEvent::Session {
            agent: shown.agent.clone(),
            previous: previous.map(|p| Box::new(self.overlaid(p.clone()))),
            current: Box::new(self.overlaid(current.clone())),
        });
        self.show_session(shown);
    }

    /// Shows a session in the feed, as the user sees it, without a bus event (nothing new
    /// happened to it: it is new to the user, or only its look changed).
    pub(crate) fn show_session(&mut self, shown: UiSessionSummary) {
        let session = Box::new(self.overlaid_shown(shown));
        self.emit(StateEvent::SessionUpserted { session });
    }

    /// A session of an agent the user may use was deleted.
    pub(crate) fn session_removed(&mut self, session_id: SessionId) {
        self.read_marks.remove(&session_id);
        let _ = self.bus.send(BusEvent::SessionRemoved { session_id });
        self.emit(StateEvent::SessionRemoved { session_id });
    }

    /// Takes a session out of the feed: the user may no longer use its agent.
    pub(crate) fn hide_session(&mut self, session_id: SessionId) {
        self.emit(StateEvent::SessionRemoved { session_id });
    }

    /// Drops the session subscriptions on `agent` (the user may no longer use it); returns the
    /// agent daemon subscriptions to end.
    pub(crate) fn drop_timelines(&mut self, agent: &AgentId) -> Vec<SubscriptionId> {
        let mut ended = Vec::new();
        self.timelines.retain(|key, fanout| {
            if key.agent == *agent {
                ended.extend(fanout.daemon_sub());
                false
            } else {
                true
            }
        });
        ended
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

/// Ends session subscription `sub` on an agent daemon's connection, in the background.
pub(crate) fn unsubscribe_on(daemon: DaemonClient, sub: SubscriptionId) {
    tokio::spawn(async move {
        let params = controlroom_protocol::agentd::UnsubscribeParams {
            subscription_id: sub,
        };
        let _ = daemon
            .call::<controlroom_protocol::agentd::methods::Unsubscribe>(&params)
            .await;
    });
}

/// The error for a request whose connection closed while it ran.
pub(crate) fn client_gone() -> RpcError {
    internal("the connection closed")
}

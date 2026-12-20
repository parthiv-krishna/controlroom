//! Every declared agent, shared by every user's hub (spec §12): the agents with their links and
//! lifecycle, every agent's sessions, the agents' terminals and the scheduler. There is one fleet
//! per controller; each user's hub (`crate::hub`) sees the agents its user may use.
//!
//! - **One link per agent** (`crate::agentd`): the agent manager (`crate::agents`) keeps it, and
//!   it pushes the agent's model configuration, carries its sessions feed and its lifecycle, for
//!   every member at once.
//! - **Members** ([`members`]): each hub joins with its user's [`Viewer`]. What happens to an
//!   agent (its state, its sessions, its schedules) goes to the hubs of the users who may use it,
//!   under the fleet lock, and only to them; a change of who may use an agent (its `access` in
//!   the manifest, or a user's groups at a new sign-in) adds or removes the agent with all of it
//!   in that user's feed, live.
//! - **The bus** carries every agent's session changes to the scheduler (a schedule is its
//!   agent's); each hub has a bus of its own for what its user may see.
//!
//! The state sits behind one `std::sync::Mutex` that is never held across an `.await`. **Lock
//! order: the fleet, then a hub**: the fleet takes a member hub's lock to emit into its feed, and
//! nothing that holds a hub's lock takes the fleet's.
//!
//! Everything about a session is keyed by its agent too: the agent comes from the link the
//! session arrived on ([`sessions`]), and calls about a session go to that agent's link only.

mod agents;
mod credentials;
mod held;
mod members;
mod sessions;
mod terminals;
#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard};

use controlroom_protocol::agentd::SessionEventsParams;
use controlroom_protocol::ids::{AgentId, ScheduleId, SessionId};
use controlroom_protocol::session::SessionSummary;
use controlroom_protocol::ui::{Schedule, StateEvent};
use controlroom_protocol::{ErrorData, RpcError};
use tokio::sync::{Notify, broadcast, watch};

pub(crate) use agents::{Agents, Rest};
pub(crate) use members::Viewer;
pub(crate) use sessions::{SessionChange, SessionEntry, Sessions};
pub(crate) use terminals::{StreamId, TerminalEntry, TerminalRoute};

use crate::agentd::client::DaemonClient;
use crate::config::Services;
use crate::errors::{invalid_params, store_error};
use crate::hub::BusEvent;
use crate::limits::BoundedSummary;
use crate::store::OwnerId;

/// The fleet's mutable state.
pub(crate) struct FleetState {
    /// Every agent's sessions.
    pub sessions: Sessions,
    /// The declared agents, by name.
    pub agents: Agents,
    /// Which agent owns each terminal.
    terminal_owners: terminals::TerminalOwners,
    /// Attached terminal streams, every user's.
    terminal_streams: HashMap<StreamId, TerminalEntry>,
    /// Every agent's session changes and links, for the scheduler.
    bus: broadcast::Sender<BusEvent>,
    /// Changes whenever an agent's state does (or it is no longer declared): calls held for an
    /// agent to wake watch it.
    agents_changed: watch::Sender<()>,
    /// The users' hubs, by owner.
    members: BTreeMap<OwnerId, members::Member>,
}

/// The fleet.
pub(crate) struct Fleet {
    pub services: Arc<Services>,
    state: Mutex<FleetState>,
    /// Saves the sessions' summaries one save at a time, so an older one can't land last.
    saving: Mutex<()>,
    /// Fires the agents' schedules.
    pub scheduler: crate::schedules::Scheduler,
    /// Makes the agent manager look at the agents now.
    pub agents_wake: Arc<Notify>,
    /// The agent manager task.
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    next_stream: AtomicU64,
}

impl Fleet {
    /// Loads the agents' sessions and starts the scheduler and the agent manager.
    pub(crate) fn start(services: Arc<Services>) -> Result<Arc<Self>, RpcError> {
        let owned = services
            .store
            .session_agents()
            .list()
            .map_err(store_error)?;
        let (bus, _) = broadcast::channel(crate::hub::BUS_CAPACITY);
        let fleet = Arc::new(Self {
            services,
            state: Mutex::new(FleetState {
                sessions: Sessions::new(owned),
                agents: BTreeMap::new(),
                terminal_owners: terminals::TerminalOwners::default(),
                terminal_streams: HashMap::new(),
                bus,
                agents_changed: watch::Sender::new(()),
                members: BTreeMap::new(),
            }),
            saving: Mutex::new(()),
            scheduler: crate::schedules::Scheduler::default(),
            agents_wake: Arc::default(),
            tasks: Mutex::new(Vec::new()),
            next_stream: AtomicU64::new(1),
        });
        fleet.scheduler.start(&fleet);
        let manager = tokio::spawn(crate::agents::run(Arc::downgrade(&fleet)));
        *fleet.tasks.lock().unwrap_or_else(|p| p.into_inner()) = vec![manager];
        Ok(fleet)
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, FleetState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Subscribes to every agent's session changes and links.
    pub(crate) fn subscribe_bus(&self) -> broadcast::Receiver<BusEvent> {
        self.lock().bus.subscribe()
    }

    /// Stops the scheduler and the agent manager (and with it the links), saves the sessions'
    /// summaries and closes every terminal stream.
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
        for stream in st.terminal_streams.values() {
            crate::hub::close_once(&stream.close, crate::hub::CloseReason::Shutdown);
        }
        for agent in st.agents.values_mut() {
            if let Some(client) = agent.client.take() {
                client.close();
            }
        }
    }

    /// A cached session with its agent (whoever may use it: callers check).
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
        st.apply_sessions(&self.services.store, max, agent, changes);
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

    /// Routes `agent`'s session subscription events to its members' fanouts.
    pub(crate) fn timeline_events(&self, agent: &AgentId, p: &SessionEventsParams) {
        let hubs = self.lock().members_of(agent);
        for hub in hubs {
            hub.timeline_events(agent, p);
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
            st.set_rest(&self.services.store, agent, Rest::Awake, now);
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
                st.set_rest(&self.services.store, agent, Rest::Awake, now);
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
        if let Err(e) = self
            .services
            .store
            .session_agents()
            .save_summaries(&summaries)
        {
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
            .ok_or_else(|| no_agent(agent))?
            .connection()
    }

    /// The agent a session runs on, or `unknown_session` (whoever may use it: callers check).
    pub(crate) fn session_agent(&self, session: SessionId) -> Result<AgentId, RpcError> {
        self.lock()
            .sessions
            .agent_of(session)
            .cloned()
            .ok_or_else(|| unknown_session(session))
    }

    /// Every agent's daemon connection that is up.
    pub(crate) fn connected_agents(&self) -> Vec<(AgentId, DaemonClient)> {
        self.lock()
            .agents
            .iter()
            .filter_map(|(name, a)| Some((name.clone(), a.client.clone()?)))
            .collect()
    }

    // --- Schedules ----------------------------------------------------------------------------

    /// A stored schedule (whoever may use its agent: callers check).
    pub(crate) fn schedule(&self, id: ScheduleId) -> Result<Option<Schedule>, RpcError> {
        self.services.store.schedules().get(id).map_err(store_error)
    }
}

impl FleetState {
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
        for hub in self.hubs() {
            hub.agent_disconnected(agent);
        }
        self.refresh_agent(agent);
        let _ = self.bus.send(BusEvent::Agent { connected: false });
    }

    /// Emits `event` to the feeds of the users who may use `agent`.
    pub(crate) fn emit_to_members(&self, agent: &AgentId, event: &StateEvent) {
        for hub in self.members_of(agent) {
            hub.lock().emit(event.clone());
        }
    }

    /// Emits a schedule to its agent's members.
    pub(crate) fn emit_schedule(&self, schedule: &Schedule) {
        let event = StateEvent::ScheduleUpserted {
            schedule: schedule.clone(),
        };
        self.emit_to_members(&schedule.agent, &event);
    }

    /// Emits a schedule's removal to its agent's members.
    pub(crate) fn emit_schedule_removed(&self, agent: &AgentId, schedule_id: ScheduleId) {
        self.emit_to_members(agent, &StateEvent::ScheduleRemoved { schedule_id });
    }
}

/// The error for an agent that isn't declared, or that the caller may not use (the same, so a
/// user can't probe for agents).
pub(crate) fn no_agent(agent: &AgentId) -> RpcError {
    invalid_params(format!("no agent {agent} is declared"))
}

/// The error for a session no agent has, or whose agent the caller may not use (the same, so a
/// user can't probe for sessions).
pub(crate) fn unknown_session(session: SessionId) -> RpcError {
    RpcError::new(
        ErrorData::UnknownSession { id: session },
        format!("no agent has session {session}"),
    )
}

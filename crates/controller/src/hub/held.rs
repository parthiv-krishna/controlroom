//! Start on demand (spec §12): a call addressed to a sleeping agent (its VM doesn't run, and the
//! user didn't stop it) wakes it and is held until the agent is back.
//!
//! - **Holding:** the call waits until the agent's daemon is connected and its sessions feed is
//!   in sync (the agent shows `running` again), at most [`crate::Tuning::wake_deadline`]; then
//!   it fails with `agent_starting` and never reached the agent. While it waits, the agent fails
//!   (its VM's unit failed, or it didn't wake in time) or the user stops it: the call fails as a
//!   call to that agent would.
//! - **Bound:** an agent holds at most [`crate::Tuning::max_held_calls`] calls; more are refused
//!   with `busy`. A UI request held so gives its place among its connection's concurrent
//!   requests up ([`crate::rpc::release_permit`]).
//! - **Read marks:** `session.mark_read` never wakes an agent (opening sessions to read them
//!   would boot their VMs): while its agent sleeps, the mark is kept (the furthest per
//!   session), shown at once in the session's summary, answered, and delivered when the agent's
//!   daemon next connects, before anything else reaches it.

use std::sync::Arc;

use controlroom_protocol::agentd::methods::SessionMarkRead;
use controlroom_protocol::agentd::{ReadCursor, SessionMarkReadParams};
use controlroom_protocol::ids::{AgentId, SessionId};
use controlroom_protocol::ui::AgentState;
use controlroom_protocol::{ErrorData, RpcError};
use tokio::time::Instant;

use super::{Hub, Rest};
use crate::agentd::client::DaemonClient;
use crate::errors::invalid_params;

/// A call held for its agent to wake: counted in [`super::agents::AgentEntry::held`] while it
/// lives.
struct Held<'a> {
    hub: &'a Hub,
    agent: &'a AgentId,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if let Some(entry) = self.hub.lock().agents.get_mut(self.agent) {
            entry.held = entry.held.saturating_sub(1);
        }
    }
}

impl Hub {
    /// The connection to `agent`'s daemon for a call addressed to it (and the call counts as
    /// the agent's activity). A sleeping agent is woken and the call held until it is back; a
    /// call to a waking agent is held too. Otherwise a call to an agent that doesn't run fails
    /// at once ([`super::agents::AgentEntry::connection`]); one to an agent that isn't declared
    /// is `invalid_params`.
    pub(crate) async fn agent_ready(
        self: &Arc<Self>,
        agent: &AgentId,
    ) -> Result<DaemonClient, RpcError> {
        let deadline = Instant::now() + self.services.tuning.wake_deadline;
        let mut changed = self.lock().agents_changed.subscribe();
        let mut held: Option<Held<'_>> = None;
        loop {
            let wake = {
                let mut st = self.lock();
                let entry = st
                    .agents
                    .get_mut(agent)
                    .ok_or_else(|| invalid_params(format!("no agent {agent} is declared")))?;
                let state = entry.info().state;
                match state {
                    AgentState::Running => {
                        entry.last_active = self.services.tuning.clock.now();
                        return entry.connection();
                    }
                    AgentState::Sleeping | AgentState::Waking => {}
                    // Woken, and its VM starts again on its own (the user's start, say).
                    AgentState::Starting if held.is_some() => {}
                    _ => return entry.connection(),
                }
                if held.is_none() {
                    if entry.held >= self.services.tuning.max_held_calls {
                        return Err(RpcError::new(
                            ErrorData::Busy,
                            format!("too many calls wait for agent {agent} to wake"),
                        ));
                    }
                    entry.held += 1;
                    held = Some(Held { hub: self, agent });
                    crate::rpc::release_permit();
                }
                if state == AgentState::Sleeping {
                    let until = Instant::now() + self.services.tuning.wake_deadline;
                    let now = self.services.tuning.clock.now();
                    st.set_rest(&self.repo(), agent, Rest::Waking { until }, now);
                    true
                } else {
                    false
                }
            };
            if wake {
                tokio::spawn(crate::agents::wake(self.clone(), agent.clone()));
            }
            tokio::select! {
                // The sender lives with the hub, which outlives this call.
                _ = changed.changed() => {}
                () = tokio::time::sleep_until(deadline) => {
                    return Err(RpcError::new(
                        ErrorData::AgentStarting { agent: agent.clone() },
                        format!("agent {agent} didn't wake within {:?}", self.services.tuning.wake_deadline),
                    ));
                }
            }
        }
    }

    /// What the user or the idle policy did to `agent` (`None` if it isn't declared).
    pub(crate) fn rest(&self, agent: &AgentId) -> Option<Rest> {
        self.lock().agents.get(agent).map(|a| a.rest.clone())
    }

    /// Whether `agent` sleeps or wakes: what lived in its VM (terminals, the catalog) isn't
    /// there to ask.
    pub(crate) fn asleep(&self, agent: &AgentId) -> bool {
        self.lock()
            .agents
            .get(agent)
            .is_some_and(|a| matches!(a.info().state, AgentState::Sleeping | AgentState::Waking))
    }

    /// Keeps `session.mark_read` for its agent's next connection while the agent sleeps, and
    /// answers it from the session's summary (updated at once); `None` while the agent is in any
    /// other state (the call goes through as usual: to a waking agent, it waits for it).
    pub(crate) fn keep_read_mark(&self, params: &SessionMarkReadParams) -> Option<ReadCursor> {
        let max = self.services.tuning.max_sessions_per_agent;
        let mut st = self.lock();
        let agent = st.sessions.agent_of(params.id)?.clone();
        let entry = st.agents.get_mut(&agent)?;
        if entry.info().state != AgentState::Sleeping {
            return None;
        }
        let kept = entry.read_marks.get(&params.id).map(|m| m.seq);
        if kept.is_none_or(|seq| seq < params.seq) {
            if kept.is_none() && entry.read_marks.len() >= max {
                tracing::warn!(%agent, session = %params.id, "dropped a read mark: the agent keeps {max}");
            } else {
                entry.read_marks.insert(params.id, params.clone());
            }
        }
        st.read_locally(&self.repo(), max, &agent, params.id, params.seq)
    }

    /// The read marks kept for `agent`, taken for delivery on its new connection.
    pub(crate) fn take_read_marks(&self, agent: &AgentId) -> Vec<SessionMarkReadParams> {
        self.lock()
            .agents
            .get_mut(agent)
            .map(|a| std::mem::take(&mut a.read_marks).into_values().collect())
            .unwrap_or_default()
    }
}

/// Delivers the read marks kept for `agent` on its new connection `client` (a failure is
/// logged: the mark is lost, the session stays unread).
pub(crate) async fn deliver_read_marks(hub: &Hub, agent: &AgentId, client: &DaemonClient) {
    for mark in hub.take_read_marks(agent) {
        let session: SessionId = mark.id;
        if let Err(e) = client.call::<SessionMarkRead>(&mark).await {
            tracing::debug!(%agent, %session, "delivering a kept read mark: {e}");
        }
    }
}

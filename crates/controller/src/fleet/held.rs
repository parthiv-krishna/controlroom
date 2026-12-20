//! Start on demand (spec §12): a call addressed to a sleeping agent (its VM doesn't run, and no
//! user stopped it) wakes it and is held until the agent is back.
//!
//! - **Holding:** the call waits until the agent's daemon is connected and its sessions feed is
//!   in sync (the agent shows `running` again), at most [`crate::Tuning::wake_deadline`]; then
//!   it fails with `agent_starting` and never reached the agent. While it waits, the agent fails
//!   (its VM's unit failed, or it didn't wake in time) or a user stops it: the call fails as a
//!   call to that agent would.
//! - **Bound:** an agent holds at most [`crate::Tuning::max_held_calls`] calls, whoever made
//!   them; more are refused with `busy`. A UI request held so gives its place among its
//!   connection's concurrent requests up ([`crate::rpc::release_permit`]).
//!
//! Read marks never reach an agent (they are each user's own, `crate::hub`), so reading never
//! wakes one.

use std::sync::Arc;

use controlroom_protocol::ids::AgentId;
use controlroom_protocol::ui::AgentState;
use controlroom_protocol::{ErrorData, RpcError};
use tokio::time::Instant;

use super::{Fleet, Rest, no_agent};
use crate::agentd::client::DaemonClient;

/// A call held for its agent to wake: counted in [`super::agents::AgentEntry::held`] while it
/// lives.
struct Held<'a> {
    fleet: &'a Fleet,
    agent: &'a AgentId,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if let Some(entry) = self.fleet.lock().agents.get_mut(self.agent) {
            entry.held = entry.held.saturating_sub(1);
        }
    }
}

impl Fleet {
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
                let entry = st.agents.get_mut(agent).ok_or_else(|| no_agent(agent))?;
                let state = entry.info().state;
                match state {
                    AgentState::Running => {
                        entry.last_active = self.services.tuning.clock.now();
                        return entry.connection();
                    }
                    AgentState::Sleeping | AgentState::Waking => {}
                    // Woken, and its VM starts again on its own (a user's start, say).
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
                    held = Some(Held { fleet: self, agent });
                    crate::rpc::release_permit();
                }
                if state == AgentState::Sleeping {
                    let until = Instant::now() + self.services.tuning.wake_deadline;
                    let now = self.services.tuning.clock.now();
                    st.set_rest(&self.services.store, agent, Rest::Waking { until }, now);
                    true
                } else {
                    false
                }
            };
            if wake {
                tokio::spawn(crate::agents::wake(self.clone(), agent.clone()));
            }
            tokio::select! {
                // The sender lives with the fleet, which outlives this call.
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

    /// What a user or the idle policy did to `agent` (`None` if it isn't declared).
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
}

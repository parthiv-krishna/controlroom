//! The agents' terminals (spec §15): which agent owns each one, where its stream reaches its
//! agent, and every user's streams attached, so revocation, a lost access and shutdown close
//! them.
//!
//! **The owner index:** a terminal is the agent's whose own daemon reported it, over its own
//! link, never what a guest says. A terminal is attached only through its owner; an id another
//! agent already owns is refused and logged with both agents. An agent's terminals are
//! forgotten when it lists terminals without them, when it is no longer declared, and once its
//! VM is seen stopped, failed, asleep or waking (they died with it). That last one is lazy: it
//! happens when a stream is next routed to the agent or its terminals are next listed.
//!
//! An open stream keeps its agent awake (the idle policy, `crate::agents::idle`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use controlroom_protocol::agentd::Terminal;
use controlroom_protocol::ids::{AgentId, TerminalId};
use controlroom_protocol::ui::AgentState;
use tokio::sync::watch;

use super::{Fleet, FleetState};
use crate::hub::{CloseReason, Credentials, close_once};
use crate::store::OwnerId;

/// Identifies one attached terminal stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct StreamId(u64);

/// An attached terminal stream (see `crate::terminals`): revocation and shutdown close it like
/// a UI client.
pub(crate) struct TerminalEntry {
    /// The agent whose terminal it attaches.
    pub agent: AgentId,
    /// The user who opened it.
    pub owner: OwnerId,
    pub close: watch::Sender<Option<CloseReason>>,
    pub credentials: Credentials,
}

/// Where a terminal stream reaches its agent now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TerminalRoute {
    /// The agent runs: its hybrid vsock socket.
    Running(PathBuf),
    /// The agent is starting, or its link is down while its VM runs: wait.
    Waiting,
    /// The terminal is gone, and why: its agent stopped, failed or slept (a terminal dies with
    /// its VM), or isn't declared, or the terminal isn't the agent's any more.
    Gone(String),
}

impl FleetState {
    /// How many terminal streams are attached to `agent`'s terminals.
    pub(crate) fn terminal_streams_of(&self, agent: &AgentId) -> usize {
        self.terminal_streams
            .values()
            .filter(|s| s.agent == *agent)
            .count()
    }
}

impl Fleet {
    /// The agent that owns terminal `id`, if the fleet knows it.
    pub(crate) fn terminal_owner(&self, id: TerminalId) -> Option<AgentId> {
        self.lock().terminal_owners.owner(id).cloned()
    }

    /// `agent`'s daemon listed its open terminals: those it may have.
    pub(crate) fn terminals_listed(&self, agent: &AgentId, list: Vec<Terminal>) -> Vec<Terminal> {
        self.lock().terminal_owners.listed(agent, list)
    }

    /// `agent`'s daemon opened `terminal`; `false` if another agent owns its id.
    pub(crate) fn terminal_opened(&self, agent: &AgentId, terminal: &Terminal) -> bool {
        self.lock().terminal_owners.opened(agent, terminal)
    }

    /// Terminal `id` is gone.
    pub(crate) fn terminal_ended(&self, id: TerminalId) {
        self.lock().terminal_owners.ended(id);
    }

    /// `agent`'s VM stopped: its terminals died with it.
    pub(crate) fn agent_terminals_gone(&self, agent: &AgentId) {
        self.lock().terminal_owners.agent_gone(agent);
    }

    /// Where terminal `id`'s stream reaches `agent` now.
    pub(crate) fn terminal_route(&self, agent: &AgentId, id: TerminalId) -> TerminalRoute {
        let mut st = self.lock();
        let Some(entry) = st.agents.get(agent) else {
            return TerminalRoute::Gone(format!("{agent} isn't declared"));
        };
        let info = entry.info();
        let socket = PathBuf::from(&entry.manifest.vsock_socket);
        match info.state {
            AgentState::Stopped
            | AgentState::Failed
            | AgentState::Sleeping
            | AgentState::Waking => {
                st.terminal_owners.agent_gone(agent);
                let how = match info.state {
                    AgentState::Stopped => "stopped",
                    AgentState::Failed => "failed",
                    _ => "slept",
                };
                TerminalRoute::Gone(format!("{agent} {how}"))
            }
            _ if st.terminal_owners.owner(id) != Some(agent) => {
                TerminalRoute::Gone("the terminal was closed".to_owned())
            }
            AgentState::Running if entry.client.is_some() => TerminalRoute::Running(socket),
            _ => TerminalRoute::Waiting,
        }
    }

    /// Registers a terminal stream, so revocation, a lost access and shutdown close it; `None`
    /// while its user holds `max` streams already.
    pub(crate) fn add_terminal_stream(&self, entry: TerminalEntry, max: usize) -> Option<StreamId> {
        let mut st = self.lock();
        let held = st
            .terminal_streams
            .values()
            .filter(|s| s.owner == entry.owner)
            .count();
        if held >= max {
            return None;
        }
        let id = StreamId(self.next_stream.fetch_add(1, Ordering::Relaxed));
        st.terminal_streams.insert(id, entry);
        Some(id)
    }

    /// Forgets a terminal stream.
    pub(crate) fn remove_terminal_stream(&self, id: StreamId) {
        self.lock().terminal_streams.remove(&id);
    }

    /// Closes `owner`'s terminal streams whose credentials match `pred`.
    pub(crate) fn close_terminal_streams(
        &self,
        owner: &OwnerId,
        reason: CloseReason,
        pred: impl Fn(&Credentials) -> bool,
    ) {
        let st = self.lock();
        for stream in st.terminal_streams.values() {
            if stream.owner == *owner && pred(&stream.credentials) {
                close_once(&stream.close, reason);
            }
        }
    }

    /// How many terminal streams `owner` has attached.
    #[cfg(feature = "test-support")]
    pub(crate) fn terminal_streams(&self, owner: &OwnerId) -> usize {
        self.lock()
            .terminal_streams
            .values()
            .filter(|s| s.owner == *owner)
            .count()
    }
}

/// The owner index.
#[derive(Debug, Default)]
pub(crate) struct TerminalOwners(HashMap<TerminalId, AgentId>);

impl TerminalOwners {
    /// `agent` listed its open terminals (all of them): they replace its earlier ones. Returns
    /// those it may have (not another agent's).
    pub(crate) fn listed(&mut self, agent: &AgentId, terminals: Vec<Terminal>) -> Vec<Terminal> {
        self.0
            .retain(|id, owner| owner != agent || terminals.iter().any(|t| t.id == *id));
        terminals
            .into_iter()
            .filter(|terminal| self.opened(agent, terminal))
            .collect()
    }

    /// `agent` reported `terminal` (opened, or listed); `false` if another agent owns its id.
    pub(crate) fn opened(&mut self, agent: &AgentId, terminal: &Terminal) -> bool {
        match self.0.get(&terminal.id) {
            Some(owner) if owner != agent => {
                tracing::warn!(id = %terminal.id, %owner, %agent, "refused a terminal another agent owns");
                false
            }
            _ => {
                self.0.insert(terminal.id, agent.clone());
                true
            }
        }
    }

    /// The agent that owns `id`, if any.
    pub(crate) fn owner(&self, id: TerminalId) -> Option<&AgentId> {
        self.0.get(&id)
    }

    /// The terminal `id` is gone (closed, or its shell exited).
    pub(crate) fn ended(&mut self, id: TerminalId) {
        self.0.remove(&id);
    }

    /// `agent`'s VM stopped, or it is no longer declared: its terminals are gone.
    pub(crate) fn agent_gone(&mut self, agent: &AgentId) {
        self.0.retain(|_, owner| owner != agent);
    }
}

#[cfg(test)]
mod tests {
    use controlroom_protocol::ids::{RemotePath, UnixMillis};

    use super::*;

    fn terminal(id: TerminalId) -> Terminal {
        Terminal {
            id,
            name: "work".into(),
            cwd: RemotePath::new("~"),
            created_at: UnixMillis(1),
        }
    }

    #[test]
    fn a_terminal_is_its_first_agents_only() {
        let (alpha, beta) = (AgentId::new("agent-alpha"), AgentId::new("agent-beta"));
        let (a, b, c) = (
            TerminalId::generate(),
            TerminalId::generate(),
            TerminalId::generate(),
        );
        let mut owners = TerminalOwners::default();
        assert!(owners.opened(&alpha, &terminal(a)));
        // Beta lists alpha's terminal next to its own: only its own is taken.
        let listed = owners.listed(&beta, vec![terminal(a), terminal(b)]);
        assert_eq!(listed, [terminal(b)]);
        assert_eq!(owners.owner(a), Some(&alpha));
        assert_eq!(owners.owner(b), Some(&beta));
        assert!(!owners.opened(&beta, &terminal(a)));
        // A list replaces the agent's earlier terminals.
        assert_eq!(owners.listed(&alpha, vec![terminal(c)]), [terminal(c)]);
        assert_eq!(owners.owner(a), None);
        owners.ended(c);
        assert_eq!(owners.owner(c), None);
        owners.agent_gone(&beta);
        assert_eq!(owners.owner(b), None);
        // Once alpha's terminal is gone its id is free.
        assert!(owners.opened(&beta, &terminal(a)));
    }
}

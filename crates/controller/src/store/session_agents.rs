//! Which agent each session runs on. The controller learns a session from the connection to an
//! agent's daemon (never from what the guest says), and the first agent that reports a session
//! id owns it while the session exists: the same id from another agent is refused (spec §3.1).
//! The row goes when its agent deletes the session; rows naming a session elsewhere (task
//! links, contact grants, schedules) name its agent themselves.

use controlroom_protocol::ids::{AgentId, SessionId};

use super::{OwnerId, Store, StoreResult, parsed_col};

/// What claiming a session id for an agent found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    /// The session is the agent's (newly or already).
    Granted,
    /// Another agent owns the id.
    Taken(AgentId),
}

/// Owner-scoped session ownership.
pub struct SessionAgents<'a> {
    store: &'a Store,
    owner: &'a OwnerId,
}

impl<'a> SessionAgents<'a> {
    pub(super) fn new(store: &'a Store, owner: &'a OwnerId) -> Self {
        Self { store, owner }
    }

    /// Records `session` as `agent`'s, unless another agent has it.
    pub fn claim(&self, session: SessionId, agent: &AgentId) -> StoreResult<Claim> {
        self.store.transaction(|tx| {
            tx.execute(
                "INSERT OR IGNORE INTO session_agents (owner_id, session_id, agent_id)
                 VALUES (?1, ?2, ?3)",
                (self.owner.as_str(), session.to_string(), agent.as_str()),
            )?;
            let owner: String = tx.query_row(
                "SELECT agent_id FROM session_agents WHERE owner_id = ?1 AND session_id = ?2",
                (self.owner.as_str(), session.to_string()),
                |r| r.get(0),
            )?;
            Ok(if owner == agent.as_str() {
                Claim::Granted
            } else {
                Claim::Taken(AgentId::new(owner))
            })
        })
    }

    /// Forgets `session`, deleted by its agent `agent`.
    pub fn release(&self, session: SessionId, agent: &AgentId) -> StoreResult<()> {
        self.store.lock().execute(
            "DELETE FROM session_agents WHERE owner_id = ?1 AND session_id = ?2 AND agent_id = ?3",
            (self.owner.as_str(), session.to_string(), agent.as_str()),
        )?;
        Ok(())
    }

    /// Every session id with its agent.
    pub fn list(&self) -> StoreResult<Vec<(SessionId, AgentId)>> {
        let conn = self.store.lock();
        let mut stmt =
            conn.prepare("SELECT session_id, agent_id FROM session_agents WHERE owner_id = ?1")?;
        let rows = stmt
            .query_map([self.owner.as_str()], |r| {
                Ok((parsed_col(r, 0)?, AgentId::new(r.get::<_, String>(1)?)))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

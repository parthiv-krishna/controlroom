//! Which agent each session runs on. The controller learns a session from the connection to an
//! agent's daemon (never from what the guest says), and the first agent that reports a session
//! id owns it while the session exists: the same id from another agent is refused (spec §3.1).
//! The row goes when its agent deletes the session; rows naming a session elsewhere (task
//! links, contact grants, schedules) name its agent themselves.
//!
//! The row keeps the session's last summary (bounded, as the controller showed it), so a
//! restarted controller lists the sessions of an agent that isn't running; the agent's next
//! sessions feed replaces them. It goes with the row.

use controlroom_protocol::ids::{AgentId, SessionId};
use controlroom_protocol::session::SessionSummary;

use super::{OwnerId, Store, StoreResult, parsed_col, to_json};

/// What claiming a session id for an agent found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    /// The session is the agent's (newly or already).
    Granted,
    /// Another agent owns the id.
    Taken(AgentId),
}

/// A session id an agent owns, with the session's last summary saved.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnedSession {
    /// The session.
    pub session: SessionId,
    /// Its agent.
    pub agent: AgentId,
    /// Its last summary, if one was saved (and still reads).
    pub summary: Option<SessionSummary>,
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

    /// Saves the summaries of sessions their agents own; a session no longer owned is skipped.
    pub fn save_summaries(&self, summaries: &[(AgentId, SessionSummary)]) -> StoreResult<()> {
        self.store.transaction(|tx| {
            let mut stmt = tx.prepare(
                "UPDATE session_agents SET summary = ?4
                 WHERE owner_id = ?1 AND session_id = ?2 AND agent_id = ?3",
            )?;
            for (agent, summary) in summaries {
                stmt.execute((
                    self.owner.as_str(),
                    summary.id.to_string(),
                    agent.as_str(),
                    to_json(summary)?,
                ))?;
            }
            Ok(())
        })
    }

    /// Every session id with its agent and last summary.
    pub fn list(&self) -> StoreResult<Vec<OwnedSession>> {
        let conn = self.store.lock();
        let mut stmt = conn.prepare(
            "SELECT session_id, agent_id, summary FROM session_agents WHERE owner_id = ?1",
        )?;
        let rows = stmt
            .query_map([self.owner.as_str()], |r| {
                Ok((
                    parsed_col::<SessionId>(r, 0)?,
                    AgentId::new(r.get::<_, String>(1)?),
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .map(|(session, agent, summary)| OwnedSession {
                summary: summary.and_then(|json| {
                    serde_json::from_str::<SessionSummary>(&json)
                        .inspect_err(|e| {
                            tracing::warn!(%agent, %session, error = %e, "a saved summary doesn't read")
                        })
                        .ok()
                        .filter(|s| s.id == session)
                }),
                session,
                agent,
            })
            .collect())
    }
}

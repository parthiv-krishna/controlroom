//! The agents the idle policy stopped (spec §12): asleep until something is addressed to them.
//! Recorded from the idle stop until the agent runs again (not only until a wake begins), so a
//! restarted controller still tells a sleeping agent (started on demand) from a stopped one
//! (started only by the user), also while it woke.

use controlroom_protocol::UnixMillis;
use controlroom_protocol::ids::AgentId;

use super::{OwnerId, Store, StoreResult};

/// Owner-scoped sleeping agents.
pub struct AsleepAgents<'a> {
    store: &'a Store,
    owner: &'a OwnerId,
}

impl<'a> AsleepAgents<'a> {
    pub(super) fn new(store: &'a Store, owner: &'a OwnerId) -> Self {
        Self { store, owner }
    }

    /// Records that the idle policy stopped `agent` at `since`.
    pub fn set(&self, agent: &AgentId, since: UnixMillis) -> StoreResult<()> {
        self.store.lock().execute(
            "INSERT INTO asleep_agents (owner_id, agent_id, since) VALUES (?1, ?2, ?3)
             ON CONFLICT (owner_id, agent_id) DO UPDATE SET since = excluded.since",
            (self.owner.as_str(), agent.as_str(), since.0),
        )?;
        Ok(())
    }

    /// `agent` is awake again (it runs after a wake, or the user started or stopped it).
    pub fn clear(&self, agent: &AgentId) -> StoreResult<()> {
        self.store.lock().execute(
            "DELETE FROM asleep_agents WHERE owner_id = ?1 AND agent_id = ?2",
            (self.owner.as_str(), agent.as_str()),
        )?;
        Ok(())
    }

    /// Every sleeping agent.
    pub fn list(&self) -> StoreResult<Vec<AgentId>> {
        let conn = self.store.lock();
        let mut stmt = conn.prepare("SELECT agent_id FROM asleep_agents WHERE owner_id = ?1")?;
        let rows = stmt
            .query_map([self.owner.as_str()], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(AgentId::new).collect())
    }
}

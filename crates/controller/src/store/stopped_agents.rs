//! The agents the user stopped (`agent.stop`, spec §12): only the user starts them again. Any
//! other agent whose VM doesn't run sleeps, and a call to it starts it.

use controlroom_protocol::UnixMillis;
use controlroom_protocol::ids::AgentId;

use super::{OwnerId, Store, StoreResult};

/// Owner-scoped agents the user stopped.
pub struct StoppedAgents<'a> {
    store: &'a Store,
    owner: &'a OwnerId,
}

impl<'a> StoppedAgents<'a> {
    pub(super) fn new(store: &'a Store, owner: &'a OwnerId) -> Self {
        Self { store, owner }
    }

    /// Records that the user stopped `agent` at `since`.
    pub fn set(&self, agent: &AgentId, since: UnixMillis) -> StoreResult<()> {
        self.store.lock().execute(
            "INSERT INTO stopped_agents (owner_id, agent_id, since) VALUES (?1, ?2, ?3)
             ON CONFLICT (owner_id, agent_id) DO UPDATE SET since = excluded.since",
            (self.owner.as_str(), agent.as_str(), since.0),
        )?;
        Ok(())
    }

    /// `agent` isn't stopped any more (the user started it, or its VM started anyway).
    pub fn clear(&self, agent: &AgentId) -> StoreResult<()> {
        self.store.lock().execute(
            "DELETE FROM stopped_agents WHERE owner_id = ?1 AND agent_id = ?2",
            (self.owner.as_str(), agent.as_str()),
        )?;
        Ok(())
    }

    /// Every agent the user stopped.
    pub fn list(&self) -> StoreResult<Vec<AgentId>> {
        let conn = self.store.lock();
        let mut stmt = conn.prepare("SELECT agent_id FROM stopped_agents WHERE owner_id = ?1")?;
        let rows = stmt
            .query_map([self.owner.as_str()], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(AgentId::new).collect())
    }
}

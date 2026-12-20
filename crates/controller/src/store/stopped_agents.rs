//! The agents a user stopped (`agent.stop`, spec §12): only a user starts them again. Any other
//! agent whose VM doesn't run sleeps, and a call to it starts it.

use controlroom_protocol::UnixMillis;
use controlroom_protocol::ids::AgentId;

use super::{Store, StoreResult};

/// The agents a user stopped (an agent's rows: shared by its members).
pub struct StoppedAgents<'a> {
    store: &'a Store,
}

impl<'a> StoppedAgents<'a> {
    pub(super) fn new(store: &'a Store) -> Self {
        Self { store }
    }

    /// Records that a user stopped `agent` at `since`.
    pub fn set(&self, agent: &AgentId, since: UnixMillis) -> StoreResult<()> {
        self.store.lock().execute(
            "INSERT INTO stopped_agents (agent_id, since) VALUES (?1, ?2)
             ON CONFLICT (agent_id) DO UPDATE SET since = excluded.since",
            (agent.as_str(), since.0),
        )?;
        Ok(())
    }

    /// `agent` isn't stopped any more (a user started it, or its VM started anyway).
    pub fn clear(&self, agent: &AgentId) -> StoreResult<()> {
        self.store.lock().execute(
            "DELETE FROM stopped_agents WHERE agent_id = ?1",
            [agent.as_str()],
        )?;
        Ok(())
    }

    /// Every agent a user stopped.
    pub fn list(&self) -> StoreResult<Vec<AgentId>> {
        let conn = self.store.lock();
        let mut stmt = conn.prepare("SELECT agent_id FROM stopped_agents")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(AgentId::new).collect())
    }
}

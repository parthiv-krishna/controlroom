//! Each agent's last model catalog (spec §12, "Idle stop"): Settings › Models shows it while the
//! agent sleeps, also after a controller restart. One row per declared agent, bounded as the
//! controller took it in (`crate::limits::bound_catalog`).

use controlroom_protocol::agentd::ModelsCatalog;
use controlroom_protocol::ids::AgentId;
use rusqlite::OptionalExtension;

use super::{Store, StoreResult, to_json};

/// The agents' catalogs (an agent's rows: shared by its members).
pub struct AgentCatalogs<'a> {
    store: &'a Store,
}

impl<'a> AgentCatalogs<'a> {
    pub(super) fn new(store: &'a Store) -> Self {
        Self { store }
    }

    /// `agent`'s last catalog, if one was recorded.
    pub fn get(&self, agent: &AgentId) -> StoreResult<Option<ModelsCatalog>> {
        let text: Option<String> = self
            .store
            .lock()
            .query_row(
                "SELECT catalog FROM agent_catalogs WHERE agent_id = ?1",
                [agent.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(text.map(|t| serde_json::from_str(&t)).transpose()?)
    }

    /// Records `catalog` as `agent`'s last one.
    pub fn set(&self, agent: &AgentId, catalog: &ModelsCatalog) -> StoreResult<()> {
        self.store.lock().execute(
            "INSERT INTO agent_catalogs (agent_id, catalog) VALUES (?1, ?2)
             ON CONFLICT (agent_id) DO UPDATE SET catalog = excluded.catalog",
            (agent.as_str(), to_json(catalog)?),
        )?;
        Ok(())
    }

    /// Forgets `agent`'s catalog (it is no longer declared).
    pub fn remove(&self, agent: &AgentId) -> StoreResult<()> {
        self.store.lock().execute(
            "DELETE FROM agent_catalogs WHERE agent_id = ?1",
            [agent.as_str()],
        )?;
        Ok(())
    }
}

//! The accounts service link (spec §3, §11.3): Settings › Models over its models API socket, and
//! each agent's model configuration, which the controller pushes to the agent.
//!
//! - **Calls:** one connection, opened on first use and again after it is lost; the UI's
//!   `models.*` calls pass through it unchanged (`crate::rpc::passthrough`).
//! - **Configuration:** on every (re)connect to an agent, after every Settings › Models change
//!   (to every agent) and every minute, the controller asks for the configuration of the
//!   accounts the agent declares (`models.configuration`) and pushes it (`models.configure`);
//!   the agent ignores one that changes nothing. An agent's pushes go one at a time (one link per
//!   agent, whoever made the change), from the question through the push, so an older configuration can't land after
//!   a newer one; each agent has its own turn, so one stalled agent holds up only its own.
//! - **Catalog:** the models pi offers come from the agents' own pi (`models.catalog`), and so
//!   does each account's usage: the controller puts them into the Settings › Models state the
//!   accounts service answers with: the models (and why they may be incomplete) of the agents the
//!   admin may use, each account's usage summed over every agent (the accounts are the
//!   deployment's). A user's model picker gets the models of the agents they may use
//!   (`models.catalog`, [`catalog`]). Neither names an agent the user may not use. A stalled
//!   agent doesn't hold up Settings › Models: its catalog gets [`crate::Tuning::catalog_timeout`]. Catalogs are a
//!   guest's answer: they are bounded ([`crate::limits::bound_catalog`]), the merged models too,
//!   and only declared accounts' usage is read. A sleeping agent isn't woken for its catalog:
//!   its last one stands in (kept in memory, from the last time it was asked).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use controlroom_protocol::NoParams;
use controlroom_protocol::accounts::ModelsConfigurationParams;
use controlroom_protocol::accounts::methods::ModelsConfiguration;
use controlroom_protocol::accounts::{AccountUsage, ModelChoice, ModelsState};
use controlroom_protocol::agentd::ModelsCatalog;
use controlroom_protocol::agentd::methods::{ModelsCatalogGet, ModelsConfigure};
use controlroom_protocol::ids::AgentId;
use controlroom_protocol::ui::UiModelsCatalog;
use serde_json::Value;
use tokio::net::UnixStream;

use crate::agentd::client::{CallError, CallOptions, CallTimeout, ClientOptions, DaemonClient};
use crate::fleet::Fleet;

/// The accounts service's models API.
pub(crate) struct Accounts {
    socket: PathBuf,
    call_timeout: Duration,
    client: tokio::sync::Mutex<Option<DaemonClient>>,
    /// Per agent, held from `models.configuration` through `models.configure` (see the module
    /// docs).
    pushes: Mutex<HashMap<AgentId, Arc<tokio::sync::Mutex<()>>>>,
}

impl Accounts {
    /// The service at `socket`; nothing connects until the first call.
    pub(crate) fn new(socket: PathBuf, call_timeout: Duration) -> Self {
        Self {
            socket,
            call_timeout,
            client: tokio::sync::Mutex::new(None),
            pushes: Mutex::default(),
        }
    }

    /// Calls `method` (`timeout` overrides the default one).
    pub(crate) async fn call_raw(
        &self,
        method: &str,
        params: Value,
        timeout: CallTimeout,
    ) -> Result<Value, CallError> {
        let client = self.client().await?;
        client
            .call_raw_with(
                method,
                params,
                CallOptions {
                    timeout,
                    ..CallOptions::default()
                },
            )
            .await
    }

    /// `agent`'s turn to push its configuration.
    fn push_turn(&self, agent: &AgentId) -> Arc<tokio::sync::Mutex<()>> {
        self.pushes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(agent.clone())
            .or_default()
            .clone()
    }

    /// The connection, opened if there is none.
    async fn client(&self) -> Result<DaemonClient, CallError> {
        let mut slot = self.client.lock().await;
        if let Some(client) = slot.as_ref().filter(|c| !c.is_closed()) {
            return Ok(client.clone());
        }
        let stream = UnixStream::connect(&self.socket).await.map_err(|e| {
            CallError::Closed(format!(
                "the accounts service can't be reached ({}): {e}",
                self.socket.display()
            ))
        })?;
        let (reader, writer) = stream.into_split();
        let client = DaemonClient::start(
            reader,
            writer,
            ClientOptions {
                call_timeout: self.call_timeout,
                ..ClientOptions::default()
            },
            Box::new(|_| {}),
        );
        *slot = Some(client.clone());
        Ok(client)
    }
}

/// Pushes `agent`'s model configuration (the accounts it declares) to its daemon on `agentd`,
/// after any push under way. Without an accounts service there is nothing to push.
pub(crate) async fn push_configuration(
    fleet: &Fleet,
    agent: &AgentId,
    agentd: &DaemonClient,
) -> Result<(), String> {
    let Some(accounts) = &fleet.services.accounts else {
        return Ok(());
    };
    let declared = fleet
        .lock()
        .agents
        .get(agent)
        .map(|a| a.manifest.accounts.clone())
        .ok_or_else(|| format!("no agent {agent} is declared"))?;
    let turn = accounts.push_turn(agent);
    let _one_at_a_time = turn.lock().await;
    let params = serde_json::to_value(ModelsConfigurationParams { accounts: declared })
        .map_err(|e| e.to_string())?;
    let value = accounts
        .call_raw(
            <ModelsConfiguration as controlroom_protocol::Method>::NAME,
            params,
            CallTimeout::Default,
        )
        .await
        .map_err(|e| format!("models.configuration: {e}"))?;
    let configuration = serde_json::from_value(value).map_err(|e| e.to_string())?;
    agentd
        .call::<ModelsConfigure>(&configuration)
        .await
        .map_err(|e| format!("models.configure: {e}"))?;
    Ok(())
}

/// Pushes `agent`'s configuration, if it is connected; a failure is logged.
pub(crate) async fn reconfigure_agent(fleet: &Fleet, agent: &AgentId) {
    if let Ok(agentd) = fleet.agent_client(agent)
        && let Err(e) = push_configuration(fleet, agent, &agentd).await
    {
        tracing::warn!(%agent, "pushing the agent's model configuration: {e}");
    }
}

/// Pushes every connected agent's configuration, side by side; failures are logged.
pub(crate) async fn reconfigure(fleet: &Fleet) {
    let agents = fleet.connected_agents();
    futures::future::join_all(agents.iter().map(|(agent, agentd)| async move {
        if let Err(e) = push_configuration(fleet, agent, agentd).await {
            tracing::warn!(%agent, "pushing the agent's model configuration: {e}");
        }
    }))
    .await;
}

/// The agents' catalogs merged: the models any shown agent offers, each account's usage summed
/// over every agent asked, why the models may be incomplete (a shown agent that can't be asked is
/// named, unless it is the only one; no agent at all can't be asked either), and whether no shown
/// agent has a catalog yet.
struct Merged {
    models: Vec<ModelChoice>,
    usage: BTreeMap<String, AccountUsage>,
    error: Option<String>,
    no_catalog: bool,
}

/// Asks `agents` for their catalogs (their pi's models, each account's usage by their sessions)
/// and merges them; of an agent not in `shown` (one the caller may not use) only its usage
/// counts. A sleeping agent isn't woken: its last catalog stands in, and one that never
/// ran has none yet (not an error).
async fn merged_catalog(fleet: &Fleet, agents: &[AgentId], shown: &BTreeSet<AgentId>) -> Merged {
    let catalogs = futures::future::join_all(agents.iter().map(|agent| async move {
        let catalog = match fleet.agent_client(agent) {
            Err(_) if fleet.asleep(agent) => Ok(fleet
                .lock()
                .agents
                .get(agent)
                .and_then(|a| a.catalog.clone())),
            Err(_) => Err("Can't reach the agent".to_owned()),
            Ok(agentd) => agentd
                .call_with::<ModelsCatalogGet>(
                    &NoParams {},
                    CallOptions {
                        timeout: CallTimeout::After(fleet.services.tuning.catalog_timeout),
                        ..CallOptions::default()
                    },
                )
                .await
                .map(Some)
                .map_err(|e| format!("the agent's models: {e}")),
        };
        (agent, catalog)
    }))
    .await;
    let mut merged = Merged {
        models: Vec::new(),
        usage: BTreeMap::new(),
        error: None,
        no_catalog: !shown.is_empty(),
    };
    let mut errors = Vec::new();
    for (agent, catalog) in catalogs {
        let shown_agent = shown.contains(agent);
        let name = |e: String| {
            if shown.len() == 1 {
                e
            } else {
                format!("{agent}: {e}")
            }
        };
        match catalog {
            Ok(None) => {}
            Ok(Some(mut catalog)) => {
                crate::limits::bound_catalog(&mut catalog);
                remember_catalog(fleet, agent, &catalog);
                for (account, used) in &catalog.usage {
                    add_usage(merged.usage.entry(account.clone()).or_default(), used);
                }
                if !shown_agent {
                    continue;
                }
                merged.no_catalog = false;
                for model in catalog.models {
                    if merged.models.len() < crate::limits::MODELS
                        && !merged
                            .models
                            .iter()
                            .any(|m| m.provider == model.provider && m.id == model.id)
                    {
                        merged.models.push(model);
                    }
                }
                errors.extend(catalog.error.map(name));
            }
            Err(e) if shown_agent => errors.push(name(e)),
            Err(_) => {}
        }
    }
    if shown.is_empty() {
        errors.push("Can't reach the agent".to_owned());
    }
    merged.error = (!errors.is_empty()).then(|| errors.join("; "));
    merged
}

/// Puts the agents' catalogs into Settings › Models' `state`: the models any agent in `usable`
/// (the admin's) offers, and each account's usage summed over every agent (only accounts the
/// state lists).
pub(crate) async fn with_catalog(
    fleet: &Fleet,
    usable: &BTreeSet<AgentId>,
    mut state: ModelsState,
) -> ModelsState {
    let declared: Vec<AgentId> = fleet.lock().agents.keys().cloned().collect();
    let merged = merged_catalog(fleet, &declared, usable).await;
    state.models = merged.models;
    state.models_error = merged.error;
    state.no_catalog = merged.no_catalog;
    for provider in &mut state.providers {
        provider.usage = merged.usage.get(&provider.id).copied();
    }
    state
}

/// `models.catalog`: the models `agents` (a user's) offer, for a session's model picker; no
/// accounts.
pub(crate) async fn catalog(fleet: &Fleet, agents: &BTreeSet<AgentId>) -> UiModelsCatalog {
    let asked: Vec<AgentId> = agents.iter().cloned().collect();
    let merged = merged_catalog(fleet, &asked, agents).await;
    UiModelsCatalog {
        models: merged.models,
        models_error: merged.error,
        no_catalog: merged.no_catalog,
    }
}

/// Keeps `agent`'s latest catalog for while it sleeps, in the store too (so a restarted
/// controller has it); a store that can't be written is logged.
fn remember_catalog(fleet: &Fleet, agent: &AgentId, catalog: &ModelsCatalog) {
    let mut st = fleet.lock();
    let Some(entry) = st.agents.get_mut(agent) else {
        return;
    };
    if entry.catalog.as_ref() == Some(catalog) {
        return;
    }
    entry.catalog = Some(catalog.clone());
    if let Err(e) = fleet.services.store.agent_catalogs().set(agent, catalog) {
        tracing::warn!(%agent, error = %e, "recording the agent's catalog");
    }
}

/// Adds `more` to `total`.
fn add_usage(total: &mut AccountUsage, more: &AccountUsage) {
    for (t, m) in [
        (&mut total.day, &more.day),
        (&mut total.week, &more.week),
        (&mut total.total, &more.total),
    ] {
        t.tokens.input += m.tokens.input;
        t.tokens.output += m.tokens.output;
        t.tokens.cache_read += m.tokens.cache_read;
        t.tokens.cache_write += m.tokens.cache_write;
        t.cost += m.cost;
    }
}

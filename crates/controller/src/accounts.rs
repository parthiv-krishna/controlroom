//! The accounts service link (spec §3, §11.3): Settings › Models over its models API socket, and
//! each agent's model configuration, which the controller pushes to the agent.
//!
//! - **Calls:** one connection, opened on first use and again after it is lost; the UI's
//!   `models.*` calls pass through it unchanged (`crate::rpc::passthrough`).
//! - **Configuration:** on every (re)connect to an agent, after every Settings › Models change
//!   (to every agent) and every minute, the controller asks for the configuration of the
//!   accounts the agent declares (`models.configuration`) and pushes it (`models.configure`);
//!   the agent ignores one that changes nothing. Pushes go one at a time, across every agent and
//!   every owner's hub, from the question through the push, so an older configuration can't
//!   land after a newer one.
//! - **Catalog:** the models pi offers come from the agents' own pi (`models.catalog`), and so
//!   does each account's usage: the controller puts them into the Settings › Models state the
//!   accounts service answers with, merged over the agents. A stalled agent doesn't hold up
//!   Settings › Models: its catalog gets [`crate::Tuning::catalog_timeout`].

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use controlroom_protocol::NoParams;
use controlroom_protocol::accounts::ModelsConfigurationParams;
use controlroom_protocol::accounts::methods::ModelsConfiguration;
use controlroom_protocol::accounts::{AccountUsage, ModelsState};
use controlroom_protocol::agentd::methods::{ModelsCatalogGet, ModelsConfigure};
use controlroom_protocol::ids::AgentId;
use serde_json::Value;
use tokio::net::UnixStream;

use crate::agentd::client::{CallError, CallOptions, CallTimeout, ClientOptions, DaemonClient};
use crate::hub::Hub;

/// The accounts service's models API.
pub(crate) struct Accounts {
    socket: PathBuf,
    call_timeout: Duration,
    client: tokio::sync::Mutex<Option<DaemonClient>>,
    /// Held from `models.configuration` through `models.configure` (see the module docs).
    push: tokio::sync::Mutex<()>,
}

impl Accounts {
    /// The service at `socket`; nothing connects until the first call.
    pub(crate) fn new(socket: PathBuf, call_timeout: Duration) -> Self {
        Self {
            socket,
            call_timeout,
            client: tokio::sync::Mutex::new(None),
            push: tokio::sync::Mutex::new(()),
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
    hub: &Hub,
    agent: &AgentId,
    agentd: &DaemonClient,
) -> Result<(), String> {
    let Some(accounts) = &hub.services.accounts else {
        return Ok(());
    };
    let declared = hub
        .lock()
        .agents
        .get(agent)
        .map(|a| a.manifest.accounts.clone())
        .ok_or_else(|| format!("no agent {agent} is declared"))?;
    let _one_at_a_time = accounts.push.lock().await;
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
pub(crate) async fn reconfigure_agent(hub: &Hub, agent: &AgentId) {
    if let Ok(agentd) = hub.agent_client(agent)
        && let Err(e) = push_configuration(hub, agent, &agentd).await
    {
        tracing::warn!(%agent, "pushing the agent's model configuration: {e}");
    }
}

/// Pushes every connected agent's configuration; failures are logged.
pub(crate) async fn reconfigure(hub: &Hub) {
    for (agent, agentd) in hub.connected_agents() {
        if let Err(e) = push_configuration(hub, &agent, &agentd).await {
            tracing::warn!(%agent, "pushing the agent's model configuration: {e}");
        }
    }
}

/// Puts the agents' catalogs (their pi's models, each account's usage by their sessions) into
/// `state`: the models any agent offers, and usage summed over the agents. An agent that can't
/// be asked is named in `models_error` (with one agent, the error alone).
pub(crate) async fn with_catalog(hub: &Hub, mut state: ModelsState) -> ModelsState {
    let declared: Vec<AgentId> = hub.lock().agents.keys().cloned().collect();
    let catalogs = futures::future::join_all(declared.iter().map(|agent| async move {
        let catalog = match hub.agent_client(agent) {
            Err(_) => Err("Can't reach the agent".to_owned()),
            Ok(agentd) => agentd
                .call_with::<ModelsCatalogGet>(
                    &NoParams {},
                    CallOptions {
                        timeout: CallTimeout::After(hub.services.tuning.catalog_timeout),
                        ..CallOptions::default()
                    },
                )
                .await
                .map_err(|e| format!("the agent's models: {e}")),
        };
        (agent, catalog)
    }))
    .await;
    let mut usage: BTreeMap<String, AccountUsage> = BTreeMap::new();
    let mut errors = Vec::new();
    state.models.clear();
    for (agent, catalog) in catalogs {
        let name = |e: String| {
            if declared.len() == 1 {
                e
            } else {
                format!("{agent}: {e}")
            }
        };
        match catalog {
            Ok(catalog) => {
                for model in catalog.models {
                    if !state
                        .models
                        .iter()
                        .any(|m| m.provider == model.provider && m.id == model.id)
                    {
                        state.models.push(model);
                    }
                }
                errors.extend(catalog.error.map(name));
                for (account, used) in catalog.usage {
                    add_usage(usage.entry(account).or_default(), &used);
                }
            }
            Err(e) => errors.push(name(e)),
        }
    }
    if declared.is_empty() {
        errors.push("Can't reach the agent".to_owned());
    }
    state.models_error = (!errors.is_empty()).then(|| errors.join("; "));
    for provider in &mut state.providers {
        provider.usage = usage.get(&provider.id).copied();
    }
    state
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

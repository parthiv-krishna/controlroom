//! The accounts service link (spec §3, §11.3): Settings › Models over its models API socket, and
//! the agent's model configuration, which the controller pushes to the agent.
//!
//! - **Calls:** one connection, opened on first use and again after it is lost; the UI's
//!   `models.*` calls pass through it unchanged (`crate::rpc::passthrough`).
//! - **Configuration:** on every (re)connect to the agent, after every Settings › Models change
//!   and every minute, the controller asks for the configuration of the accounts the agent
//!   declares (`models.configuration`) and pushes it (`models.configure`); the agent ignores one
//!   that changes nothing. Pushes go one at a time, across every owner's hub, from the question
//!   through the push, so an older configuration can't land after a newer one.
//! - **Catalog:** the models pi offers come from the agent's own pi (`models.catalog`), and so
//!   does each account's usage: the controller puts them into the Settings › Models state the
//!   accounts service answers with. A stalled agent doesn't hold up Settings › Models: its
//!   catalog gets [`crate::Tuning::catalog_timeout`].

use std::path::PathBuf;
use std::time::Duration;

use controlroom_protocol::NoParams;
use controlroom_protocol::accounts::ModelsConfigurationParams;
use controlroom_protocol::accounts::ModelsState;
use controlroom_protocol::accounts::methods::ModelsConfiguration;
use controlroom_protocol::agentd::methods::{ModelsCatalogGet, ModelsConfigure};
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

/// Pushes the agent's model configuration to its daemon on `agentd`, after any push under way.
/// Without an accounts service there is nothing to push.
pub(crate) async fn push_configuration(hub: &Hub, agentd: &DaemonClient) -> Result<(), String> {
    let (Some(accounts), Some(agent)) = (&hub.services.accounts, &hub.services.agent) else {
        return Ok(());
    };
    let _one_at_a_time = accounts.push.lock().await;
    let params = serde_json::to_value(ModelsConfigurationParams {
        accounts: agent.accounts.clone(),
    })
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

/// Pushes the configuration to the agent, if it is connected; a failure is logged.
pub(crate) async fn reconfigure(hub: &Hub) {
    if let Some(agentd) = hub.agentd_client()
        && let Err(e) = push_configuration(hub, &agentd).await
    {
        tracing::warn!("pushing the agent's model configuration: {e}");
    }
}

/// Puts the agent's catalog (its pi's models, each account's usage) into `state`.
pub(crate) async fn with_catalog(hub: &Hub, mut state: ModelsState) -> ModelsState {
    let catalog = match hub.agentd_client() {
        None => Err("Can't reach the agent".to_owned()),
        Some(agentd) => agentd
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
    match catalog {
        Ok(catalog) => {
            state.models = catalog.models;
            state.models_error = catalog.error;
            for provider in &mut state.providers {
                provider.usage = catalog.usage.get(&provider.id).copied();
            }
        }
        Err(e) => state.models_error = Some(e),
    }
    state
}

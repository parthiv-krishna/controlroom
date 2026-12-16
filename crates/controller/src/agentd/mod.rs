//! The agent daemon link: one connection to the agent's `controlroom-agentd`, over the agent
//! VM's hybrid vsock socket (port [`AGENTD_PORT`]), kept up with backoff. The agent may be
//! stopped or starting: it is retried until it answers, and the UI shows whether it is reached.
//!
//! After each `hello` (as this controller) it pushes the agent's model configuration
//! ([`crate::accounts`]; again every [`crate::Tuning::configure_every`], so a sign-in made
//! outside Settings › Models reaches the agent too), then subscribes to every session's summary
//! (`sessions.subscribe` from the last applied revision) and resumes every open UI session
//! subscription. Response hooks apply each subscription's result before any of its
//! notifications are routed. Disconnecting does nothing on the agent daemon's side: its
//! sessions keep running.
//!
//! - [`client`]: the line-delimited JSON-RPC client;
//! - [`handshake`]: the controller's `hello`.

pub(crate) mod client;
mod handshake;
mod line;

use std::path::Path;
use std::sync::{Arc, Weak};

use controlroom_protocol::agentd::methods::SessionsSubscribe;
use controlroom_protocol::agentd::{
    AgentdNotification, SessionsSubscribeParams, SessionsSubscribeResult,
};
use controlroom_protocol::manifest::ManifestAgent;
use controlroom_protocol::{RpcNotification, RpcOutcome, RpcResponse};
use controlroom_vsock::{AGENTD_PORT, hybrid};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::task::JoinSet;

use self::client::{CallOptions, ClientOptions, DaemonClient, ResponseHook};
use self::handshake::agentd_hello;
use crate::hub::Hub;

/// Keeps the connection up until the hub is gone (the hub aborts the task on shutdown).
pub(crate) async fn run(hub: Weak<Hub>, agent: ManifestAgent) {
    let socket = Path::new(&agent.vsock_socket);
    let mut attempt: u32 = 0;
    loop {
        let Some(strong) = hub.upgrade() else { return };
        let backoff = strong.services.tuning.backoff;
        let every = strong.services.tuning.configure_every;
        match connect(&strong, socket).await {
            Ok(client) => {
                attempt = 0;
                drop(strong);
                // The periodic push runs on its own task, so a slow one doesn't keep this loop
                // from seeing the connection close; a push still under way skips a tick.
                // Dropping the set (the connection is lost, the hub stops) aborts it.
                let mut periodic = JoinSet::new();
                let reason = loop {
                    tokio::select! {
                        reason = client.closed() => break reason,
                        () = tokio::time::sleep(every) => {
                            while periodic.try_join_next().is_some() {}
                            if !periodic.is_empty() {
                                continue;
                            }
                            let hub = hub.clone();
                            periodic.spawn(async move {
                                if let Some(hub) = hub.upgrade() {
                                    crate::accounts::reconfigure(&hub).await;
                                }
                            });
                        }
                    }
                };
                drop(periodic);
                tracing::info!(%reason, "agent daemon connection lost");
                let Some(strong) = hub.upgrade() else { return };
                strong.agentd_disconnected(&client);
            }
            Err(why) => {
                tracing::warn!(agent = %agent.name, %why, "agent daemon unavailable")
            }
        }
        tokio::time::sleep(backoff.delay(attempt)).await;
        attempt = attempt.saturating_add(1);
    }
}

/// Connects, says hello and runs the post-connect steps.
async fn connect(hub: &Arc<Hub>, socket: &Path) -> Result<DaemonClient, String> {
    let stream = hybrid::connect(socket, AGENTD_PORT)
        .await
        .map_err(|e| format!("connecting: {e}"))?;
    let (reader, writer) = stream.into_split();
    let weak = Arc::downgrade(hub);
    let client = DaemonClient::start(
        reader,
        writer,
        ClientOptions {
            call_timeout: hub.services.tuning.call_timeout,
            ..ClientOptions::default()
        },
        Box::new(move |n| {
            if let Some(hub) = weak.upgrade() {
                on_notification(&hub, n);
            }
        }),
    );
    let hello = agentd_hello(
        &client,
        &hub.services.client_name(),
        hub.services.controller_id,
    )
    .await
    .map_err(|e| {
        client.close();
        e.to_string()
    })?;
    tracing::info!(version = %hello.daemon_version, "connected to the agent daemon");
    // Before anything can launch an agent through this connection: an agent launched before
    // the configuration lands would be replaced right away.
    if let Err(e) = crate::accounts::push_configuration(hub, &client).await {
        tracing::warn!("pushing the agent's model configuration: {e}");
    }
    hub.agentd_connected(client.clone());
    if let Err(e) = subscribe(hub, &client).await {
        client.close();
        hub.agentd_disconnected(&client);
        return Err(e);
    }
    crate::rpc::resubscribe(hub, &client).await;
    Ok(client)
}

/// A hook decoding a subscription result and applying it.
fn hook<T: DeserializeOwned + 'static>(
    hub: &Arc<Hub>,
    apply: impl FnOnce(&Arc<Hub>, T) + Send + 'static,
) -> ResponseHook {
    let hub = hub.clone();
    Box::new(move |response: &RpcResponse<Value>| {
        if let RpcOutcome::Result(value) = &response.outcome {
            match serde_json::from_value::<T>(value.clone()) {
                Ok(result) => apply(&hub, result),
                Err(e) => tracing::warn!(error = %e, "bad agent daemon subscription result"),
            }
        }
    })
}

async fn subscribe(hub: &Arc<Hub>, client: &DaemonClient) -> Result<(), String> {
    let since_rev = hub.lock().global.rev;
    let options = CallOptions {
        on_response: Some(hook(hub, |hub, r: SessionsSubscribeResult| {
            hub.lock().sessions_subscribed(r);
        })),
        ..CallOptions::default()
    };
    client
        .call_with::<SessionsSubscribe>(&SessionsSubscribeParams { since_rev }, options)
        .await
        .map_err(|e| format!("sessions.subscribe failed: {e}"))?;
    Ok(())
}

/// Routes an agent daemon notification (on the reader task).
fn on_notification(hub: &Arc<Hub>, n: RpcNotification<Value>) {
    match AgentdNotification::from_parts(&n.method, n.params) {
        Ok(AgentdNotification::SessionsEvents(p)) => hub.lock().sessions_events(p),
        Ok(AgentdNotification::SessionEvents(p)) => hub.timeline_events(&p),
        Err(e) => {
            tracing::warn!(method = %n.method, error = %e.message, "bad agent daemon notification")
        }
    }
}

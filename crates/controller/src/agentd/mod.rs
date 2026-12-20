//! The links to the agents' daemons: one per declared agent (started by the agent manager,
//! `crate::agents`), each a connection to the agent's `controlroom-agentd` over its VM's hybrid
//! vsock socket (port [`AGENTD_PORT`]), kept up with backoff. An agent may be stopped or
//! starting: it is retried until it answers (at once when the manager sees its VM start), and
//! the UI shows its state.
//!
//! **Identity is the socket** (spec §3.1): everything that arrives on an agent's link is that
//! agent's, whatever its `hello` says. Its sessions feed goes through the agent's [`intake`]
//! (bounded, rate-limited); its timeline events go to its own session subscriptions only.
//!
//! After each `hello` (as this controller) the link pushes the agent's model configuration
//! ([`crate::accounts`]; again every [`crate::Tuning::configure_every`], so a sign-in made
//! outside Settings › Models reaches the agent too), then subscribes to every session's summary
//! (`sessions.subscribe` from the last applied revision) and resumes every hub's open UI session
//! subscriptions on the agent (one link serves every user who may use the agent). Response hooks apply each subscription's result before any of its
//! notifications are routed. A message longer than [`MAX_LINE_BYTES`] is discarded; a
//! subscription result discarded so marks the agent failed ("its sessions feed is too large").
//! The agent's sessions' summaries are saved every [`crate::Tuning::save_summaries_every`] and
//! when the connection is lost. A `hello` refused for another protocol major marks the agent
//! incompatible: the manager restarts it if a newer configuration is waiting. Disconnecting
//! does nothing on the agent daemon's side: its sessions keep running.
//!
//! - [`client`]: the line-delimited JSON-RPC client;
//! - [`handshake`]: the controller's `hello`;
//! - [`intake`]: an agent's sessions feed into the fleet.

pub(crate) mod client;
mod handshake;
pub(crate) mod intake;
mod line;

use std::path::PathBuf;
use std::sync::{Arc, Weak};

use controlroom_protocol::agentd::methods::SessionsSubscribe;
use controlroom_protocol::agentd::{
    AgentdNotification, SessionsSubscribeParams, SessionsSubscribeResult,
};
use controlroom_protocol::ids::AgentId;
use controlroom_protocol::{RpcNotification, RpcOutcome};
use controlroom_vsock::{AGENTD_PORT, hybrid};
use serde_json::Value;
use tokio::sync::Notify;
use tokio::task::JoinSet;

use self::client::{CallOptions, ClientOptions, DaemonClient};
use self::handshake::{HelloError, agentd_hello};
use self::intake::Intake;
use crate::fleet::{Fleet, Rest};

/// The longest message an agent's daemon may send (a sessions snapshot holds up to
/// [`crate::Tuning::max_sessions_per_agent`] summaries, each bounded once taken in).
const MAX_LINE_BYTES: usize = 16 << 20;

/// Why an agent whose sessions snapshot is over [`MAX_LINE_BYTES`] is failed.
const FEED_TOO_LARGE: &str = "its sessions feed is too large";

/// Keeps the agent's connection up and its sessions feed flowing until the fleet is gone or the
/// manager aborts the task. `retry` cuts a backoff short.
pub(crate) async fn run(fleet: Weak<Fleet>, agent: AgentId, socket: PathBuf, retry: Arc<Notify>) {
    let Some(max_sessions) = fleet
        .upgrade()
        .map(|h| h.services.tuning.max_sessions_per_agent)
    else {
        return;
    };
    let intake = Arc::new(Intake::new(max_sessions));
    tokio::join!(
        link(&fleet, &agent, &socket, &intake, &retry),
        intake::apply(fleet.clone(), agent.clone(), &intake),
        save_summaries(&fleet, &agent),
    );
}

/// Saves the agent's changed summaries now and then, until the fleet is gone.
async fn save_summaries(fleet: &Weak<Fleet>, agent: &AgentId) {
    loop {
        let Some(every) = fleet
            .upgrade()
            .map(|h| h.services.tuning.save_summaries_every)
        else {
            return;
        };
        tokio::time::sleep(every).await;
        let Some(fleet) = fleet.upgrade() else { return };
        fleet.save_summaries(Some(agent));
    }
}

async fn link(
    fleet: &Weak<Fleet>,
    agent: &AgentId,
    socket: &std::path::Path,
    intake: &Arc<Intake>,
    retry: &Notify,
) {
    let mut attempt: u32 = 0;
    loop {
        let Some(strong) = fleet.upgrade() else {
            return;
        };
        let backoff = strong.services.tuning.backoff;
        let every = strong.services.tuning.configure_every;
        let rest = strong.rest(agent);
        if rest == Some(Rest::Asleep) {
            // A sleeping agent isn't dialed (its VM may still be shutting down): its wake
            // starts its VM, and the manager retries once it sees it start.
            drop(strong);
            retry.notified().await;
            attempt = 0;
            continue;
        }
        // A waking agent is dialed at the first delay all along: calls wait for it.
        let waking = matches!(rest, Some(Rest::Waking { .. }));
        match connect(&strong, agent, socket, intake).await {
            Ok(client) => {
                attempt = 0;
                drop(strong);
                // The periodic push runs on its own task, so a slow one doesn't keep this loop
                // from seeing the connection close; a push still under way skips a tick.
                // Dropping the set (the connection is lost, the task ends) aborts it.
                let mut periodic = JoinSet::new();
                let reason = loop {
                    tokio::select! {
                        reason = client.closed() => break reason,
                        () = tokio::time::sleep(every) => {
                            while periodic.try_join_next().is_some() {}
                            if !periodic.is_empty() {
                                continue;
                            }
                            let (fleet, agent) = (fleet.clone(), agent.clone());
                            periodic.spawn(async move {
                                if let Some(fleet) = fleet.upgrade() {
                                    crate::accounts::reconfigure_agent(&fleet, &agent).await;
                                }
                            });
                        }
                    }
                };
                drop(periodic);
                tracing::info!(%agent, %reason, "agent daemon connection lost");
                intake.disconnected();
                let Some(strong) = fleet.upgrade() else {
                    return;
                };
                strong.agent_disconnected(agent, &client);
                strong.save_summaries(Some(agent));
            }
            // A stopped agent fails every attempt: only the first of a series is worth a warning.
            Err(why) if attempt == 0 => tracing::warn!(%agent, %why, "agent daemon unavailable"),
            Err(why) => tracing::debug!(%agent, %why, "agent daemon unavailable"),
        }
        // The agent's VM just started: its daemon is coming up, so back off from the start.
        tokio::select! {
            () = tokio::time::sleep(backoff.delay(attempt)) => {
                if !waking {
                    attempt = attempt.saturating_add(1);
                }
            }
            () = retry.notified() => attempt = 0,
        }
    }
}

/// Connects, says hello and runs the post-connect steps.
async fn connect(
    fleet: &Arc<Fleet>,
    agent: &AgentId,
    socket: &std::path::Path,
    intake: &Arc<Intake>,
) -> Result<DaemonClient, String> {
    let stream = hybrid::connect(socket, AGENTD_PORT)
        .await
        .map_err(|e| format!("connecting: {e}"))?;
    let (reader, writer) = stream.into_split();
    let (weak, notified, feed) = (Arc::downgrade(fleet), agent.clone(), intake.clone());
    let client = DaemonClient::start(
        reader,
        writer,
        ClientOptions {
            call_timeout: fleet.services.tuning.call_timeout,
            max_line_bytes: MAX_LINE_BYTES,
            ..ClientOptions::default()
        },
        Box::new(move |n| on_notification(&weak, &notified, &feed, n)),
    );
    let hello = match agentd_hello(
        &client,
        &fleet.services.client_name(),
        fleet.services.controller_id,
    )
    .await
    {
        Ok(hello) => hello,
        Err(e) => {
            client.close();
            if let HelloError::Incompatible { .. } = &e {
                fleet.agent_incompatible(agent, format!("its agent daemon {e}"));
            }
            return Err(e.to_string());
        }
    };
    tracing::info!(%agent, version = %hello.daemon_version, "connected to the agent daemon");
    // Before anything can launch an agent through this connection: an agent launched before
    // the configuration lands would be replaced right away.
    if let Err(e) = crate::accounts::push_configuration(fleet, agent, &client).await {
        tracing::warn!(%agent, "pushing the agent's model configuration: {e}");
    }
    fleet.agent_connected(agent, client.clone());
    if let Err(e) = subscribe(fleet, agent, intake, &client).await {
        client.close();
        intake.disconnected();
        fleet.agent_disconnected(agent, &client);
        if client.discarded_lines() > 0 {
            fleet.agent_feed_failed(agent, FEED_TOO_LARGE);
        }
        return Err(e);
    }
    let members = fleet.lock().hubs();
    for member in members {
        crate::rpc::resubscribe(&member, agent, &client).await;
    }
    Ok(client)
}

async fn subscribe(
    fleet: &Arc<Fleet>,
    agent: &AgentId,
    intake: &Arc<Intake>,
    client: &DaemonClient,
) -> Result<(), String> {
    let since_rev = intake.applied_rev();
    let (hook_fleet, hook_agent, hook_intake) = (fleet.clone(), agent.clone(), intake.clone());
    let options = CallOptions {
        on_response: Some(Box::new(move |response| {
            let RpcOutcome::Result(value) = &response.outcome else {
                return;
            };
            match serde_json::from_value::<SessionsSubscribeResult>(value.clone()) {
                Ok(result) => {
                    let owned = hook_fleet.lock().sessions.owned_by(&hook_agent);
                    hook_intake.subscribed(result, owned);
                }
                Err(e) => {
                    tracing::warn!(agent = %hook_agent, error = %e, "bad sessions.subscribe result")
                }
            }
        })),
        ..CallOptions::default()
    };
    client
        .call_with::<SessionsSubscribe>(&SessionsSubscribeParams { since_rev }, options)
        .await
        .map_err(|e| format!("sessions.subscribe failed: {e}"))?;
    Ok(())
}

/// Routes a notification of `agent`'s daemon (on the reader task).
fn on_notification(
    fleet: &Weak<Fleet>,
    agent: &AgentId,
    intake: &Intake,
    n: RpcNotification<Value>,
) {
    match AgentdNotification::from_parts(&n.method, n.params) {
        Ok(AgentdNotification::SessionsEvents(p)) => intake.events(p),
        Ok(AgentdNotification::SessionEvents(p)) => {
            if let Some(fleet) = fleet.upgrade() {
                fleet.timeline_events(agent, &p);
            }
        }
        Err(e) => {
            tracing::warn!(%agent, method = %n.method, error = %e.message, "bad agent daemon notification")
        }
    }
}

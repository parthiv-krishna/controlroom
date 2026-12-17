//! Table-driven pass-through: session-scoped methods to the daemon of the session's agent (the
//! one the session arrived from, never another), the agent-scoped ones (`agent` names the agent,
//! and is taken out) to that agent's daemon, Settings › Models (`models.*`) to the accounts
//! service.
//!
//! The params are the callee's, unchanged. The controller fills in what only it knows
//! (per [`Fill`]) and forwards the call unchanged otherwise: `op_id`s pass through as they
//! are, and results and errors come back unchanged. A call to a sleeping agent wakes it and
//! waits for it (`crate::Hub::agent_ready`), except `session.mark_read`, which is kept for the
//! agent's next connection and answered at once; while the callee can't be reached otherwise
//! the call fails with `timeout`, and nothing is queued. A Settings › Models change is pushed
//! to the agent (its model configuration), and a Settings › Models state gets the agent's
//! catalog ([`crate::accounts`]).
//!
//! Settings › Models changes (`models.*`) are logged here with the device that made them,
//! never with their params: those can hold an API key, which passes through once and is
//! never stored or logged by the controller. So is every restart of a session's agent
//! (`session.restart`).

use std::sync::Arc;

use controlroom_protocol::accounts::{LoginState, LoginStep, ModelsState};
use controlroom_protocol::agentd::{ReadCursor, SessionMarkReadParams};
use controlroom_protocol::ids::{AgentId, SessionId};
use controlroom_protocol::session::PromptOrigin;
use controlroom_protocol::{ErrorData, RpcError};
use serde_json::{Map, Value};

use super::{Conn, Reply};
use crate::agentd::client::{CallError, CallOptions, CallTimeout};
use crate::errors::{internal, invalid_params};

/// What the controller fills in before forwarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fill {
    /// Nothing.
    None,
    /// `origin`: the user on this connection's device (replacing any value sent).
    PromptOrigin,
    /// `by`: the deciding (or editing) device is this connection's, always (a client's value
    /// is dropped).
    Responder,
}

/// Who answers a passed-through method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum To {
    /// The daemon of the agent of the session in `id`.
    Session,
    /// The daemon of the agent in `agent`.
    Agent,
    /// The accounts service, with what to do after (see [`Models`]).
    Accounts(Models),
}

/// What a Settings › Models call does besides its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Models {
    /// Answers with the Settings › Models state: the agent's catalog goes in.
    State,
    /// Changes the agent's model configuration too: it is pushed, then the state is answered.
    Change,
    /// A sign-in step; a finished sign-in changes the configuration.
    SignIn,
    /// Nothing else.
    Other,
}

/// One passed-through method.
struct Entry {
    method: &'static str,
    to: To,
    fill: Fill,
    /// May take long on the agent daemon (a provider test, pi's sign-in): the slow timeout.
    slow: bool,
    /// What to log with the device that made the call.
    audit: Audit,
}

const fn plain(method: &'static str) -> Entry {
    Entry {
        method,
        to: To::Session,
        fill: Fill::None,
        slow: false,
        audit: Audit::None,
    }
}

const fn fill(method: &'static str, fill: Fill) -> Entry {
    Entry {
        fill,
        ..plain(method)
    }
}

/// A call to an agent's daemon about the agent, not a session.
const fn agent(method: &'static str) -> Entry {
    Entry {
        to: To::Agent,
        ..plain(method)
    }
}

/// A Settings › Models read.
const fn models_read(method: &'static str, after: Models) -> Entry {
    Entry {
        to: To::Accounts(after),
        ..plain(method)
    }
}

/// A Settings › Models change: the device fills `by`, and it is logged.
const fn models_change(method: &'static str, slow: bool, after: Models) -> Entry {
    Entry {
        to: To::Accounts(after),
        fill: Fill::Responder,
        slow,
        audit: Audit::Models,
        ..plain(method)
    }
}

/// What a passed-through call logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Audit {
    /// Nothing.
    None,
    /// A Settings › Models change, with its `provider` param (nothing else: a key).
    Models,
    /// A session's agent restarted, once it succeeded.
    Restart,
}

/// Every passed-through method.
const TABLE: &[Entry] = &[
    fill("session.prompt", Fill::PromptOrigin),
    plain("session.cancel"),
    plain("session.close"),
    plain("session.reopen"),
    plain("session.resume"),
    plain("session.start_fresh"),
    Entry {
        audit: Audit::Restart,
        ..plain("session.restart")
    },
    plain("session.delete"),
    plain("session.update"),
    plain("session.mark_read"),
    plain("session.mark_unread"),
    plain("session.set_option"),
    plain("queue.send_now"),
    plain("queue.edit"),
    plain("queue.remove"),
    plain("queue.reorder"),
    plain("queue.resume"),
    fill("request.respond", Fill::Responder),
    fill("notice.dismiss", Fill::Responder),
    fill("todo.add", Fill::Responder),
    fill("todo.update", Fill::Responder),
    fill("todo.remove", Fill::Responder),
    fill("todo.reorder", Fill::Responder),
    agent("agents.list"),
    agent("settings.get"),
    agent("settings.set"),
    models_read("models.list", Models::State),
    models_change("models.set_key", false, Models::Change),
    models_change("models.set_gateway", false, Models::Change),
    models_change("models.remove", false, Models::Change),
    models_change("models.sign_out", true, Models::Change),
    models_change("models.test", true, Models::State),
    models_change("models.set_defaults", false, Models::Change),
    models_change("models.login_start", true, Models::Other),
    models_change("models.login_input", false, Models::Other),
    models_read("models.login_wait", Models::SignIn),
    models_change("models.login_cancel", false, Models::Other),
    models_change("models.add_account", false, Models::Change),
    models_change("models.rename_account", false, Models::Change),
    models_read("models.accounts", Models::Other),
];

/// Whether `method` is passed through.
pub(crate) fn is_passed_through(method: &str) -> bool {
    TABLE.iter().any(|e| e.method == method)
}

fn entry(method: &str) -> Result<&'static Entry, RpcError> {
    TABLE
        .iter()
        .find(|e| e.method == method)
        .ok_or_else(|| internal(format!("{method} is not passed through")))
}

fn object(params: Value) -> Result<Map<String, Value>, RpcError> {
    match params {
        Value::Object(params) => Ok(params),
        _ => Err(invalid_params("params must be an object")),
    }
}

/// A failed call to `agent`'s daemon, for the UI: its errors pass through unchanged; a lost
/// connection is `timeout`, as while it can't be reached.
pub(crate) fn agentd_error(agent: &AgentId, e: CallError) -> RpcError {
    match e {
        CallError::Rpc(e) => e,
        CallError::Timeout(after) => RpcError::new(
            ErrorData::Timeout,
            format!("agent {agent} didn't answer within {after:?}"),
        ),
        CallError::Closed(_) => RpcError::new(
            ErrorData::Timeout,
            format!("agent {agent} can't be reached"),
        ),
        CallError::Encode(e) => internal(e),
    }
}

/// A failed accounts service call, for the UI: its errors pass through unchanged; while it
/// can't be reached, `timeout`.
fn accounts_error(e: CallError) -> RpcError {
    match e {
        CallError::Rpc(e) => e,
        CallError::Timeout(after) => RpcError::new(
            ErrorData::Timeout,
            format!("the accounts service didn't answer within {after:?}"),
        ),
        CallError::Closed(why) => RpcError::new(ErrorData::Timeout, why),
        CallError::Encode(e) => internal(e),
    }
}

/// Forwards `params` (already validated against the method's type) to the agent daemon or the
/// accounts service.
pub(crate) async fn pass(conn: &Arc<Conn>, method: &str, params: Value) -> Result<Reply, RpcError> {
    let entry = entry(method)?;
    let mut params = object(params)?;
    fill_params(conn, entry.fill, &mut params)?;
    if entry.audit == Audit::Models {
        audit(conn, method, &params);
    }
    let session = params.get("id").and_then(Value::as_str).map(str::to_owned);
    let timeout = if entry.slow {
        CallTimeout::After(conn.hub.services.tuning.slow_call_timeout)
    } else {
        CallTimeout::Default
    };
    let options = CallOptions {
        timeout,
        ..CallOptions::default()
    };
    let value = match entry.to {
        To::Session => {
            let id: SessionId = params
                .get("id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| invalid_params("the session `id` is missing"))?;
            if method == "session.mark_read"
                && let Some(cursor) = keep_read_mark(conn, &params)?
            {
                return Ok(Reply {
                    value: serde_json::to_value(cursor).map_err(|e| internal(e.to_string()))?,
                    after: None,
                });
            }
            let (agent, daemon) = conn.hub.session_ready(id).await?;
            daemon
                .call_raw_with(method, Value::Object(params), options)
                .await
                .map_err(|e| agentd_error(&agent, e))?
        }
        To::Agent => {
            let agent = params
                .remove("agent")
                .and_then(|a| a.as_str().map(AgentId::new))
                .ok_or_else(|| invalid_params("the `agent` is missing"))?;
            conn.hub
                .agent_ready(&agent)
                .await?
                .call_raw_with(method, Value::Object(params), options)
                .await
                .map_err(|e| agentd_error(&agent, e))?
        }
        To::Accounts(after) => {
            let accounts = conn.hub.services.accounts.as_ref().ok_or_else(|| {
                RpcError::new(ErrorData::Unsupported, "no accounts service is configured")
            })?;
            let value = accounts
                .call_raw(method, Value::Object(params), timeout)
                .await
                .map_err(accounts_error)?;
            models_after(&conn.hub, after, value).await?
        }
    };
    if entry.audit == Audit::Restart {
        let session = session.as_deref().unwrap_or("-");
        tracing::info!(%session, device = %device(conn), "session agent restarted");
    }
    Ok(Reply { value, after: None })
}

/// Keeps a `session.mark_read` while its session's agent sleeps (`crate::Hub::keep_read_mark`):
/// the read cursor to answer with, or `None` to pass the call through.
fn keep_read_mark(
    conn: &Conn,
    params: &Map<String, Value>,
) -> Result<Option<ReadCursor>, RpcError> {
    let params: SessionMarkReadParams = serde_json::from_value(Value::Object(params.clone()))
        .map_err(|e| invalid_params(e.to_string()))?;
    Ok(conn.hub.keep_read_mark(&params))
}

/// The connection's device, for the log.
pub(super) fn device(conn: &Conn) -> String {
    conn.device_ref().map_or_else(
        || "an unregistered device".to_owned(),
        |d| format!("{} ({})", d.label, d.device_id),
    )
}

/// Logs a change with its device and provider; never the other params (an API key).
fn audit(conn: &Conn, method: &str, params: &Map<String, Value>) {
    let device = device(conn);
    let provider = params
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("-");
    tracing::info!(%method, %provider, %device, "Settings › Models change");
}

/// Fills `params` per `fill`.
fn fill_params(conn: &Conn, fill: Fill, params: &mut Map<String, Value>) -> Result<(), RpcError> {
    fn encode<T: serde::Serialize>(v: &T) -> Result<Value, RpcError> {
        serde_json::to_value(v).map_err(|e| internal(e.to_string()))
    }
    match fill {
        Fill::None => {}
        Fill::PromptOrigin => {
            let origin = PromptOrigin::User {
                device: conn.device_ref(),
            };
            params.insert("origin".into(), encode(&origin)?);
        }
        Fill::Responder => match conn.device_ref() {
            Some(device) => {
                params.insert("by".into(), encode(&device)?);
            }
            None => {
                params.remove("by");
            }
        },
    }
    Ok(())
}

/// What follows a Settings › Models call (see [`Models`]) before it is answered.
async fn models_after(
    hub: &crate::hub::Hub,
    after: Models,
    value: Value,
) -> Result<Value, RpcError> {
    let decode = |value: Value| {
        serde_json::from_value::<ModelsState>(value).map_err(|e| internal(e.to_string()))
    };
    let state = match after {
        Models::Other => return Ok(value),
        Models::SignIn => {
            let login: LoginState =
                serde_json::from_value(value.clone()).map_err(|e| internal(e.to_string()))?;
            if matches!(login.step, LoginStep::Done { .. }) {
                crate::accounts::reconfigure(hub).await;
            }
            return Ok(value);
        }
        Models::State => decode(value)?,
        Models::Change => {
            let state = decode(value)?;
            crate::accounts::reconfigure(hub).await;
            state
        }
    };
    let state = crate::accounts::with_catalog(hub, state).await;
    serde_json::to_value(state).map_err(|e| internal(e.to_string()))
}

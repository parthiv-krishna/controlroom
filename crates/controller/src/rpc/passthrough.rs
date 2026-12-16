//! Table-driven pass-through of session-scoped methods to the agent daemon.
//!
//! The params are the agent daemon's, unchanged. The controller fills in what only it knows
//! (per [`Fill`]) and forwards the call unchanged otherwise: `op_id`s pass through as they
//! are, and results and errors come back unchanged. While the agent daemon can't be reached
//! the call fails with `timeout`; nothing is queued.
//!
//! Settings › Models changes (`models.*`) are logged here with the device that made them,
//! never with their params: those can hold an API key, which passes through once and is
//! never stored or logged by the controller. So is every restart of a session's agent
//! (`session.restart`).

use std::sync::Arc;

use controlroom_protocol::session::PromptOrigin;
use controlroom_protocol::{ErrorData, RpcError};
use serde_json::{Map, Value};

use super::{Conn, Reply};
use crate::agentd::client::{CallError, CallOptions, CallTimeout};
use crate::errors::{internal, invalid_params};
use crate::hub::agentd_unavailable;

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

/// One passed-through method.
struct Entry {
    method: &'static str,
    fill: Fill,
    /// May take long on the agent daemon (a provider test, pi's sign-in): the slow timeout.
    slow: bool,
    /// What to log with the device that made the call.
    audit: Audit,
}

const fn plain(method: &'static str) -> Entry {
    Entry {
        method,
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

/// A Settings › Models change: the device fills `by`, and it is logged.
const fn models_change(method: &'static str, slow: bool) -> Entry {
    Entry {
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
    plain("agents.list"),
    plain("settings.get"),
    plain("settings.set"),
    plain("models.list"),
    models_change("models.set_key", false),
    models_change("models.set_gateway", false),
    models_change("models.remove", false),
    models_change("models.sign_out", true),
    models_change("models.test", true),
    models_change("models.set_defaults", false),
    models_change("models.login_start", true),
    models_change("models.login_input", false),
    plain("models.login_wait"),
    models_change("models.login_cancel", false),
    models_change("models.add_account", false),
    models_change("models.rename_account", false),
    plain("models.accounts"),
];

/// Whether `method` is passed through to the agent daemon.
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

/// A failed agent daemon call, for the UI: its errors pass through unchanged; a lost
/// connection is `timeout`, as while it can't be reached.
pub(crate) fn agentd_error(e: CallError) -> RpcError {
    match e {
        CallError::Rpc(e) => e,
        CallError::Timeout(after) => RpcError::new(
            ErrorData::Timeout,
            format!("the agent daemon didn't answer within {after:?}"),
        ),
        CallError::Closed(_) => agentd_unavailable(),
        CallError::Encode(e) => internal(e),
    }
}

/// Forwards `params` (already validated against the method's type) to the agent daemon.
pub(crate) async fn pass(conn: &Arc<Conn>, method: &str, params: Value) -> Result<Reply, RpcError> {
    let entry = entry(method)?;
    let mut params = object(params)?;
    fill_params(conn, entry.fill, &mut params)?;
    if entry.audit == Audit::Models {
        audit(conn, method, &params);
    }
    let session = params.get("id").and_then(Value::as_str).map(str::to_owned);
    let options = CallOptions {
        timeout: if entry.slow {
            CallTimeout::After(conn.hub.services.tuning.slow_call_timeout)
        } else {
            CallTimeout::Default
        },
        ..CallOptions::default()
    };
    let value = conn
        .hub
        .agentd()?
        .call_raw_with(method, Value::Object(params), options)
        .await
        .map_err(agentd_error)?;
    if entry.audit == Audit::Restart {
        let session = session.as_deref().unwrap_or("-");
        tracing::info!(%session, device = %device(conn), "session agent restarted");
    }
    Ok(Reply { value, after: None })
}

/// The connection's device, for the log.
fn device(conn: &Conn) -> String {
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

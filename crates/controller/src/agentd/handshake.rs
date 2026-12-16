//! The controller's `hello` to the agent daemon: protocol version, the controller role and the
//! typed refusals the agent daemon can answer with.

use controlroom_protocol::agentd::methods::Hello;
use controlroom_protocol::agentd::{ClientRole, HelloParams, HelloResult};
use controlroom_protocol::ids::ControllerId;
use controlroom_protocol::{
    AGENTD_PROTOCOL_VERSION, ErrorData, Method, ProtocolVersion, UnixMillis,
};
use serde_json::Value;

use super::client::{CallError, DaemonClient};
use crate::limits;

/// Why the handshake failed.
#[derive(Debug, Clone, thiserror::Error)]
pub enum HelloError {
    /// The agent daemon speaks another protocol major.
    #[error("{daemon_version} speaks protocol {protocol_version}, not {expected}")]
    Incompatible {
        /// The daemon's software version.
        daemon_version: String,
        /// The daemon's protocol version.
        protocol_version: ProtocolVersion,
        /// The protocol version this client speaks.
        expected: ProtocolVersion,
    },
    /// Another controller is connected to this daemon (one controller per daemon).
    #[error("another controller ({controller_id}) is connected to this daemon")]
    ControllerConflict {
        /// The connected controller.
        controller_id: ControllerId,
        /// Since when.
        connected_since: UnixMillis,
    },
    /// The call itself failed.
    #[error("daemon hello failed: {0}")]
    Call(CallError),
}

/// Says the agent daemon API `hello` as controller `controller_id`. The daemon's version (a
/// guest's string, shown in the agent's error and logged) is cut to [`limits::VERSION`].
pub async fn agentd_hello(
    client: &DaemonClient,
    client_name: &str,
    controller_id: ControllerId,
) -> Result<HelloResult, HelloError> {
    let mut result: HelloResult =
        typed(hello_value(client, AGENTD_PROTOCOL_VERSION, client_name, controller_id).await?)?;
    limits::cut(&mut result.daemon_version, limits::VERSION);
    check_version(
        AGENTD_PROTOCOL_VERSION,
        &result.daemon_version,
        result.protocol_version,
    )?;
    Ok(result)
}

/// Says `hello` speaking `version` as controller `controller_id` and returns the raw result.
/// Typed refusals (incompatible version, another controller) are mapped; the result's version
/// is not checked.
async fn hello_value(
    client: &DaemonClient,
    version: ProtocolVersion,
    client_name: &str,
    controller_id: ControllerId,
) -> Result<Value, HelloError> {
    let params = HelloParams {
        protocol_version: version,
        client_name: client_name.to_owned(),
        role: ClientRole::Controller { controller_id },
    };
    let params = serde_json::to_value(&params)
        .map_err(|e| HelloError::Call(CallError::Encode(e.to_string())))?;
    match client.call_raw(Hello::NAME, params).await {
        Ok(result) => Ok(result),
        Err(CallError::Rpc(e)) => match e.data {
            Some(ErrorData::IncompatibleVersion {
                protocol_version,
                version: mut daemon_version,
            }) => {
                limits::cut(&mut daemon_version, limits::VERSION);
                Err(HelloError::Incompatible {
                    daemon_version,
                    protocol_version,
                    expected: version,
                })
            }
            Some(ErrorData::ControllerConflict {
                controller_id,
                connected_since,
            }) => Err(HelloError::ControllerConflict {
                controller_id,
                connected_since,
            }),
            _ => Err(HelloError::Call(CallError::Rpc(e))),
        },
        Err(e) => Err(HelloError::Call(e)),
    }
}

/// Decodes a `hello` result; a mismatch fails as `invalid_response`.
fn typed<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, HelloError> {
    serde_json::from_value(value).map_err(|e| {
        HelloError::Call(CallError::Rpc(controlroom_protocol::RpcError::new(
            ErrorData::InvalidResponse,
            format!("malformed hello result: {e}"),
        )))
    })
}

/// A compatible-looking answer with another major is incompatible too.
fn check_version(
    expected: ProtocolVersion,
    daemon_version: &str,
    protocol_version: ProtocolVersion,
) -> Result<(), HelloError> {
    if expected.is_compatible_with(protocol_version) {
        Ok(())
    } else {
        Err(HelloError::Incompatible {
            daemon_version: daemon_version.to_owned(),
            protocol_version,
            expected,
        })
    }
}

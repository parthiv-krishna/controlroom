//! Building the protocol's typed errors.

use controlroom_protocol::error::Resource;
use controlroom_protocol::{ErrorData, RpcError};

use crate::store::StoreError;

/// An unexpected failure on the controller's side.
pub(crate) fn internal(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorData::InternalError, message)
}

/// Params that parse but make no sense.
pub(crate) fn invalid_params(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorData::InvalidParams, message)
}

/// A referenced controller object doesn't exist.
pub(crate) fn not_found(resource: Resource, id: impl ToString) -> RpcError {
    let id = id.to_string();
    let message = format!("no {resource:?} {id}").to_lowercase();
    RpcError::new(ErrorData::NotFound { resource, id }, message)
}

/// A store failure: conflicts are the caller's mistake, anything else is internal.
pub(crate) fn store_error(e: StoreError) -> RpcError {
    match e {
        StoreError::Conflict(message) => invalid_params(message),
        other => {
            tracing::error!(error = %other, "client store");
            internal(other.to_string())
        }
    }
}

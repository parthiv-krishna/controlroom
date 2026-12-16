//! The models API socket (`docs/protocol.md`, the models API): line-delimited JSON-RPC 2.0 for
//! the controller, which passes the UI's `models.*` calls through and asks for an agent's
//! configuration. The socket is 0660 in the service's group, which the controller's user joins.
//!
//! Every line is parsed on its own; a bad line fails only its own id. Each request runs on its
//! own task (a sign-in's `models.login_wait` waits up to 20 s), at most [`MAX_IN_FLIGHT`] per
//! connection, and answers go out through one bounded queue.

use std::sync::Arc;

use controlroom_protocol::accounts::AccountsRequest;
use controlroom_protocol::jsonrpc::encode_line;
use controlroom_protocol::{ErrorData, Message, RpcError, RpcRequest, RpcResponse};
use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Semaphore, mpsc};

use crate::models::Models;

/// Requests of one connection running at once.
pub const MAX_IN_FLIGHT: usize = 16;

/// Longest request line (a key, a gateway: small).
const MAX_LINE_BYTES: u64 = 1 << 20;

/// Answers queued per connection.
const OUT_QUEUE: usize = 64;

/// Serves the controller's connections on `listener` until the runtime stops.
pub async fn serve(models: Arc<Models>, listener: UnixListener) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(connection(models.clone(), stream));
            }
            Err(e) => tracing::warn!("models socket: accept: {e}"),
        }
    }
}

async fn connection(models: Arc<Models>, stream: UnixStream) {
    let (read, mut write) = stream.into_split();
    let (out, mut lines) = mpsc::channel::<String>(OUT_QUEUE);
    let writer = tokio::spawn(async move {
        while let Some(line) = lines.recv().await {
            if write.write_all(line.as_bytes()).await.is_err() {
                return;
            }
        }
    });
    let slots = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
    let mut reader = BufReader::new(read);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut reader)
            .take(MAX_LINE_BYTES + 1)
            .read_until(b'\n', &mut line)
            .await
        {
            Ok(0) | Err(_) => break,
            Ok(_) if line.len() as u64 > MAX_LINE_BYTES => break,
            Ok(_) => {}
        }
        let text = String::from_utf8_lossy(&line);
        if text.trim().is_empty() {
            continue;
        }
        let request = match Message::parse(&text) {
            Ok(Message::Request(request)) => request,
            Ok(_) => continue,
            Err(e) => {
                send(&out, &RpcResponse::<Value>::error(e.id, *e.error)).await;
                continue;
            }
        };
        let Ok(slot) = slots.clone().acquire_owned().await else {
            break;
        };
        let (models, out) = (models.clone(), out.clone());
        tokio::spawn(async move {
            let id = request.id.clone();
            let response = match handle(&models, request).await {
                Ok(value) => RpcResponse::success(id, value),
                Err(error) => RpcResponse::error(Some(id), error),
            };
            send(&out, &response).await;
            drop(slot);
        });
    }
    drop(out);
    let _ = writer.await;
}

async fn send<T: Serialize>(out: &mpsc::Sender<String>, message: &T) {
    match encode_line(message) {
        Ok(line) => {
            let _ = out.send(line).await;
        }
        Err(e) => tracing::error!("encoding an answer: {e}"),
    }
}

/// Runs one request.
pub async fn handle(models: &Models, request: RpcRequest<Value>) -> Result<Value, RpcError> {
    fn json<T: Serialize>(result: Result<T, RpcError>) -> Result<Value, RpcError> {
        result.and_then(|value| {
            serde_json::to_value(value)
                .map_err(|e| RpcError::new(ErrorData::InternalError, e.to_string()))
        })
    }
    match AccountsRequest::from_request(request)? {
        AccountsRequest::ModelsList(_) => json(models.list().await),
        AccountsRequest::ModelsSetKey(p) => json(models.set_key(p).await),
        AccountsRequest::ModelsSetGateway(p) => json(models.set_gateway(p).await),
        AccountsRequest::ModelsRemove(p) => json(models.remove(p).await),
        AccountsRequest::ModelsSignOut(p) => json(models.sign_out(p).await),
        AccountsRequest::ModelsTest(p) => json(models.test(p).await),
        AccountsRequest::ModelsSetDefaults(p) => json(models.set_defaults(p).await),
        AccountsRequest::ModelsLoginStart(p) => json(models.login_start(p).await),
        AccountsRequest::ModelsLoginInput(p) => json(models.login_input(p).await),
        AccountsRequest::ModelsLoginWait(p) => json(models.login_wait(p).await),
        AccountsRequest::ModelsLoginCancel(p) => json(models.login_cancel(p).await),
        AccountsRequest::ModelsAddAccount(p) => json(models.add_account(p).await),
        AccountsRequest::ModelsRenameAccount(p) => json(models.rename_account(p).await),
        AccountsRequest::ModelsAccountsList(_) => json(models.accounts()),
        AccountsRequest::ModelsConfiguration(p) => json(models.configuration(&p.accounts).await),
    }
}

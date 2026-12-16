//! The token broker's socket, `<state>/run/credentials.sock` (0600, under the agent daemon's
//! state dir): one JSON request line, one JSON answer line, then the connection
//! closes. Only processes of the agent daemon's own user are answered.
//!
//! [`ask`] is `controlroom-agentd credential`'s side: it tells an agent daemon that can't be
//! reached ([`Unreachable`], e.g. while it restarts) from one that answered with an error.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream as StdStream;
use std::sync::Arc;
use std::time::Duration;

use controlroom_credentials::credential::Secret;
use controlroom_credentials::{AbsPath, Name, SessionId};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Semaphore;

use super::Broker;

/// How long [`ask`] waits for the answer: longer than the broker waits for a refresh.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);

/// How long a client may take to send its request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// Longest request line.
const MAX_REQUEST_BYTES: u64 = 4096;

/// Requests answered at once.
const MAX_IN_FLIGHT: usize = 64;

/// A credential request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// The session (its credential manifest says where the credential comes from).
    pub session: String,
    /// The session's provider (account) id.
    pub provider: String,
    /// An OAuth token must stay valid this long.
    pub valid_for_secs: u32,
}

/// The answer. Not `Debug`: it carries the credential.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Credential(String),
    Error(String),
}

/// The agent daemon's socket can't be connected to.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Unreachable(std::io::Error);

/// Binds the socket at `path`, replacing a stale one (the caller holds the instance lock).
pub fn bind(path: &AbsPath) -> std::io::Result<UnixListener> {
    match std::fs::remove_file(path.as_path()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let listener = std::os::unix::net::UnixListener::bind(path.as_path())?;
    std::fs::set_permissions(path.as_path(), std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    UnixListener::from_std(listener)
}

/// Answers requests on `listener` until the runtime stops.
pub async fn serve(broker: Broker, listener: UnixListener) {
    let slots = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
    let uid = rustix::process::getuid().as_raw();
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) => {
                tracing::warn!("credentials socket: accept: {e}");
                continue;
            }
        };
        let Ok(slot) = slots.clone().acquire_owned().await else {
            return;
        };
        let broker = broker.clone();
        tokio::spawn(async move {
            if stream.peer_cred().is_ok_and(|peer| peer.uid() == uid) {
                answer(&broker, stream).await;
            }
            drop(slot);
        });
    }
}

async fn answer(broker: &Broker, stream: UnixStream) {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    let mut reader = tokio::io::BufReader::new(read.take(MAX_REQUEST_BYTES));
    let read = tokio::time::timeout(REQUEST_TIMEOUT, reader.read_line(&mut line)).await;
    if !matches!(read, Ok(Ok(n)) if n > 0) {
        return;
    }
    let answer = match serde_json::from_str::<Request>(&line) {
        Ok(request) => match credential(broker, &request).await {
            Ok(secret) => Answer::Credential(secret.expose().to_owned()),
            Err(message) => Answer::Error(message),
        },
        Err(e) => Answer::Error(format!("bad request: {e}")),
    };
    let Ok(mut bytes) = serde_json::to_vec(&answer) else {
        return;
    };
    bytes.push(b'\n');
    let _ = write.write_all(&bytes).await;
    let _ = write.shutdown().await;
}

async fn credential(broker: &Broker, request: &Request) -> Result<Secret, String> {
    let session = SessionId::new(&request.session).map_err(|e| e.to_string())?;
    let provider = Name::new(&request.provider).map_err(|e| e.to_string())?;
    broker
        .session_credential(&session, &provider, request.valid_for_secs)
        .await
}

/// Asks the broker at `path`. The outer error: it can't be reached; the inner one: it (or the
/// exchange) failed.
pub fn ask(path: &AbsPath, request: &Request) -> Result<Result<Secret, String>, Unreachable> {
    let mut stream = StdStream::connect(path.as_path()).map_err(Unreachable)?;
    Ok(exchange(&mut stream, request))
}

fn exchange(stream: &mut StdStream, request: &Request) -> Result<Secret, String> {
    let failed = |e: std::io::Error| format!("the agent daemon didn't answer: {e}");
    stream
        .set_read_timeout(Some(ANSWER_TIMEOUT))
        .map_err(failed)?;
    stream
        .set_write_timeout(Some(REQUEST_TIMEOUT))
        .map_err(failed)?;
    let mut line = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    line.push(b'\n');
    stream.write_all(&line).map_err(failed)?;
    let mut answer = String::new();
    BufReader::new(stream)
        .read_line(&mut answer)
        .map_err(failed)?;
    match serde_json::from_str(&answer) {
        Ok(Answer::Credential(value)) => Ok(Secret::new(value)),
        Ok(Answer::Error(message)) => Err(message),
        Err(_) => Err("the agent daemon's answer is not valid".to_owned()),
    }
}

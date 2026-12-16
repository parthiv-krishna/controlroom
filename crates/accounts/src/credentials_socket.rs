//! The credentials socket (spec §11.2): how each agent's egress gets an account's route and
//! token, with the messages of `controlroom_credentials::credentials_socket`.
//!
//! - **Who asks:** the connection's peer uid, through the host's user names and the manifest's
//!   `egress_user`, names the agent; nothing in a request does. The socket is 0660 in the group
//!   of the egress users.
//! - **What it serves:** only the accounts that agent declares (`not_declared` otherwise): the
//!   route from the preset table, the token from the broker (a key as it is stored).
//! - **How much:** each uid gets [`BURST`] requests, refilled at [`RATE_PER_SEC`] per second;
//!   past that it is answered `unavailable` (the egress caches errors for a few seconds), so one
//!   agent can't load the service every agent shares. A token can be asked to stay valid at most
//!   as long as the egress caches it plus the margin ([`MAX_VALID_FOR_SECS`]), so no request
//!   forces refreshes.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use controlroom_credentials::credentials_socket::{
    Answer, MAX_LINE, Problem, ProblemKind, Request,
};
use controlroom_credentials::presets::CACHE_TTL_SECS;
use controlroom_protocol::manifest::{Manifest, ManifestAgent};
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::credential::capture_validity_secs;
use crate::models::Models;
use crate::users::user_name;

/// Requests a uid may make at once.
pub const BURST: f64 = 40.0;

/// Requests per second a uid's allowance refills by.
pub const RATE_PER_SEC: f64 = 10.0;

/// The longest validity a token request may ask for.
pub const MAX_VALID_FOR_SECS: u32 = capture_validity_secs(CACHE_TTL_SECS);

/// How long a connection may stay idle between requests.
const IDLE: Duration = Duration::from_secs(30);

/// Connections answered at once.
const MAX_CONNECTIONS: usize = 128;

/// The credentials socket's server.
pub struct CredentialsSocket {
    models: Arc<Models>,
    /// The agent manifest.
    manifest: PathBuf,
    /// The host's passwd file (user names).
    passwd: PathBuf,
    allowances: Mutex<HashMap<u32, Allowance>>,
}

/// A uid's request allowance (a token bucket).
struct Allowance {
    left: f64,
    at: Instant,
}

impl CredentialsSocket {
    /// A server answering from `models`, naming agents through `manifest` and `passwd`.
    pub fn new(models: Arc<Models>, manifest: PathBuf, passwd: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            models,
            manifest,
            passwd,
            allowances: Mutex::new(HashMap::new()),
        })
    }

    /// Answers connections on `listener` until the runtime stops.
    pub async fn serve(self: Arc<Self>, listener: UnixListener) {
        let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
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
            let server = self.clone();
            tokio::spawn(async move {
                server.connection(stream).await;
                drop(slot);
            });
        }
    }

    async fn connection(&self, stream: UnixStream) {
        let Ok(uid) = stream.peer_cred().map(|c| c.uid()) else {
            return;
        };
        let agent = self.agent(uid);
        let (read, mut write) = stream.into_split();
        let mut reader = BufReader::new(read);
        let mut line = Vec::new();
        loop {
            line.clear();
            let mut limited = (&mut reader).take(MAX_LINE as u64 + 1);
            match tokio::time::timeout(IDLE, limited.read_until(b'\n', &mut line)).await {
                Ok(Ok(n)) if n > 0 && line.len() <= MAX_LINE => {}
                _ => return,
            }
            let answer = match serde_json::from_slice::<Request>(&line) {
                Ok(request) => self.answer(uid, agent.as_ref(), request).await,
                Err(e) => problem_line(ProblemKind::Unavailable, format!("bad request: {e}")),
            };
            if write.write_all(answer.as_bytes()).await.is_err() {
                return;
            }
        }
    }

    /// The agent whose egress runs as `uid`, if any.
    fn agent(&self, uid: u32) -> Option<ManifestAgent> {
        let user = user_name(&self.passwd, uid)?;
        let text = std::fs::read_to_string(&self.manifest).ok()?;
        match Manifest::parse(&text) {
            Ok(manifest) => manifest.by_egress_user(&user).cloned(),
            Err(e) => {
                tracing::warn!(manifest = %self.manifest.display(), "{e}");
                None
            }
        }
    }

    /// One answer line.
    async fn answer(&self, uid: u32, agent: Option<&ManifestAgent>, request: Request) -> String {
        if !self.allow(uid) {
            return problem_line(
                ProblemKind::Unavailable,
                "too many requests; try again shortly",
            );
        }
        let account = match &request {
            Request::Route { account } | Request::Token { account, .. } => account,
        };
        let Some(agent) = agent else {
            tracing::warn!(uid, %account, "credentials socket: a request from no agent's egress");
            return problem_line(ProblemKind::NotDeclared, "not an agent's egress");
        };
        if !agent.accounts.iter().any(|a| a == account) {
            tracing::warn!(agent = %agent.name, %account, "credentials socket: an undeclared account");
            return problem_line(
                ProblemKind::NotDeclared,
                format!("agent {} doesn't declare the account {account}", agent.name),
            );
        }
        let answer = match &request {
            Request::Route { account } => line(&self.models.route(account).into()),
            Request::Token {
                account,
                valid_for_secs,
            } => {
                let valid_for = (*valid_for_secs).min(MAX_VALID_FOR_SECS);
                line(&self.models.token(account, valid_for).await.into())
            }
        };
        tracing::debug!(agent = %agent.name, ?request, "credentials socket: answered");
        answer
    }

    /// Takes one request from `uid`'s allowance; `false` when it is used up.
    fn allow(&self, uid: u32) -> bool {
        let now = Instant::now();
        let mut allowances = self
            .allowances
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let allowance = allowances.entry(uid).or_insert(Allowance {
            left: BURST,
            at: now,
        });
        let refilled =
            allowance.left + now.duration_since(allowance.at).as_secs_f64() * RATE_PER_SEC;
        allowance.left = refilled.min(BURST);
        allowance.at = now;
        if allowance.left < 1.0 {
            return false;
        }
        allowance.left -= 1.0;
        true
    }
}

/// An answer as one line.
fn line<T: Serialize>(answer: &Answer<T>) -> String {
    let mut text = serde_json::to_string(answer).expect("an answer serializes");
    text.push('\n');
    text
}

fn problem_line(kind: ProblemKind, message: impl Into<String>) -> String {
    line::<()>(&Answer::Error(Problem {
        kind,
        message: message.into(),
    }))
}

#[cfg(test)]
mod tests;

//! The egress test harness: a proxy on a temporary socket, a recording upstream, a stand-in
//! for the accounts service's credentials socket, raw HTTP/1.1 requests and the log.

#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, Uri};
use axum::routing::any;
use controlroom_egress::Egress;
use controlroom_egress::config::Config;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UnixListener, UnixStream};
use tokio::sync::Semaphore;

/// The real secret of the `forge` route.
pub const SECRET: &str = "real-secret-value";
/// What the guest holds instead.
pub const PLACEHOLDER: &str = "controlroom-placeholder";
/// The session cookie [`MockHttpApi`] sets.
pub const UPSTREAM_COOKIE: &str = "session=upstream-session";

/// What an upstream saw of one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    /// Path and query.
    pub uri: String,
    /// `authorization`.
    pub authorization: Option<String>,
    /// `x-api-key`.
    pub api_key: Option<String>,
}

/// A mock HTTP API that records each request and answers with its body length and a session
/// cookie.
pub struct MockHttpApi {
    pub port: u16,
    pub seen: Arc<Mutex<Vec<Seen>>>,
}

impl MockHttpApi {
    pub async fn start() -> Self {
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let app = Router::new()
            .route(
                "/{*rest}",
                any(
                    |State(seen): State<Arc<Mutex<Vec<Seen>>>>,
                     uri: Uri,
                     headers: HeaderMap,
                     body: String| async move {
                        let header = |name: &str| {
                            headers
                                .get(name)
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_owned)
                        };
                        seen.lock().unwrap().push(Seen {
                            uri: uri.to_string(),
                            authorization: header("authorization"),
                            api_key: header("x-api-key"),
                        });
                        (
                            [(SET_COOKIE, UPSTREAM_COOKIE)],
                            format!("upstream got {} bytes", body.len()),
                        )
                    },
                ),
            )
            .with_state(seen.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self { port, seen }
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

/// A TCP echo server (a stand-in for an HTTPS site behind CONNECT).
pub async fn echo() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = stream.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    port
}

/// A stand-in for the accounts service's credentials socket: answers each request line with
/// `answers[account][method]` and records the requests. A held one answers only once
/// [`FakeAccounts::release`]d.
pub struct FakeAccounts {
    pub socket: PathBuf,
    pub requests: Arc<Mutex<Vec<Value>>>,
    gate: Arc<Semaphore>,
}

impl FakeAccounts {
    pub fn start(dir: &Path, answers: Value) -> Self {
        let accounts = Self::start_held(dir, answers);
        accounts.release();
        accounts
    }

    pub fn start_held(dir: &Path, answers: Value) -> Self {
        let socket = dir.join("credentials.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let requests: Arc<Mutex<Vec<Value>>> = Arc::default();
        let answers: Arc<HashMap<String, Value>> =
            Arc::new(serde_json::from_value(answers).unwrap());
        let gate = Arc::new(Semaphore::new(0));
        let (recorded, held) = (requests.clone(), gate.clone());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (answers, recorded, held) = (answers.clone(), recorded.clone(), held.clone());
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let request: Value = serde_json::from_str(&line).unwrap();
                        recorded.lock().unwrap().push(request.clone());
                        drop(held.acquire().await.unwrap());
                        let account = request["account"].as_str().unwrap();
                        let method = request["method"].as_str().unwrap();
                        let answer = answers
                            .get(account)
                            .map(|a| a[method].clone())
                            .unwrap_or(json!({"error": {"kind": "unknown_account",
                                "message": "no such account"}}));
                        let mut out = serde_json::to_vec(&answer).unwrap();
                        out.push(b'\n');
                        write.write_all(&out).await.unwrap();
                    }
                });
            }
        });
        Self {
            socket,
            requests,
            gate,
        }
    }

    /// Lets every answer, held or to come, go out.
    pub fn release(&self) {
        self.gate
            .add_permits(Semaphore::MAX_PERMITS - self.gate.available_permits());
    }

    pub fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }

    /// The recorded requests once there are at least `n`.
    pub async fn requests_at_least(&self, n: usize) -> Vec<Value> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let requests = self.requests();
                if requests.len() >= n {
                    return requests;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the accounts requests")
    }
}

/// A running proxy.
pub struct Proxy {
    pub socket: PathBuf,
    pub log: PathBuf,
    pub secret: PathBuf,
    pub egress: Arc<Egress>,
    pub dir: tempfile::TempDir,
}

/// The base config: a credentialed `forge` route (`token {}` in `authorization`, base path
/// `/base`, GET and POST under `/api/v1`), a read-only `api` route, no accounts, an empty
/// allowlist; `extra` is merged in at the top level.
pub fn config(dir: &Path, upstream_port: u16, extra: Value) -> Value {
    let mut config = json!({
        "agent": "agent-alpha",
        "listen": dir.join("vsock.sock_3128"),
        "log": {"path": dir.join("log/egress.jsonl")},
        "routes": [
            {"name": "forge", "host": "forge.internal",
             "upstream": format!("http://127.0.0.1:{upstream_port}/base/"),
             "allow": ["GET /api/v1/**", "POST /api/v1/repos/*/pulls"],
             "secret": {"file": dir.join("forge-token"), "format": "token {}"}},
            {"name": "api", "host": "api.internal",
             "upstream": format!("http://127.0.0.1:{upstream_port}"), "methods": ["GET"]}
        ],
        "policy": {"kind": "allowlist", "hosts": []}
    });
    for (key, value) in extra.as_object().unwrap() {
        config[key] = value.clone();
    }
    config
}

/// Starts a proxy with [`config`], the forge secret written first.
pub async fn proxy(upstream_port: u16, extra: Value) -> Proxy {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("forge-token"), format!("{SECRET}\n")).unwrap();
    start(dir, |dir| config(dir, upstream_port, extra)).await
}

/// Starts a proxy in `dir` with the config `make` returns.
pub async fn start(dir: tempfile::TempDir, make: impl FnOnce(&Path) -> Value) -> Proxy {
    std::fs::create_dir_all(dir.path().join("log")).unwrap();
    let config: Config = serde_json::from_value(make(dir.path())).unwrap();
    let egress = Egress::new(&config).unwrap();
    let listener = Egress::bind(&config.listen).unwrap();
    tokio::spawn(egress.clone().serve(listener));
    Proxy {
        socket: config.listen.clone(),
        log: config.log.path.clone(),
        secret: dir.path().join("forge-token"),
        egress,
        dir,
    }
}

/// Sends a raw HTTP/1.1 request (with `Connection: close`) and returns the whole response.
pub async fn request(socket: &Path, head: &str, body: &str) -> String {
    let mut stream = UnixStream::connect(socket).await.unwrap();
    let request = format!(
        "{head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

/// Sends a CONNECT and returns the stream once the proxy answered, with the answer's head.
pub async fn connect(socket: &Path, target: &str) -> (UnixStream, String) {
    let mut stream = UnixStream::connect(socket).await.unwrap();
    stream
        .write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let byte = stream.read_u8().await.unwrap();
        head.push(byte);
    }
    (stream, String::from_utf8(head).unwrap())
}

/// The log's lines once it has at least `n` of them.
pub async fn log_entries(log: &Path, n: usize) -> Vec<Value> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let entries = read_log(log);
            if entries.len() >= n {
                return entries;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the log entries")
}

/// The log's lines now.
pub fn read_log(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

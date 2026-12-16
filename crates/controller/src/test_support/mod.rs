//! Test harness (feature `test-support`, Unix only): an in-process agent daemon, the built
//! fake agent, and a UI client driver, for this crate's, the web shell's and the end-to-end
//! tests.
//!
//! - [`FakeAgentd`] is an in-process agent daemon behind a fake hybrid vsock socket, with a
//!   manifest naming it.
//! - [`FakeAccounts`] is an in-process accounts service on a unix socket.
//! - [`UiDriver`] speaks the UI API over a [`UiClient`] and mirrors the state feed.
//!
//! **Finding the binaries.** Integration tests run from `target/<build>/deps/`, so
//! `controlroom-fake-agent` and `controlroom-agentd` are looked up in the target directory
//! above, where `cargo test` of all crates (and crane's `cargoTest`) builds them. An
//! environment variable overrides each path; a missing binary is built once with `$CARGO`.
//!
//! **No sleeps.** Waits poll for a condition with a deadline that only turns a hang into a
//! failure; agents stop at named gates that tests release.

#![allow(clippy::unwrap_used, clippy::missing_panics_doc)]

mod fake_accounts;
mod fake_agentd;
mod wire;

pub use fake_accounts::FakeAccounts;
pub use fake_agentd::{FakeAgentd, session_summary};
pub use wire::Hold;

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

use crate::{CloseReason, UiClient};

/// How long any wait may take before the test fails.
pub const TIMEOUT: Duration = Duration::from_secs(60);

fn target_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let dir = exe.parent().unwrap();
    if dir.file_name().is_some_and(|n| n == "deps") {
        dir.parent().unwrap().to_owned()
    } else {
        dir.to_owned()
    }
}

/// A binary (`bin` of `package`) from the same build as the running test, built if
/// missing; `$<env_override>` overrides the path.
pub fn built_binary(package: &str, bin: &str, env_override: &str) -> PathBuf {
    if let Some(path) = std::env::var_os(env_override) {
        return PathBuf::from(path);
    }
    let dir = target_dir();
    let path = dir.join(bin);
    if !path.exists() {
        let release = dir.file_name().is_some_and(|d| d == "release");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let mut build = Command::new(cargo);
        build.args(["build", "-p", package, "--bin", bin]);
        if release {
            build.arg("--release");
        }
        let status = build
            .status()
            .unwrap_or_else(|e| panic!("building {bin}: {e}"));
        assert!(status.success(), "building {bin} failed");
    }
    assert!(path.exists(), "{} not found", path.display());
    path
}

/// The built `controlroom-fake-agent`.
pub fn fake_agent() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        built_binary(
            "controlroom-fake-agent",
            "controlroom-fake-agent",
            "CONTROLROOM_FAKE_AGENT",
        )
    })
}

/// Writes an executable file from a child shell (writing it from this process could race with
/// concurrent forks and fail with ETXTBSY).
pub fn write_executable(path: &Path, content: &[u8]) {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, content).unwrap();
    let status = Command::new("/bin/sh")
        .arg("-c")
        .arg(r#"cp "$1" "$2" && chmod 755 "$2" && rm -f "$1""#)
        .arg("sh")
        .arg(&tmp)
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        std::fs::metadata(path).unwrap().permissions().mode() & 0o111,
        0o111
    );
}

/// Polls `cond` until it holds, failing after [`TIMEOUT`].
pub async fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The state feed as a client sees it, by id.
#[derive(Debug, Default)]
pub struct Mirror {
    /// Sessions.
    pub sessions: HashMap<String, Value>,
    /// Tasks.
    pub tasks: HashMap<String, Value>,
    /// Devices.
    pub devices: HashMap<String, Value>,
    /// Schedules.
    pub schedules: HashMap<String, Value>,
    /// Contact grants.
    pub contact_grants: HashMap<String, Value>,
    /// The agent link.
    pub agent: Value,
}

impl Mirror {
    /// A session, or `null`.
    pub fn session(&self, id: &str) -> Value {
        self.sessions.get(id).cloned().unwrap_or(Value::Null)
    }

    fn apply_snapshot(&mut self, snapshot: &Value) {
        let index = |list: &Value| -> HashMap<String, Value> {
            list.as_array()
                .into_iter()
                .flatten()
                .map(|v| {
                    let id = v["id"]
                        .as_str()
                        .or(v["device_id"].as_str())
                        .unwrap_or_default();
                    (id.to_owned(), v.clone())
                })
                .collect()
        };
        self.sessions = index(&snapshot["sessions"]);
        self.tasks = index(&snapshot["tasks"]);
        self.devices = index(&snapshot["devices"]);
        self.schedules = index(&snapshot["schedules"]);
        self.contact_grants = index(&snapshot["contact_grants"]);
        self.agent = snapshot["agent"].clone();
    }

    fn apply(&mut self, change: &Value) {
        let id = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        match change["kind"].as_str().unwrap_or_default() {
            "session_upserted" => {
                let s = &change["session"];
                self.sessions.insert(id(&s["id"]), s.clone());
            }
            "session_removed" => {
                self.sessions.remove(&id(&change["session_id"]));
            }
            "task_upserted" => {
                self.tasks
                    .insert(id(&change["task"]["id"]), change["task"].clone());
            }
            "task_removed" => {
                self.tasks.remove(&id(&change["task_id"]));
            }
            "device_upserted" => {
                self.devices
                    .insert(id(&change["device"]["device_id"]), change["device"].clone());
            }
            "device_removed" => {
                self.devices.remove(&id(&change["device_id"]));
            }
            "schedule_upserted" => {
                self.schedules
                    .insert(id(&change["schedule"]["id"]), change["schedule"].clone());
            }
            "schedule_removed" => {
                self.schedules.remove(&id(&change["schedule_id"]));
            }
            "contact_grant_upserted" => {
                self.contact_grants.insert(
                    id(&change["contact_grant"]["id"]),
                    change["contact_grant"].clone(),
                );
            }
            "contact_grant_removed" => {
                self.contact_grants.remove(&id(&change["contact_grant_id"]));
            }
            "agent_changed" => self.agent = change["agent"].clone(),
            _ => {}
        }
    }
}

/// Drives one UI connection: calls, the mirrored state feed, and the other notifications.
pub struct UiDriver {
    client: UiClient,
    next_id: i64,
    responses: HashMap<i64, Value>,
    /// The mirrored state feed.
    pub mirror: Mirror,
    /// `session.events` and other notifications, in arrival order (state events are applied
    /// to [`Self::mirror`] instead).
    pub notifications: Vec<Value>,
    /// The last state cursor applied.
    pub cursor: Option<Value>,
    closed: bool,
}

impl UiDriver {
    /// Wraps a connection.
    pub fn new(client: UiClient) -> Self {
        Self {
            client,
            next_id: 0,
            responses: HashMap::new(),
            mirror: Mirror::default(),
            notifications: Vec::new(),
            cursor: None,
            closed: false,
        }
    }

    /// Sends a raw frame.
    pub async fn send_raw(&mut self, frame: &str) {
        let _ = self.client.send(frame.to_owned()).await;
    }

    /// Sends a request; returns its id.
    pub async fn send(&mut self, method: &str, params: Value) -> i64 {
        self.next_id += 1;
        let id = self.next_id;
        let frame = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send_raw(&frame.to_string()).await;
        id
    }

    /// Handles one inbound frame; `false` once the connection is closed.
    async fn pump(&mut self, deadline: Instant) -> bool {
        if self.closed {
            return false;
        }
        let frame = tokio::time::timeout_at(deadline, self.client.recv()).await;
        let Ok(frame) = frame else { return true };
        let Some(frame) = frame else {
            self.closed = true;
            return false;
        };
        let message: Value = serde_json::from_str(&frame).unwrap();
        if let Some(id) = message.get("id").and_then(Value::as_i64) {
            self.responses.insert(id, message);
        } else if message["method"] == "state.events" {
            for change in message["params"]["changes"].as_array().unwrap() {
                self.mirror.apply(change);
                self.cursor = Some(json!({
                    "epoch": self.cursor.as_ref().map(|c| c["epoch"].clone()).unwrap_or(Value::Null),
                    "rev": change["rev"],
                }));
            }
        } else {
            self.notifications.push(message);
        }
        true
    }

    /// The whole response to request `id`.
    pub async fn response(&mut self, id: i64) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(r) = self.responses.remove(&id) {
                return r;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for response {id}"
            );
            assert!(
                self.pump(deadline).await,
                "the connection closed before response {id}"
            );
        }
    }

    /// Calls `method`: `Ok(result)` or `Err(error)`.
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.send(method, params).await;
        let response = self.response(id).await;
        match response.get("error") {
            Some(error) => Err(error.clone()),
            None => Ok(response["result"].clone()),
        }
    }

    /// Calls `method` and expects success.
    pub async fn ok(&mut self, method: &str, params: Value) -> Value {
        self.call(method, params.clone())
            .await
            .unwrap_or_else(|e| panic!("{method} {params} failed: {e}"))
    }

    /// Calls `method` and expects an error of `kind`.
    pub async fn err(&mut self, method: &str, params: Value, kind: &str) -> Value {
        let error = self
            .call(method, params.clone())
            .await
            .map(|r| panic!("{method} {params} succeeded: {r}"))
            .unwrap_err();
        assert_eq!(error["data"]["kind"], kind, "{method}: {error}");
        error
    }

    /// `hello` (with `device`) and `devices.register`.
    pub async fn hello(&mut self, device: &str, label: &str) -> Value {
        let hello = self
            .ok(
                "hello",
                json!({"protocol_version": {"major": 1, "minor": 0}, "device_id": device}),
            )
            .await;
        self.ok(
            "devices.register",
            json!({"device_id": device, "label": label}),
        )
        .await;
        hello
    }

    /// `state.subscribe` from scratch, mirroring the snapshot.
    pub async fn subscribe_state(&mut self) -> Value {
        let result = self.ok("state.subscribe", json!({"since": null})).await;
        self.mirror.apply_snapshot(&result["snapshot"]);
        self.cursor = Some(result["cursor"].clone());
        result
    }

    /// Waits until `pred` holds for the mirrored state, failing after [`TIMEOUT`].
    pub async fn wait(&mut self, what: &str, pred: impl Fn(&Mirror) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !pred(&self.mirror) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; sessions: {:#?}",
                self.mirror.sessions
            );
            if !self.pump(deadline).await {
                assert!(pred(&self.mirror), "closed while waiting for {what}");
            }
        }
    }

    /// Waits for a notification matching `pred`, taking it out of the log.
    pub async fn notification(&mut self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(i) = self.notifications.iter().position(&pred) {
                return self.notifications.remove(i);
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            assert!(self.pump(deadline).await, "closed while waiting for {what}");
        }
    }

    /// Waits until the controller closes the connection; returns why.
    pub async fn closed(&mut self) -> Option<CloseReason> {
        let deadline = Instant::now() + TIMEOUT;
        while self.pump(deadline).await {
            assert!(Instant::now() < deadline, "timed out waiting for the close");
        }
        self.client.close_reason()
    }
}

/// A text prompt's content.
pub fn text(s: &str) -> Value {
    json!([{"kind": "text", "text": s}])
}

/// A fresh op id.
pub fn op() -> String {
    controlroom_protocol::ids::OpId::generate().0
}

/// A scenario whose replies are plain texts, in order.
pub fn texts(replies: &[&str]) -> Value {
    json!({"replies": replies.iter().map(|t| json!({"content": [{"type": "text", "text": t}]})).collect::<Vec<_>>()})
}

/// A reply that streams `before`, waits at `gate`, then streams `after`.
pub fn gated(before: &str, gate: &str, after: &str) -> Value {
    json!({"content": [
        {"type": "text", "text": before},
        {"type": "gate", "name": gate},
        {"type": "text", "text": after},
    ]})
}

/// A reply that runs a tool behind a permission dialog.
pub fn permission(title: &str) -> Value {
    json!({"content": [{"type": "tool_call", "id": "call_1", "name": "bash",
        "args": {"command": "rm -rf build"}, "result": "removed",
        "permission": {"title": title}}]})
}

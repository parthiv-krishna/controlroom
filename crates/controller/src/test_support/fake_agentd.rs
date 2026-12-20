//! An in-process fake agent daemon behind a fake hybrid vsock socket (it answers cloud-hypervisor's
//! `CONNECT <port>` handshake, then the controller's `hello`), with a manifest naming it: it serves
//! a sessions feed the test edits and records every pass-through call. The test can
//! make any method fail instead ([`FakeAgentd::refuse`]).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use controlroom_protocol::agentd::notifications::SessionsEvents;
use controlroom_protocol::agentd::{
    DaemonSettings, HelloResult, PromptResult, RetentionPolicy, SessionCreateParams,
    SessionCreateResult, SessionEventsParams, SessionsChange, SessionsEvent, SessionsEventsParams,
    SessionsSnapshot, SessionsSubscribeParams, SessionsSubscribeResult,
};
use controlroom_protocol::ids::{DaemonId, SessionId, SubscriptionId};
use controlroom_protocol::session::{SessionState, SessionSummary};
use controlroom_protocol::{AGENTD_PROTOCOL_VERSION, ErrorData, Rev, RpcError, UnixMillis};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use super::fake_terminals::{FakeTerminals, terminal_hello};
use super::wait_until;
use super::wire::{Hold, Holds, Peer, serve};

#[derive(Default)]
struct State {
    peer: Option<Peer>,
    hellos: u32,
    rev: u64,
    sessions: Vec<SessionSummary>,
    sessions_sub: Option<SubscriptionId>,
    calls: Vec<(String, Value)>,
    created: HashMap<String, SessionCreateResult>,
    /// The latest `session.subscribe` per session.
    session_subs: HashMap<SessionId, SubscriptionId>,
    /// `session.prompt` results by op id (a repeat returns the first), in order.
    prompts: Vec<(String, Value, Value)>,
    /// Results of otherwise acknowledged methods, by method.
    results: HashMap<String, Value>,
    /// Errors that methods answer instead, by method.
    errors: HashMap<String, RpcError>,
    /// Refusing connections.
    down: bool,
    held: Holds,
    terminals: FakeTerminals,
    /// Its manifest entry's `idle_stop_s`.
    idle_stop_s: Option<u32>,
    /// Its manifest entry's `access` (none: absent).
    access: Option<Value>,
}

/// The fake agent daemon. Dropping it stops listening and closes its connection.
pub struct FakeAgentd {
    name: String,
    path: PathBuf,
    state: Arc<Mutex<State>>,
    accept: tokio::task::JoinHandle<()>,
    dir: tempfile::TempDir,
}

impl Drop for FakeAgentd {
    fn drop(&mut self) {
        self.accept.abort();
        if let Some(peer) = self.state.lock().unwrap().peer.take() {
            peer.close();
        }
    }
}

impl FakeAgentd {
    /// The agent `agent-alpha`, listening on a fresh socket.
    pub async fn start() -> Self {
        Self::named("agent-alpha").await
    }

    /// The agent `name`, listening on a fresh socket.
    pub async fn named(name: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("cragentd")
            .tempdir()
            .unwrap();
        let path = dir.path().join("agentd.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let state: Arc<Mutex<State>> = Arc::default();
        let accept = tokio::spawn({
            let state = state.clone();
            async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    if state.lock().unwrap().down || !handshake(&mut stream).await {
                        continue;
                    }
                    let Some(first) = first_line(&mut stream).await else {
                        continue;
                    };
                    let (reader, writer) = stream.into_split();
                    if let Some(hello) = terminal_hello(&String::from_utf8_lossy(&first)) {
                        let terminals = state.lock().unwrap().terminals.clone();
                        tokio::spawn(async move { terminals.serve(reader, writer, hello).await });
                        continue;
                    }
                    let stream = tokio::io::join(std::io::Cursor::new(first).chain(reader), writer);
                    let st = state.clone();
                    let peer = serve(stream, move |peer, method, params| {
                        let st = st.clone();
                        async move {
                            let result = handle(&st, peer, &method, params);
                            let held = st.lock().unwrap().held.take(&method);
                            if let Some(held) = held {
                                let _ = held.await;
                            }
                            result
                        }
                    });
                    // One controller at a time: a new connection replaces the old one.
                    if let Some(old) = state.lock().unwrap().peer.replace(peer) {
                        old.close();
                    }
                }
            }
        });
        Self {
            name: name.to_owned(),
            path,
            state,
            accept,
            dir,
        }
    }

    /// The agent's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The agent's VM state directory, where tests put microvm.nix's `current` and `booted`
    /// links.
    pub fn vm_state_dir(&self) -> PathBuf {
        self.dir.path().to_owned()
    }

    /// Its egress log (nothing writes it but the test).
    pub fn egress_log(&self) -> PathBuf {
        self.dir.path().join("egress.jsonl")
    }

    /// The agent's manifest entry: its vsock socket, its VM unit `microvm@<name>.service`,
    /// state directory and egress log, the account `mock`, a forge route, an allowed host, its
    /// idle stop (none unless [`Self::set_idle_stop`]) and who may use it (admins only unless
    /// [`Self::set_access`]).
    pub fn manifest_entry(&self) -> Value {
        let mut entry = json!({
            "name": self.name, "vsock_socket": self.path,
            "vm_unit": format!("microvm@{}.service", self.name),
            "vm_state_dir": self.vm_state_dir(),
            "egress_user": format!("cr-egress-{}", self.name), "accounts": ["mock"],
            "egress_log": self.egress_log(), "memory": 2048, "vcpus": 2,
            "routes": [{"name": "forge", "host": "forge.internal"}],
            "egress_allow": ["*.example.org"],
            "idle_stop_s": self.lock().idle_stop_s,
        });
        if let Some(access) = self.lock().access.clone() {
            entry["access"] = access;
        }
        entry
    }

    /// Declares the users and groups who may use the agent (in the manifests written after).
    pub fn set_access(&self, users: &[&str], groups: &[&str]) {
        self.lock().access = Some(json!({"users": users, "groups": groups}));
    }

    /// Declares the agent to be stopped after `seconds` idle (in the manifests written after).
    pub fn set_idle_stop(&self, seconds: u32) {
        self.lock().idle_stop_s = Some(seconds);
    }

    /// A manifest declaring this fake alone, for `ControllerConfig::agents_manifest`.
    pub fn manifest(&self) -> PathBuf {
        let manifest = self.path.with_file_name("agents.json");
        super::write_manifest(&manifest, &[self]);
        manifest
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// The fake's terminals.
    pub fn terminals(&self) -> FakeTerminals {
        self.lock().terminals.clone()
    }

    /// How many `hello`s it answered.
    pub fn hellos(&self) -> u32 {
        self.lock().hellos
    }

    /// Waits for the controller's next `sessions.subscribe` after `hello` number `n`.
    pub async fn wait_connected(&self, n: u32) {
        wait_until("the controller subscribes to the sessions", || {
            let st = self.lock();
            st.hellos >= n && st.sessions_sub.is_some()
        })
        .await;
    }

    /// Holds the next call of `method`, once recorded and answered, until the [`Hold`] is
    /// released.
    pub fn hold(&self, method: &str) -> Hold {
        self.lock().held.hold(method)
    }

    /// Drops the controller's connection (it reconnects).
    pub fn drop_connection(&self) {
        let mut st = self.lock();
        st.sessions_sub = None;
        if let Some(peer) = st.peer.take() {
            peer.close();
        }
    }

    /// Every call of `method` received, its params in order.
    pub fn calls(&self, method: &str) -> Vec<Value> {
        self.lock()
            .calls
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
            .collect()
    }

    /// Answers every later call of `method` (one the fake only acknowledges otherwise) with
    /// `result`.
    pub fn answer_with(&self, method: &str, result: Value) {
        self.lock().results.insert(method.to_owned(), result);
    }

    /// Answers every later call of `method` with `error` (until [`Self::accept`]).
    pub fn refuse(&self, method: &str, error: RpcError) {
        self.lock().errors.insert(method.to_owned(), error);
    }

    /// Handles `method` normally again.
    pub fn accept(&self, method: &str) {
        self.lock().errors.remove(method);
    }

    /// Every prompt delivered (once per op id), in order.
    pub fn prompts(&self) -> Vec<Value> {
        self.lock()
            .prompts
            .iter()
            .map(|(_, p, _)| p.clone())
            .collect()
    }

    /// Takes the agent daemon away (the controller's connection drops and new ones are
    /// refused) or brings it back.
    pub fn set_down(&self, down: bool) {
        self.lock().down = down;
        if down {
            self.drop_connection();
        }
    }

    /// Adds or replaces a session and publishes it.
    pub fn upsert_session(&self, session: SessionSummary) {
        let mut st = self.lock();
        st.sessions.retain(|s| s.id != session.id);
        st.sessions.push(session.clone());
        publish(
            &mut st,
            SessionsEvent::SessionUpserted {
                session: Box::new(session),
            },
        );
    }

    /// Removes a session and publishes it.
    pub fn remove_session(&self, id: SessionId) {
        let mut st = self.lock();
        st.sessions.retain(|s| s.id != id);
        publish(&mut st, SessionsEvent::SessionRemoved { id });
    }

    /// Streams `text` into session `id`'s timeline at `seq` (to its latest subscription).
    pub fn append_text(&self, id: SessionId, seq: u64, text: &str) {
        let st = self.lock();
        let (Some(peer), Some(sub)) = (&st.peer, st.session_subs.get(&id)) else {
            panic!("session {id} has no subscription");
        };
        peer.notify::<controlroom_protocol::agentd::notifications::SessionEvents>(
            SessionEventsParams {
                subscription_id: *sub,
                id,
                head_seq: controlroom_protocol::Seq(seq),
                ops: vec![controlroom_protocol::timeline::TimelineOp::AppendText {
                    id: controlroom_protocol::ids::ItemId::new("m1"),
                    text: text.to_owned(),
                    seq_from: controlroom_protocol::Seq(seq),
                    seq_to: controlroom_protocol::Seq(seq),
                }],
                raw: vec![],
                detail: None,
            },
        );
    }

    /// The current summary of a session.
    pub fn session(&self, id: SessionId) -> Option<SessionSummary> {
        self.lock().sessions.iter().find(|s| s.id == id).cloned()
    }
}

/// Records a change and sends it to the subscribed controller.
fn publish(st: &mut State, event: SessionsEvent) {
    st.rev += 1;
    if let (Some(peer), Some(sub)) = (&st.peer, st.sessions_sub) {
        peer.notify::<SessionsEvents>(SessionsEventsParams {
            subscription_id: sub,
            changes: vec![SessionsChange {
                rev: Rev(st.rev),
                event,
            }],
        });
    }
}

/// A new idle session, created now.
pub fn session_summary(id: SessionId) -> SessionSummary {
    let now = UnixMillis::now();
    serde_json::from_value(json!({
        "id": id, "name": null, "title": null,
        "created_at": now, "updated_at": now, "closed_at": null,
        "workdir": "~/work",
        "state": "idle", "last_outcome": null, "last_error": null, "read_seq": 0,
        "last_turn_end_seq": 0, "unread": false, "preview": "", "attention": null,
        "context": null,
        "queue": {"len": 0, "paused": false, "auto_send": true, "send_now_pending": false},
        "requests": [], "todo": null,
        "options": [], "agent_live": true, "resumable": true
    }))
    .unwrap()
}

fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, RpcError> {
    Ok(serde_json::to_value(v).unwrap())
}

fn handle(
    state: &Mutex<State>,
    peer: Peer,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    let mut st = state.lock().unwrap();
    st.calls.push((method.to_owned(), params.clone()));
    if let Some(error) = st.errors.get(method) {
        return Err(error.clone());
    }
    match method {
        "hello" => {
            st.hellos += 1;
            to_value(&HelloResult {
                daemon_version: "0.0.0-fake".into(),
                protocol_version: AGENTD_PROTOCOL_VERSION,
                daemon_id: DaemonId::generate(),
                capabilities: vec![],
            })
        }
        "sessions.subscribe" => {
            let p: SessionsSubscribeParams = serde_json::from_value(params).unwrap();
            let sub = SubscriptionId::generate();
            st.sessions_sub = Some(sub);
            let snapshot = (p.since_rev != Some(Rev(st.rev))).then(|| SessionsSnapshot {
                sessions: st.sessions.clone(),
                settings: DaemonSettings {
                    idle_timeout_h: 48,
                    retention: RetentionPolicy {
                        delete_closed_after_days: None,
                    },
                },
            });
            to_value(&SessionsSubscribeResult {
                subscription_id: sub,
                rev: Rev(st.rev),
                snapshot,
            })
        }
        "session.create" => {
            let p: SessionCreateParams = serde_json::from_value(params).unwrap();
            if let Some(done) = st.created.get(&p.op_id.0) {
                return to_value(done);
            }
            let mut session = session_summary(SessionId::generate());
            session.name = p.name.clone();
            let result = SessionCreateResult {
                session: session.clone(),
                prompt: p.prompt.as_ref().map(|_| PromptResult::Queued {
                    queue_id: controlroom_protocol::ids::QueueId::generate(),
                }),
            };
            st.created.insert(p.op_id.0.clone(), result.clone());
            st.sessions.push(session.clone());
            publish(
                &mut st,
                SessionsEvent::SessionUpserted {
                    session: Box::new(session),
                },
            );
            to_value(&result)
        }
        "session.subscribe" => {
            let id: SessionId = serde_json::from_value(params["id"].clone()).unwrap();
            let sub = SubscriptionId::generate();
            st.session_subs.insert(id, sub);
            st.peer = Some(peer);
            Ok(json!({
            "subscription_id": sub, "head_seq": 0,
            "detail": {"agent_sessions": [], "queue": [], "todos": [],
                       "auto_continue": {"status": "off", "reason": null, "runs_used": 0, "budget": 0}},
            }))
        }
        "session.prompt" => prompt(&mut st, params),
        "models.catalog" => Ok(st
            .results
            .get(method)
            .cloned()
            .unwrap_or_else(|| json!({"models": [], "error": null, "usage": {}}))),
        "doctor.report" | "agents.list" => Err(RpcError::new(ErrorData::Unsupported, "fake")),
        "terminal.open" | "terminal.list" | "terminal.close" => st.terminals.call(method, params),
        _ => Ok(st.results.get(method).cloned().unwrap_or_else(|| json!({}))),
    }
}

/// `session.prompt`: once per op id (a repeat returns the first result); a working session
/// skips or queues by `if_busy`; a closed one refuses; an unknown one is `unknown_session`.
fn prompt(st: &mut State, params: Value) -> Result<Value, RpcError> {
    let op = params["op_id"].as_str().unwrap_or_default().to_owned();
    if let Some((_, _, done)) = st.prompts.iter().find(|(o, _, _)| *o == op) {
        return Ok(done.clone());
    }
    let id: SessionId = serde_json::from_value(params["id"].clone()).unwrap();
    let Some(session) = st.sessions.iter().find(|s| s.id == id) else {
        return Err(RpcError::new(
            ErrorData::UnknownSession { id },
            "no such session",
        ));
    };
    let result = match session.state {
        SessionState::Closed => {
            return Err(RpcError::new(
                ErrorData::InvalidState {
                    state: SessionState::Closed,
                },
                "closed",
            ));
        }
        SessionState::Working if params["if_busy"] == "skip" => json!({"outcome": "skipped"}),
        SessionState::Working => {
            json!({"outcome": "queued", "queue_id": controlroom_protocol::ids::QueueId::generate()})
        }
        _ => json!({"outcome": "sent"}),
    };
    st.prompts.push((op, params, result.clone()));
    Ok(result)
}

/// cloud-hypervisor's side of the hybrid vsock handshake: `CONNECT 1024\n`, answered
/// `OK <port>\n`; `false` for another port or a broken handshake.
async fn handshake(stream: &mut UnixStream) -> bool {
    let mut line = Vec::new();
    while !line.ends_with(b"\n") {
        match stream.read_u8().await {
            Ok(byte) if line.len() < 64 => line.push(byte),
            _ => return false,
        }
    }
    if line != format!("CONNECT {}\n", controlroom_vsock::AGENTD_PORT).as_bytes() {
        return false;
    }
    stream.write_all(b"OK 1073741824\n").await.is_ok()
}

/// The first line of a connection, after the handshake (bounded); `None` if it breaks first.
async fn first_line(stream: &mut UnixStream) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    while !line.ends_with(b"\n") {
        match stream.read_u8().await {
            Ok(byte) if line.len() < 64 * 1024 => line.push(byte),
            _ => return None,
        }
    }
    Some(line)
}

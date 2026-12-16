//! The fake agent daemon's terminals: `terminal.open|list|close`, and terminal streams on
//! connections of their own (`hello` with the `terminal` role, `terminal.attach`, then frames).
//! A fake terminal echoes what is typed, keeps everything it printed for the replay, records the
//! resizes, and ends when the test says so or it is closed. The test may also list a terminal
//! of any id ([`FakeTerminals::add`]) and print into one ([`FakeTerminals::print`]); how many
//! bytes reached the controller's socket is counted ([`FakeTerminals::written`]), and how many
//! frames wait to be written ([`FakeTerminals::queued`]). Its streams can stop reading
//! ([`FakeTerminals::stop_reading`]), as a hung guest would.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use controlroom_protocol::agentd::{
    HelloResult, Terminal, TerminalList, TerminalOpenParams, TerminalRef,
};
use controlroom_protocol::ids::{DaemonId, RemotePath, TerminalId, UnixMillis};
use controlroom_protocol::jsonrpc::encode_line;
use controlroom_protocol::terminal::frames::{
    Decoder, Frame as _, FromAgentd, TerminalExit, ToAgentd,
};
use controlroom_protocol::{
    AGENTD_PROTOCOL_VERSION, ErrorData, Message, Resource, RpcError, RpcResponse,
};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::mpsc;

struct FakeTerminal {
    info: Terminal,
    /// Everything it printed (the replay).
    output: Vec<u8>,
    typed: Vec<u8>,
    resizes: Vec<(u16, u16)>,
    /// The attached streams.
    streams: Vec<mpsc::UnboundedSender<FromAgentd>>,
}

impl FakeTerminal {
    /// Prints `bytes` to every attached stream; returns how many frames that queued.
    fn print(&mut self, bytes: &[u8]) -> usize {
        self.output.extend_from_slice(bytes);
        self.streams
            .retain(|s| s.send(FromAgentd::Output(bytes.to_vec())).is_ok());
        self.streams.len()
    }

    fn end(&mut self, exit: TerminalExit) {
        for stream in self.streams.drain(..) {
            let _ = stream.send(FromAgentd::Exit(exit));
        }
    }
}

/// The fake's terminals.
#[derive(Clone, Default)]
pub struct FakeTerminals {
    terminals: Arc<Mutex<BTreeMap<TerminalId, FakeTerminal>>>,
    written: Arc<AtomicUsize>,
    queued: Arc<AtomicUsize>,
    deaf: Arc<AtomicBool>,
}

impl FakeTerminals {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<TerminalId, FakeTerminal>> {
        self.terminals.lock().unwrap()
    }

    /// Lists `terminal` from now on (any id: the test plays a guest naming another agent's).
    pub fn add(&self, terminal: Terminal) {
        self.lock().insert(
            terminal.id,
            FakeTerminal {
                info: terminal,
                output: Vec::new(),
                typed: Vec::new(),
                resizes: Vec::new(),
                streams: Vec::new(),
            },
        );
    }

    /// Prints `bytes` on terminal `id`.
    pub fn print(&self, id: TerminalId, bytes: &[u8]) {
        if let Some(terminal) = self.lock().get_mut(&id) {
            let queued = terminal.print(bytes);
            self.queued.fetch_add(queued, Ordering::SeqCst);
        }
    }

    /// Ends terminal `id` as if its shell exited with `code`.
    pub fn exit(&self, id: TerminalId, code: i32) {
        if let Some(mut terminal) = self.lock().remove(&id) {
            terminal.end(TerminalExit {
                code: Some(code),
                signal: None,
            });
        }
    }

    /// Cuts terminal `id`'s streams, as a broken link would (the terminal stays).
    pub fn cut(&self, id: TerminalId) {
        if let Some(terminal) = self.lock().get_mut(&id) {
            terminal.streams.clear();
        }
    }

    /// What was typed into terminal `id`.
    pub fn typed(&self, id: TerminalId) -> Vec<u8> {
        self.lock()
            .get(&id)
            .map(|t| t.typed.clone())
            .unwrap_or_default()
    }

    /// The resizes of terminal `id`.
    pub fn resizes(&self, id: TerminalId) -> Vec<(u16, u16)> {
        self.lock()
            .get(&id)
            .map(|t| t.resizes.clone())
            .unwrap_or_default()
    }

    /// How many terminal streams are attached to terminal `id`.
    pub fn attached(&self, id: TerminalId) -> usize {
        self.lock().get(&id).map_or(0, |t| t.streams.len())
    }

    /// Streams attached from now on never read what the controller sends.
    pub fn stop_reading(&self) {
        self.deaf.store(true, Ordering::SeqCst);
    }

    /// Bytes written to the controller on terminal streams so far.
    pub fn written(&self) -> usize {
        self.written.load(Ordering::SeqCst)
    }

    /// Frames waiting to be written to the controller.
    pub fn queued(&self) -> usize {
        self.queued.load(Ordering::SeqCst)
    }

    /// Answers a `terminal.*` call of the agent daemon API.
    pub(super) fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        match method {
            "terminal.open" => {
                let p: TerminalOpenParams = serde_json::from_value(params).unwrap();
                let cwd = p.cwd.unwrap_or_else(|| RemotePath::new("~"));
                let terminal = Terminal {
                    id: TerminalId::generate(),
                    name: p.name.unwrap_or_else(|| "fake".into()),
                    cwd,
                    created_at: UnixMillis::now(),
                };
                self.add(terminal.clone());
                Ok(serde_json::to_value(terminal).unwrap())
            }
            "terminal.list" => {
                let terminals = self.lock().values().map(|t| t.info.clone()).collect();
                Ok(serde_json::to_value(TerminalList { terminals }).unwrap())
            }
            "terminal.close" => {
                let p: TerminalRef = serde_json::from_value(params).unwrap();
                let mut terminal = self.lock().remove(&p.id).ok_or_else(|| not_found(p.id))?;
                terminal.end(TerminalExit {
                    code: None,
                    signal: Some(1),
                });
                Ok(serde_json::json!({}))
            }
            other => Err(RpcError::new(ErrorData::MethodNotFound, other.to_owned())),
        }
    }

    /// Serves a terminal stream whose `hello` (request `hello_id`) was read already.
    pub(super) async fn serve<R: AsyncRead + Unpin>(
        &self,
        reader: R,
        mut writer: OwnedWriteHalf,
        hello_id: controlroom_protocol::RpcId,
    ) {
        let hello = HelloResult {
            daemon_version: "0.0.0-fake".into(),
            protocol_version: AGENTD_PROTOCOL_VERSION,
            daemon_id: DaemonId::generate(),
            capabilities: vec![],
        };
        let mut reader = BufReader::new(reader);
        if respond(&mut writer, RpcResponse::success(hello_id, hello))
            .await
            .is_err()
        {
            return;
        }
        let mut line = String::new();
        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let Ok(Message::Request(request)) = Message::parse(&line) else {
            return;
        };
        let id: TerminalId = serde_json::from_value(request.params["id"].clone()).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let replay = self.lock().get_mut(&id).map(|terminal| {
            terminal.streams.push(tx);
            terminal.output.clone()
        });
        let Some(replay) = replay else {
            let response = RpcResponse::<Value>::error(Some(request.id), not_found(id));
            let _ = respond(&mut writer, response).await;
            return;
        };
        let ack = RpcResponse::success(request.id, serde_json::json!({}));
        if respond(&mut writer, ack).await.is_err()
            || writer
                .write_all(&FromAgentd::Output(replay).encode())
                .await
                .is_err()
        {
            return;
        }
        let mut decoder = Decoder::default();
        let mut buf = vec![0; 16 * 1024];
        let deaf = self.deaf.load(Ordering::SeqCst);
        loop {
            tokio::select! {
                frame = rx.recv() => {
                    let Some(frame) = frame else { return };
                    let bytes = frame.encode();
                    if matches!(frame, FromAgentd::Output(_)) {
                        self.queued.fetch_sub(1, Ordering::SeqCst);
                    }
                    if writer.write_all(&bytes).await.is_err() {
                        return;
                    }
                    self.written.fetch_add(bytes.len(), Ordering::SeqCst);
                    if matches!(frame, FromAgentd::Exit(_)) {
                        let _ = writer.shutdown().await;
                        return;
                    }
                }
                read = reader.read(&mut buf), if !deaf => {
                    let n = match read {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    decoder.push(&buf[..n]);
                    while let Ok(Some(frame)) = decoder.next_frame::<ToAgentd>() {
                        let mut terminals = self.lock();
                        let Some(terminal) = terminals.get_mut(&id) else { return };
                        match frame {
                            ToAgentd::Input(bytes) => {
                                terminal.typed.extend_from_slice(&bytes);
                                let queued = terminal.print(&bytes);
                                self.queued.fetch_add(queued, Ordering::SeqCst);
                            }
                            ToAgentd::Resize { cols, rows } => terminal.resizes.push((cols, rows)),
                            ToAgentd::Unknown(_) => {}
                        }
                    }
                }
            }
        }
    }
}

/// Whether `line` is a `hello` with the `terminal` role: its request id if so.
pub(super) fn terminal_hello(line: &str) -> Option<controlroom_protocol::RpcId> {
    match Message::parse(line) {
        Ok(Message::Request(request))
            if request.method == "hello" && request.params["role"]["kind"] == "terminal" =>
        {
            Some(request.id)
        }
        _ => None,
    }
}

fn not_found(id: TerminalId) -> RpcError {
    RpcError::new(
        ErrorData::NotFound {
            resource: Resource::Terminal,
            id: id.to_string(),
        },
        format!("no terminal {id}"),
    )
}

async fn respond<T: serde::Serialize>(
    writer: &mut OwnedWriteHalf,
    response: RpcResponse<T>,
) -> std::io::Result<()> {
    writer
        .write_all(encode_line(&response).unwrap().as_bytes())
        .await
}

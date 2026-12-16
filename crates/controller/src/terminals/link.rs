//! One attach: a vsock connection of its own to the terminal's agent daemon (`hello` with the
//! `terminal` role, then `terminal.attach`), pumped until the terminal ends, the link breaks,
//! or the stream is closed.
//!
//! The agent's connection is read only while the browser's queue has room (at most one read's
//! frames wait here), so a slow browser backpressures its own stream and nothing else; the
//! agent daemon's frames are cut to [`OUTPUT_CHUNK`] for the browser, so the queue holds at
//! most [`super::OUTPUT_QUEUE`] such frames.

use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;

use controlroom_protocol::agentd::methods::{Hello, TerminalAttach};
use controlroom_protocol::agentd::{ClientRole, HelloParams, TerminalRef};
use controlroom_protocol::ids::TerminalId;
use controlroom_protocol::jsonrpc::encode_line;
use controlroom_protocol::terminal::TerminalEvent;
use controlroom_protocol::terminal::frames::{
    Decoder, Frame as _, FromAgentd, MAX_PAYLOAD, ToAgentd,
};
use controlroom_protocol::{
    AGENTD_PROTOCOL_VERSION, ErrorData, Message, Method, RpcError, RpcOutcome, RpcRequest,
    RpcResponse,
};
use controlroom_vsock::{AGENTD_PORT, hybrid};
use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};

use super::{Input, OUTPUT_CHUNK, TerminalFrame, closed};
use crate::hub::CloseReason;

/// How long connecting and attaching may take.
const ATTACH_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest answer to `hello` or `terminal.attach`.
const MAX_ANSWER: u64 = 64 * 1024;
/// Bytes read from the agent's connection at once.
const READ_BUF: usize = 16 * 1024;

/// How an attach ended.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    /// The terminal ended (its shell exited, it is gone, or the agent refused it): end the
    /// stream.
    Ended(String),
    /// The connection broke (or never came up): attach again once the agent is reachable.
    Lost {
        /// Whether it attached before it broke.
        attached: bool,
        /// Why, for the log.
        why: String,
    },
    /// The browser left, or the stream was closed.
    Closed,
}

/// The stream's queues and what carries over between attaches.
pub(super) struct Io<'a> {
    pub input: &'a mut mpsc::Receiver<Input>,
    pub output: &'a mpsc::Sender<TerminalFrame>,
    pub close: &'a mut watch::Receiver<Option<CloseReason>>,
    /// The browser's terminal size, sent again on every attach.
    pub size: &'a mut Option<(u16, u16)>,
}

fn lost(why: impl Into<String>) -> Outcome {
    Outcome::Lost {
        attached: false,
        why: why.into(),
    }
}

/// Attaches to `terminal` through the agent's hybrid vsock socket.
pub(super) async fn attach(
    socket: &Path,
    terminal: TerminalId,
    client_name: &str,
    io: Io<'_>,
) -> Outcome {
    match tokio::time::timeout(ATTACH_TIMEOUT, hybrid::connect(socket, AGENTD_PORT)).await {
        Ok(Ok(stream)) => pump(stream, terminal, client_name, io).await,
        Ok(Err(e)) => lost(format!("connecting: {e}")),
        Err(_) => lost("connecting timed out"),
    }
}

/// Says `hello`, attaches, then pumps frames both ways on `stream`.
pub(super) async fn pump<S>(
    stream: S,
    terminal: TerminalId,
    client_name: &str,
    io: Io<'_>,
) -> Outcome
where
    S: AsyncRead + AsyncWrite,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let handshake = handshake(&mut reader, &mut writer, terminal, client_name);
    match tokio::time::timeout(ATTACH_TIMEOUT, handshake).await {
        Ok(Ok(())) => {}
        Ok(Err(outcome)) => return outcome,
        Err(_) => return lost("attaching timed out"),
    }
    let attached = TerminalFrame::Event(TerminalEvent::Attached { reset: true });
    let mut pending = VecDeque::from([attached]);
    if let Some((cols, rows)) = *io.size
        && send(&mut writer, &ToAgentd::Resize { cols, rows })
            .await
            .is_err()
    {
        return Outcome::Lost {
            attached: true,
            why: "writing to the agent".to_owned(),
        };
    }
    let broken = |why: String| Outcome::Lost {
        attached: true,
        why,
    };
    let mut decoder = Decoder::default();
    let mut buf = vec![0; READ_BUF];
    loop {
        tokio::select! {
            biased;
            () = closed(io.close) => return Outcome::Closed,
            permit = io.output.reserve(), if !pending.is_empty() => match permit {
                Ok(permit) => permit.send(pending.pop_front().expect("pending isn't empty")),
                Err(_) => return Outcome::Closed,
            },
            read = reader.read(&mut buf), if pending.is_empty() => {
                let n = match read {
                    Ok(0) => return broken("the agent closed the terminal's connection".to_owned()),
                    Ok(n) => n,
                    Err(e) => return broken(format!("reading from the agent: {e}")),
                };
                decoder.push(&buf[..n]);
                loop {
                    match decoder.next_frame::<FromAgentd>() {
                        Ok(Some(FromAgentd::Output(data))) => pending.extend(
                            data.chunks(OUTPUT_CHUNK).map(|c| TerminalFrame::Output(c.to_vec())),
                        ),
                        Ok(Some(FromAgentd::Reset)) => pending.push_back(TerminalFrame::Event(
                            TerminalEvent::Attached { reset: true },
                        )),
                        Ok(Some(FromAgentd::Exit(exit))) => {
                            return finish(pending, io, exit.describe()).await;
                        }
                        Ok(Some(FromAgentd::Unknown(_))) => {}
                        Ok(None) => break,
                        Err(e) => return broken(e.to_string()),
                    }
                }
            }
            input = io.input.recv() => {
                let frames = match input {
                    None => return Outcome::Closed,
                    Some(Input::Resize { cols, rows }) => {
                        *io.size = Some((cols, rows));
                        vec![ToAgentd::Resize { cols, rows }]
                    }
                    Some(Input::Bytes(bytes)) => bytes
                        .chunks(MAX_PAYLOAD)
                        .map(|chunk| ToAgentd::Input(chunk.to_vec()))
                        .collect(),
                };
                for frame in &frames {
                    if let Err(e) = send(&mut writer, frame).await {
                        return broken(format!("writing to the agent: {e}"));
                    }
                }
            }
        }
    }
}

/// Delivers what is left for the browser, then ends with `why`.
async fn finish(pending: VecDeque<TerminalFrame>, io: Io<'_>, why: String) -> Outcome {
    for frame in pending {
        tokio::select! {
            biased;
            () = closed(io.close) => return Outcome::Closed,
            sent = io.output.send(frame) => if sent.is_err() {
                return Outcome::Closed;
            },
        }
    }
    Outcome::Ended(format!("the shell {why}"))
}

/// `hello` with the `terminal` role, then `terminal.attach`.
async fn handshake<R, W>(
    reader: &mut BufReader<R>,
    writer: &mut W,
    terminal: TerminalId,
    client_name: &str,
) -> Result<(), Outcome>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let hello = HelloParams {
        protocol_version: AGENTD_PROTOCOL_VERSION,
        client_name: client_name.to_owned(),
        role: ClientRole::Terminal,
    };
    call::<Hello, _, _>(reader, writer, 1, hello)
        .await?
        .map_err(|e| Outcome::Ended(format!("the agent daemon refused: {}", e.message)))?;
    call::<TerminalAttach, _, _>(reader, writer, 2, TerminalRef { id: terminal })
        .await?
        .map_err(|e| match e.data {
            Some(ErrorData::NotFound { .. }) => Outcome::Ended("the terminal is gone".to_owned()),
            _ => Outcome::Ended(e.message),
        })?;
    Ok(())
}

/// One call on the connection before it carries frames: `Err` when the connection broke,
/// `Ok(Err)` for the daemon's refusal.
async fn call<M, R, W>(
    reader: &mut BufReader<R>,
    writer: &mut W,
    id: i64,
    params: M::Params,
) -> Result<Result<Value, RpcError>, Outcome>
where
    M: Method,
    M::Params: Serialize,
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let line = encode_line(&RpcRequest::new::<M>(id, params)).map_err(|e| lost(e.to_string()))?;
    writer
        .write_all(line.as_bytes())
        .await
        .map_err(|e| lost(format!("writing to the agent: {e}")))?;
    let mut answer = Vec::new();
    let read = reader
        .take(MAX_ANSWER)
        .read_until(b'\n', &mut answer)
        .await
        .map_err(|e| lost(format!("reading from the agent: {e}")))?;
    if read == 0 || answer.last() != Some(&b'\n') {
        return Err(lost("the agent closed the connection"));
    }
    match Message::parse(&String::from_utf8_lossy(&answer)) {
        Ok(Message::Response(RpcResponse {
            outcome: RpcOutcome::Result(value),
            ..
        })) => Ok(Ok(value)),
        Ok(Message::Response(RpcResponse {
            outcome: RpcOutcome::Error(error),
            ..
        })) => Ok(Err(error)),
        _ => Err(lost("the agent answered something else")),
    }
}

async fn send<W: AsyncWrite + Unpin>(writer: &mut W, frame: &ToAgentd) -> std::io::Result<()> {
    writer.write_all(&frame.encode()).await?;
    writer.flush().await
}

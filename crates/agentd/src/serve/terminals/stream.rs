//! A terminal's stream (`docs/protocol.md` §5, [`controlroom_protocol::terminal::frames`]): a
//! connection whose `hello` has the `terminal` role. It never counts as the controller. After
//! `hello` its only request is `terminal.attach {id}`; then it carries frames until either side
//! closes it.
//!
//! The terminal's supervisor streams its scrollback (the recent output, then live output) as
//! `output` frames; a gap in the chunks it sends (this stream fell behind what the supervisor
//! keeps) becomes `reset`, and the shell's exit becomes `exit`, after which the connection
//! closes. `input` frames are typed into the terminal and `resize` frames resize it, through a
//! second supervisor connection, so typing never waits behind the output. Writing to the
//! controller waits for it: a slow controller slows only its own stream.

use std::sync::Arc;

use controlroom_protocol::agentd::TerminalRef;
use controlroom_protocol::agentd::methods::TerminalAttach;
use controlroom_protocol::jsonrpc::{encode_line, parse_params};
use controlroom_protocol::terminal::frames::{
    Decoder, Frame as _, FromAgentd, MAX_PAYLOAD, TerminalExit, ToAgentd,
};
use controlroom_protocol::{
    Ack, ErrorData, Message, Method, RpcError, RpcId, RpcRequest, RpcResponse,
};
use controlroom_supervisor::{Client, RecordStream};
use controlroom_transcript::{Body, PtyChunk};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::serve::Shared;
use crate::serve::conn::{checked_hello, hello_result};

/// The longest `terminal.attach` line.
const MAX_ATTACH_LINE: u64 = 64 * 1024;

/// Serves a connection whose first request was `hello` with the `terminal` role.
pub async fn serve<R, W>(
    shared: Arc<Shared>,
    connection: u64,
    mut reader: BufReader<R>,
    mut writer: W,
    hello: RpcRequest<Value>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let result = checked_hello(hello.params).map(|_| hello_result(&shared));
    let helloed = result.is_ok();
    if respond(&mut writer, hello.id, result).await.is_err() || !helloed {
        return;
    }
    let mut line = Vec::new();
    let read = (&mut reader)
        .take(MAX_ATTACH_LINE)
        .read_until(b'\n', &mut line)
        .await;
    if !matches!(read, Ok(n) if n > 0) {
        return;
    }
    let request = match Message::parse(&String::from_utf8_lossy(&line)) {
        Ok(Message::Request(request)) => request,
        _ => return,
    };
    let id = request.id.clone();
    let attached = match attach(&shared, request).await {
        Ok(attached) => attached,
        Err(e) => {
            let _ = respond::<_, Ack>(&mut writer, id, Err(e)).await;
            return;
        }
    };
    if respond(&mut writer, id, Ok(Ack {})).await.is_err() {
        return;
    }
    tracing::debug!(connection, "terminal attached");
    tokio::select! {
        result = output(attached.records, &mut writer) => {
            if let Err(e) = result {
                tracing::debug!(connection, "terminal stream: {e}");
            }
        }
        () = input(&mut reader, &attached.typist) => {}
    }
    let _ = writer.shutdown().await;
}

/// An attached terminal: its output from its oldest kept chunk (on the reader's connection),
/// and a connection to type into it.
struct Attached {
    _reader: Client,
    records: RecordStream,
    typist: Client,
}

/// `terminal.attach`.
async fn attach(shared: &Shared, request: RpcRequest<Value>) -> Result<Attached, RpcError> {
    if request.method != TerminalAttach::NAME {
        return Err(RpcError::new(
            ErrorData::InvalidRequest,
            format!(
                "a terminal connection only attaches, not {}",
                request.method
            ),
        ));
    }
    let params: TerminalRef = parse_params(TerminalAttach::NAME, request.params)?;
    let socket = shared.terminals.socket(params.id).await?;
    let gone = |e: controlroom_supervisor::ClientError| {
        RpcError::new(
            ErrorData::NotFound {
                resource: controlroom_protocol::Resource::Terminal,
                id: params.id.to_string(),
            },
            format!("terminal {} ended: {e}", params.id),
        )
    };
    let reader = Client::connect(&socket, false).await.map_err(gone)?;
    let typist = Client::connect(&socket, false).await.map_err(gone)?;
    let records = reader
        .read_with_queue(0, super::RECORD_QUEUE)
        .await
        .map_err(gone)?;
    Ok(Attached {
        _reader: reader,
        records,
        typist,
    })
}

/// Sends the terminal's output until its exit (or until it can't be read any more).
async fn output<W: AsyncWrite + Unpin>(
    mut records: RecordStream,
    writer: &mut W,
) -> std::io::Result<()> {
    let mut next: Option<u64> = None;
    while let Some(record) = records.next().await {
        if let Some(chunk) = PtyChunk::from_record(&record) {
            if next.is_some_and(|n| record.seq > n) {
                writer.write_all(&FromAgentd::Reset.encode()).await?;
            }
            next = Some(record.seq + 1);
            for piece in chunk.0.chunks(MAX_PAYLOAD) {
                writer
                    .write_all(&FromAgentd::Output(piece.to_vec()).encode())
                    .await?;
            }
            writer.flush().await?;
        } else if let Body::Exit(exit) = record.body {
            let exit = TerminalExit {
                code: exit.code,
                signal: exit.signal,
            };
            writer.write_all(&FromAgentd::Exit(exit).encode()).await?;
            return writer.flush().await;
        }
    }
    Ok(())
}

/// Types the controller's input frames into the terminal and applies its resizes, until it
/// closes its side (or sends a malformed frame). Input the terminal can't take any more (its
/// shell exited) is dropped: the exit is on its way out.
async fn input<R: AsyncRead + Unpin>(reader: &mut BufReader<R>, typist: &Client) {
    let mut decoder = Decoder::default();
    let mut buf = vec![0; 16 * 1024];
    loop {
        let n = match reader.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        decoder.push(&buf[..n]);
        loop {
            let frame = match decoder.next_frame::<ToAgentd>() {
                Ok(Some(frame)) => frame,
                Ok(None) => break,
                Err(e) => {
                    tracing::warn!("terminal stream: {e}");
                    return;
                }
            };
            let applied = match frame {
                ToAgentd::Input(bytes) => typist.write_bytes(&bytes).await,
                ToAgentd::Resize { cols, rows } => typist.resize(cols, rows).await,
                ToAgentd::Unknown(_) => Ok(()),
            };
            if let Err(e) = applied {
                tracing::debug!("terminal input: {e}");
            }
        }
    }
}

async fn respond<W: AsyncWrite + Unpin, T: serde::Serialize>(
    writer: &mut W,
    id: RpcId,
    result: Result<T, RpcError>,
) -> std::io::Result<()> {
    let response = match result {
        Ok(value) => RpcResponse::success(id, value),
        Err(error) => RpcResponse::error(Some(id), error),
    };
    let line = encode_line(&response).map_err(std::io::Error::other)?;
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await
}

//! Terminal streams (spec §15): a browser attached to a terminal in an agent's VM.
//!
//! Each [`TerminalStream`] opens a vsock connection of its own to the terminal's agent daemon
//! and attaches there ([`link`], [`controlroom_protocol::terminal::frames`]). Several streams may
//! attach to one terminal, and each of them types into it.
//!
//! - **Routing.** The agent comes from the stream's path; the user must be one who may use it
//!   (else the terminal is as unknown as one that doesn't exist), and it must own the terminal:
//!   the agent whose own daemon reported it (the fleet's owner index). A terminal the fleet doesn't
//!   know yet is looked up in that agent's list; one another agent owns is refused like an
//!   unknown one. Nothing a guest sends names an agent.
//! - **Replay and reattach.** Every attach starts with `attached {reset: true}` and the
//!   terminal's recent output. When the link drops while the agent runs, the stream tells the
//!   browser (`detached`), waits for the agent and attaches again.
//! - **Flow control.** Bounded both ways: at most [`OUTPUT_QUEUE`] frames of at most
//!   [`OUTPUT_CHUNK`] bytes wait for the browser, and [`INPUT_QUEUE`] frames from it. The link
//!   reads the agent's connection only while the browser's queue has room, so a browser that
//!   falls behind slows its own stream back to the agent daemon, which skips the output the
//!   terminal's scrollback dropped meanwhile and starts over (`attached {reset: true}`). A user
//!   holds at most [`MAX_STREAMS`] streams.
//! - **Auth.** Revocation (logout, device removal, owner revoke), losing the agent (its access
//!   changed) and shutdown close a stream like a UI connection ([`CloseReason`]); the login
//!   session, the allow-list and the access are re-checked before every attach and every
//!   [`AUTH_RECHECK`].
//! - **End.** When the shell exits, the terminal is closed, or its agent stops or fails (a
//!   terminal dies with its VM), the stream sends `ended` and closes.

mod link;
mod stream;

use std::sync::Arc;
use std::time::Duration;

use controlroom_protocol::agentd::methods::TerminalListMethod;
use controlroom_protocol::ids::{AgentId, DeviceId, TerminalId};
use controlroom_protocol::terminal::TerminalEvent;
use controlroom_protocol::{ErrorData, NoParams, Resource, RpcError};
use tokio::sync::{mpsc, watch};

use crate::auth::Principal;
use crate::fleet::{Fleet, TerminalEntry};
use crate::hub::{CloseReason, Credentials, Hub};

/// Output frames waiting for the browser.
const OUTPUT_QUEUE: usize = 16;
/// The largest output frame for the browser.
const OUTPUT_CHUNK: usize = 64 * 1024;
/// Input frames buffered from the browser before it waits.
const INPUT_QUEUE: usize = 16;
/// How often an open stream re-checks its login session.
const AUTH_RECHECK: Duration = Duration::from_secs(60);
/// Terminal streams one user holds at once.
pub(crate) const MAX_STREAMS: usize = 32;

/// A browser's terminal. [`Self::split`] gives its halves: feed the browser's input to the
/// [`TerminalInput`] and write the [`TerminalOutput`] to it.
pub struct TerminalStream {
    input: TerminalInput,
    output: TerminalOutput,
}

/// The browser's side of a [`TerminalStream`]: keystrokes and resizes.
pub struct TerminalInput {
    tx: mpsc::Sender<Input>,
    close: watch::Receiver<Option<CloseReason>>,
}

/// What the browser receives from a [`TerminalStream`].
pub struct TerminalOutput {
    rx: mpsc::Receiver<TerminalFrame>,
    close: watch::Receiver<Option<CloseReason>>,
}

/// One frame for the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalFrame {
    /// Terminal output (a binary WebSocket frame).
    Output(Vec<u8>),
    /// An event (a text WebSocket frame).
    Event(TerminalEvent),
}

/// From the browser.
#[derive(Debug)]
enum Input {
    Bytes(Vec<u8>),
    Resize { cols: u16, rows: u16 },
}

/// The stream is closed; see [`TerminalOutput::close_reason`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the terminal stream is closed")]
pub struct TerminalClosed;

impl TerminalStream {
    /// Splits into the input and output halves.
    pub fn split(self) -> (TerminalInput, TerminalOutput) {
        (self.input, self.output)
    }
}

impl TerminalInput {
    /// Types `bytes` into the terminal (dropped while the agent can't be reached). Waits while
    /// earlier input is still being sent, until the stream is closed.
    pub async fn send(&self, bytes: Vec<u8>) -> Result<(), TerminalClosed> {
        self.push(Input::Bytes(bytes)).await
    }

    /// Resizes the terminal; the last size from any attached browser wins.
    pub async fn resize(&self, cols: u16, rows: u16) -> Result<(), TerminalClosed> {
        self.push(Input::Resize { cols, rows }).await
    }

    async fn push(&self, input: Input) -> Result<(), TerminalClosed> {
        let mut close = self.close.clone();
        if close.borrow().is_some() {
            return Err(TerminalClosed);
        }
        tokio::select! {
            biased;
            () = closed(&mut close) => Err(TerminalClosed),
            sent = self.tx.send(input) => sent.map_err(|_| TerminalClosed),
        }
    }
}

impl TerminalOutput {
    /// The next frame; `None` once the stream ended (after `ended`) or was closed (see
    /// [`Self::close_reason`]; queued frames are dropped then).
    pub async fn recv(&mut self) -> Option<TerminalFrame> {
        if self.close.borrow().is_some() {
            return None;
        }
        tokio::select! {
            biased;
            () = closed(&mut self.close) => None,
            frame = self.rx.recv() => frame,
        }
    }

    /// Why the controller closed the stream; `None` when it ended normally.
    pub fn close_reason(&self) -> Option<CloseReason> {
        *self.close.borrow()
    }
}

/// Who opened a stream, for re-checks and revocation.
#[derive(Clone)]
pub(crate) struct Opener {
    pub principal: Principal,
    /// The login session; `None` for a trusted embedding.
    pub token_hash: Option<String>,
    pub device: Option<DeviceId>,
}

/// Opens a stream to terminal `id` of `agent`: `not_found` unless the user may use `agent` and it
/// owns the terminal (`busy` while the user holds [`MAX_STREAMS`]). An agent that can't be reached now is no error: the stream
/// waits for it (or ends, if it stopped).
pub(crate) async fn open(
    hub: Arc<Hub>,
    opener: Opener,
    agent: AgentId,
    id: TerminalId,
) -> Result<TerminalStream, RpcError> {
    if !hub.may_use(&agent) {
        return Err(not_found(id));
    }
    let fleet = &hub.fleet;
    if fleet.terminal_owner(id).is_none() {
        refresh_owners(fleet, &agent).await;
    }
    match fleet.terminal_owner(id) {
        Some(owner) if owner == agent => {}
        Some(owner) => {
            tracing::warn!(%id, %owner, %agent, "refused a terminal stream through another agent");
            return Err(not_found(id));
        }
        None => return Err(not_found(id)),
    }
    let (in_tx, in_rx) = mpsc::channel(INPUT_QUEUE);
    let (out_tx, out_rx) = mpsc::channel(OUTPUT_QUEUE);
    let (close_tx, close_rx) = watch::channel(None);
    let entry = TerminalEntry {
        agent: agent.clone(),
        owner: hub.owner.clone(),
        close: close_tx.clone(),
        credentials: Credentials {
            device: opener.device.clone(),
            auth_token_hash: opener.token_hash.clone(),
        },
    };
    let Some(stream_id) = fleet.add_terminal_stream(entry, MAX_STREAMS) else {
        return Err(RpcError::new(
            ErrorData::Busy,
            format!("at most {MAX_STREAMS} terminal streams at once"),
        ));
    };
    tokio::spawn(stream::run(stream::Stream {
        hub,
        id: stream_id,
        agent,
        terminal: id,
        opener,
        input: in_rx,
        output: out_tx,
        close: close_tx,
    }));
    Ok(TerminalStream {
        input: TerminalInput {
            tx: in_tx,
            close: close_rx.clone(),
        },
        output: TerminalOutput {
            rx: out_rx,
            close: close_rx,
        },
    })
}

/// Asks `agent`'s daemon for its terminals (a controller that restarted doesn't know them yet).
async fn refresh_owners(fleet: &Fleet, agent: &AgentId) {
    let Ok(client) = fleet.agent_client(agent) else {
        return;
    };
    match client.call::<TerminalListMethod>(&NoParams {}).await {
        Ok(mut list) => {
            crate::limits::bound_terminals(&mut list.terminals);
            fleet.terminals_listed(agent, list.terminals);
        }
        Err(e) => tracing::debug!(%agent, "listing the terminals: {e}"),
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

/// Waits until the stream is closed with a reason. A stream that ended normally drops its
/// senders without one: that is no close (the queued `ended` must still be read).
async fn closed(close: &mut watch::Receiver<Option<CloseReason>>) {
    if close.wait_for(Option::is_some).await.is_err() {
        std::future::pending::<()>().await;
    }
}

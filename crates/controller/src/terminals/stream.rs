//! The task behind one [`super::TerminalStream`]: attach, and attach again after the link
//! dropped while the agent runs, until the stream ends or is closed.

use std::sync::Arc;
use std::time::Duration;

use controlroom_protocol::ids::{AgentId, TerminalId};
use controlroom_protocol::terminal::TerminalEvent;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, watch};

use super::link::{self, Io, Outcome};
use super::{AUTH_RECHECK, Input, Opener, TerminalFrame, closed};
use crate::auth::reauthorize;
use crate::fleet::{StreamId, TerminalRoute};
use crate::hub::{BusEvent, CloseReason, Hub, close_once};

/// The first and the longest wait between attach attempts while nothing else wakes the
/// stream.
const RETRY_FIRST: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(5);

/// One stream's state.
pub(super) struct Stream {
    pub hub: Arc<Hub>,
    pub id: StreamId,
    pub agent: AgentId,
    pub terminal: TerminalId,
    pub opener: Opener,
    pub input: mpsc::Receiver<Input>,
    pub output: mpsc::Sender<TerminalFrame>,
    pub close: watch::Sender<Option<CloseReason>>,
}

/// Runs the stream, then forgets it.
pub(super) async fn run(mut stream: Stream) {
    let (hub, opener, agent, close) = (
        stream.hub.clone(),
        stream.opener.clone(),
        stream.agent.clone(),
        stream.close.clone(),
    );
    tokio::select! {
        () = stream.serve() => {}
        () = watchdog(&hub, &opener, &agent, &close) => {}
    }
    hub.fleet.remove_terminal_stream(stream.id);
}

/// Re-checks the login and the access every [`AUTH_RECHECK`]; closes the stream once either
/// fails.
async fn watchdog(
    hub: &Hub,
    opener: &Opener,
    agent: &AgentId,
    close: &watch::Sender<Option<CloseReason>>,
) {
    loop {
        tokio::time::sleep(AUTH_RECHECK).await;
        if !authorized(hub, opener, agent) {
            close_once(close, CloseReason::Unauthenticated);
            break;
        }
    }
    std::future::pending().await
}

/// Whether the login is still live and admitted, and the user may still use `agent`.
fn authorized(hub: &Hub, opener: &Opener, agent: &AgentId) -> bool {
    reauthorize(
        &hub.services,
        opener.token_hash.as_deref(),
        &opener.principal,
    )
    .is_ok()
        && hub.may_use(agent)
}

impl Stream {
    async fn serve(&mut self) {
        let mut close = self.close.subscribe();
        let mut size = None;
        let mut retry = RETRY_FIRST;
        let mut detached = false;
        loop {
            if !authorized(&self.hub, &self.opener, &self.agent) {
                close_once(&self.close, CloseReason::Unauthenticated);
                return;
            }
            let socket = match self.hub.fleet.terminal_route(&self.agent, self.terminal) {
                TerminalRoute::Gone(why) => return self.end(why, &mut close).await,
                TerminalRoute::Running(socket) => Some(socket),
                TerminalRoute::Waiting => None,
            };
            if let Some(socket) = socket {
                let client_name = self.hub.services.client_name();
                let io = Io {
                    input: &mut self.input,
                    output: &self.output,
                    close: &mut close,
                    size: &mut size,
                };
                match link::attach(&socket, self.terminal, &client_name, io).await {
                    Outcome::Ended(why) => {
                        self.hub.fleet.terminal_ended(self.terminal);
                        return self.end(why, &mut close).await;
                    }
                    Outcome::Closed => return,
                    Outcome::Lost { attached, why } => {
                        tracing::debug!(agent = %self.agent, terminal = %self.terminal, %why, "terminal link lost");
                        if attached {
                            detached = false;
                            retry = RETRY_FIRST;
                        }
                    }
                }
            }
            if !detached {
                let why = format!("{} can't be reached", self.agent);
                detached = self
                    .event(TerminalEvent::Detached { reason: why }, &mut close)
                    .await;
            }
            if self.wait(&mut close, &mut size, retry).await {
                return;
            }
            retry = (retry * 2).min(RETRY_MAX);
        }
    }

    /// Waits for a change of the agents or the retry delay, keeping the browser's latest size;
    /// input typed meanwhile is dropped. `true` once the stream is closed.
    async fn wait(
        &mut self,
        close: &mut watch::Receiver<Option<CloseReason>>,
        size: &mut Option<(u16, u16)>,
        delay: Duration,
    ) -> bool {
        let mut bus = self.hub.fleet.subscribe_bus();
        let timer = tokio::time::sleep(delay);
        tokio::pin!(timer);
        loop {
            tokio::select! {
                biased;
                () = closed(close) => return true,
                () = &mut timer => return false,
                event = bus.recv() => match event {
                    Ok(BusEvent::Agent { .. }) | Err(RecvError::Lagged(_)) => return false,
                    Ok(_) => {}
                    Err(RecvError::Closed) => return true,
                },
                input = self.input.recv() => match input {
                    None => return true,
                    Some(Input::Resize { cols, rows }) => *size = Some((cols, rows)),
                    Some(Input::Bytes(_)) => {}
                },
            }
        }
    }

    /// Tells the browser the stream ended; dropping the queue then ends the browser's side.
    async fn end(&self, reason: String, close: &mut watch::Receiver<Option<CloseReason>>) {
        self.event(TerminalEvent::Ended { reason }, close).await;
    }

    /// Queues an event, waiting for room (unless the stream is closed meanwhile); whether it
    /// was queued.
    async fn event(
        &self,
        event: TerminalEvent,
        close: &mut watch::Receiver<Option<CloseReason>>,
    ) -> bool {
        tokio::select! {
            () = closed(close) => false,
            sent = self.output.send(TerminalFrame::Event(event)) => sent.is_ok(),
        }
    }
}

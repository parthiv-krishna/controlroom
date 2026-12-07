//! What a browser may type into a stream's shell (spec §22). The agent's shells are read-only
//! for the user: typing goes through only while the agent's command waits for terminal input,
//! and a lone Ctrl-C while it runs (it interrupts the command, like the session's Stop). The
//! user's own terminals take everything.
//!
//! The decision follows the shell's state in the session summary (from its host daemon, via the
//! agent daemon), cached per stream and updated on every change of the session
//! ([`track`]), so checking a keystroke is a flag read.

use std::sync::Arc;

use controlroom_protocol::session::{SessionSummary, Shell, ShellOwner, ShellState};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;

use super::target::Target;
use crate::hub::{BusEvent, Hub};

/// Ctrl-C.
const ETX: u8 = 0x03;

/// What typing a shell's terminal takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Gate {
    /// Everything: one of the user's terminals, or the agent's command waits for input.
    Open,
    /// Only Ctrl-C: the agent's command runs.
    Interrupt,
    /// Nothing: the agent's shell is at its prompt (or gone).
    Closed,
}

impl Gate {
    /// The gate of `shell` as the summary shows it.
    pub(super) fn of(shell: &Shell) -> Self {
        if shell.owner != ShellOwner::Agent {
            return Gate::Open;
        }
        match shell.state {
            ShellState::WaitingInput { .. } => Gate::Open,
            ShellState::Running { .. } => Gate::Interrupt,
            ShellState::Idle | ShellState::Gone | ShellState::Unknown => Gate::Closed,
        }
    }

    /// The gate of shell `name` in `session`; [`Gate::Closed`] when it isn't there.
    pub(super) fn in_session(session: &SessionSummary, name: &str) -> Self {
        session
            .shells
            .iter()
            .find(|s| s.name == name)
            .map_or(Gate::Closed, Self::of)
    }

    /// Whether `bytes` typed by the user go through.
    pub(super) fn admits(self, bytes: &[u8]) -> bool {
        match self {
            Gate::Open => true,
            Gate::Interrupt => !bytes.is_empty() && bytes.iter().all(|&b| b == ETX),
            Gate::Closed => false,
        }
    }
}

/// A stream's check of what the browser types: the cached [`Gate`], and whether the browser
/// was told about a refusal since the gate last changed.
pub(super) struct Typing {
    gate: watch::Receiver<Gate>,
    told: bool,
}

/// What happens to typed bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    /// They go to the terminal.
    Pass,
    /// Dropped; tell the browser (`input_refused`).
    Refuse,
    /// Dropped; the browser was told already.
    Drop,
}

impl Typing {
    /// Checks typing against `gate` (kept up to date by [`track`]).
    pub(super) fn new(gate: watch::Receiver<Gate>) -> Self {
        Self { gate, told: false }
    }

    /// The verdict on `bytes` typed now.
    pub(super) fn check(&mut self, bytes: &[u8]) -> Verdict {
        if self.gate.has_changed().unwrap_or(false) {
            self.told = false;
        }
        if self.gate.borrow_and_update().admits(bytes) {
            Verdict::Pass
        } else if std::mem::replace(&mut self.told, true) {
            Verdict::Drop
        } else {
            Verdict::Refuse
        }
    }
}

/// Keeps `gate` up to date with the shell's state until the hub's bus closes.
pub(super) async fn track(hub: Arc<Hub>, target: Target, gate: watch::Sender<Gate>) {
    let mut bus = hub.subscribe_bus();
    // Changes before the subscription.
    if let Some(session) = hub.session(target.session) {
        gate.send_if_modified(|g| set(g, Gate::in_session(&session, &target.shell)));
    }
    loop {
        let now = match bus.recv().await {
            Ok(BusEvent::Session { current, .. }) if current.id == target.session => {
                Gate::in_session(&current, &target.shell)
            }
            Ok(_) => continue,
            Err(RecvError::Lagged(_)) => match hub.session(target.session) {
                Some(session) => Gate::in_session(&session, &target.shell),
                None => continue,
            },
            Err(RecvError::Closed) => break,
        };
        gate.send_if_modified(|g| set(g, now));
    }
    std::future::pending().await
}

fn set(gate: &mut Gate, now: Gate) -> bool {
    let changed = *gate != now;
    *gate = now;
    changed
}

#[cfg(test)]
mod tests {
    use controlroom_protocol::ids::{CallId, WorkspaceId};
    use controlroom_protocol::session::ShellSandbox;

    use super::*;

    fn shell(owner: ShellOwner, state: ShellState) -> Shell {
        Shell {
            name: "devbox".into(),
            workspace_id: WorkspaceId::generate(),
            owner,
            sandbox: ShellSandbox::Workspace,
            cwd: "/home/alice".into(),
            state,
            reset_pending: false,
            foreground: None,
        }
    }

    #[test]
    fn the_agents_shells_take_input_only_while_a_command_waits_for_it() {
        let call_id = CallId::new("c1");
        let agent = |state| Gate::of(&shell(ShellOwner::Agent, state));
        assert_eq!(agent(ShellState::Idle), Gate::Closed);
        assert_eq!(agent(ShellState::Gone), Gate::Closed);
        assert_eq!(agent(ShellState::Unknown), Gate::Closed);
        assert_eq!(
            agent(ShellState::Running {
                call_id: call_id.clone()
            }),
            Gate::Interrupt
        );
        assert_eq!(agent(ShellState::WaitingInput { call_id }), Gate::Open);
        for owner in [ShellOwner::User, ShellOwner::Unknown] {
            assert_eq!(Gate::of(&shell(owner, ShellState::Idle)), Gate::Open);
        }
    }

    #[test]
    fn a_running_command_takes_only_ctrl_c() {
        assert!(Gate::Open.admits(b"ls\r"));
        assert!(Gate::Interrupt.admits(b"\x03"));
        assert!(Gate::Interrupt.admits(b"\x03\x03"));
        assert!(!Gate::Interrupt.admits(b"\x03ls"));
        assert!(!Gate::Interrupt.admits(b"q"));
        assert!(!Gate::Interrupt.admits(b""));
        assert!(!Gate::Closed.admits(b"\x03"));
    }

    #[test]
    fn the_browser_is_told_once_per_state() {
        let (tx, rx) = watch::channel(Gate::Closed);
        let mut typing = Typing::new(rx);
        assert_eq!(typing.check(b"l"), Verdict::Refuse);
        assert_eq!(typing.check(b"s"), Verdict::Drop);
        tx.send_replace(Gate::Open);
        assert_eq!(typing.check(b"y"), Verdict::Pass);
        tx.send_replace(Gate::Interrupt);
        assert_eq!(typing.check(b"\x03"), Verdict::Pass);
        assert_eq!(typing.check(b"q"), Verdict::Refuse);
        assert_eq!(typing.check(b"q"), Verdict::Drop);
    }
}

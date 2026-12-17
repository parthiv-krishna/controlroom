//! Terminal streams: a browser attached to a terminal in an agent's VM (spec §15).
//!
//! `GET /api/stream/terminal/<agent>/<terminal id>` upgrades to a WebSocket under the same
//! Origin, Host and login rules as the UI API's `/api/ws`. The controller takes the agent from
//! the path and checks it against the terminal's owner (the agent whose daemon reported it): a
//! terminal is attached only through its own agent, anything else is a 404. It then opens its
//! own vsock connection to that agent's daemon ([`frames`]); several browsers may attach to one
//! terminal, and any of them types into it.
//!
//! - **Binary frames** carry raw terminal bytes: input from the browser, output to it.
//! - **Text frames** carry one JSON object: [`TerminalCommand`] from the browser,
//!   [`TerminalEvent`] to it.
//!
//! The stream starts with `attached {reset: true}` and a replay of the terminal's recent output
//! (its last 256 KiB). When the link to the agent drops while the agent runs, the controller
//! sends `detached` and keeps the socket; once the agent is back it attaches again with
//! `attached {reset: true}` and a fresh replay. Input typed while detached is dropped.
//!
//! **Close codes:** 1000 after `ended` (the shell exited, the terminal was closed, or its agent
//! stopped: a terminal dies with its VM); 4401 when the login is gone (logout, device or login
//! revoked, allow-list change); 1001 when the server shuts down; 1008 for an invalid frame.

pub mod frames;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A text frame from the browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminalCommand {
    /// The terminal's size in the browser; the last resize from any browser wins.
    Resize {
        /// Columns.
        cols: u16,
        /// Rows.
        rows: u16,
    },
    /// A command this build doesn't know (ignored).
    #[serde(other)]
    Unknown,
}

/// A text frame to the browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminalEvent {
    /// Output follows. With `reset`, it is a replay of recent output: clear the terminal first.
    Attached {
        /// Clear the terminal before writing the output that follows.
        reset: bool,
    },
    /// The link to the agent dropped; output resumes (with a fresh replay) when it is back.
    Detached {
        /// Why, for display.
        reason: String,
    },
    /// The stream ended (the shell exited, the terminal was closed, or its agent stopped); the
    /// socket closes.
    Ended {
        /// Why, for display.
        reason: String,
    },
    /// An event this build doesn't know; ignore it.
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_shapes() {
        assert_eq!(
            serde_json::to_value(TerminalEvent::Attached { reset: true }).unwrap(),
            json!({"kind": "attached", "reset": true})
        );
        assert_eq!(
            serde_json::to_value(TerminalEvent::Ended {
                reason: "exited".into()
            })
            .unwrap(),
            json!({"kind": "ended", "reason": "exited"})
        );
        assert_eq!(
            serde_json::from_value::<TerminalCommand>(
                json!({"kind": "resize", "cols": 80, "rows": 24})
            )
            .unwrap(),
            TerminalCommand::Resize { cols: 80, rows: 24 }
        );
        assert_eq!(
            serde_json::from_value::<TerminalCommand>(json!({"kind": "paste", "x": 1})).unwrap(),
            TerminalCommand::Unknown
        );
        assert_eq!(
            serde_json::from_value::<TerminalEvent>(json!({"kind": "bell"})).unwrap(),
            TerminalEvent::Unknown
        );
    }
}

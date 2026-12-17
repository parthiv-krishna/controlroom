//! The agent's terminals (`terminal.*`): login shells as the agent's user in its VM, which the
//! user opens from the browser (spec §15). They are the user's: pi has its builtin `bash` and
//! never sees them. A terminal runs until its shell exits, it is closed, or its VM stops; its
//! recent output is kept in memory for replay, so nothing of it survives a VM restart.
//!
//! The bytes flow on a connection of their own ([`crate::terminal::frames`]); these calls run on
//! the controller's connection.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ids::{RemotePath, TerminalId, UnixMillis};

/// A terminal's name, at most this many characters (a longer one is refused).
pub const TERMINAL_NAME_MAX: usize = 64;

/// One open terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct Terminal {
    /// The terminal.
    pub id: TerminalId,
    /// Its name: the one given at `terminal.open`, else the last component of its directory
    /// (`~` for the home directory), made unique with `-2`, `-3`, ….
    pub name: String,
    /// The directory its shell started in, as given (`~` and `~/…` are the agent's home).
    pub cwd: RemotePath,
    /// When it was opened.
    pub created_at: UnixMillis,
}

/// Params of `terminal.open`: a login shell as the agent's user. The result is the new
/// [`Terminal`]. Not idempotent (no `op_id`): a retry after a lost answer may open a second
/// one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TerminalOpenParams {
    /// The directory to start in: absolute or under `~/` (default `~`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<RemotePath>,
    /// Its name (at most [`TERMINAL_NAME_MAX`] characters; default from `cwd`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Params of `terminal.close` and `terminal.attach`: one terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TerminalRef {
    /// The terminal.
    pub id: TerminalId,
}

/// Result of `terminal.list`: the open terminals, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TerminalList {
    /// The terminals.
    pub terminals: Vec<Terminal>,
}

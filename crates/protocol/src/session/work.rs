//! The session's shared todo list and auto-continue.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ids::{TodoId, UnixMillis};
use crate::session::Author;

/// The status of a todo entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    /// Not started.
    Pending,
    /// Being worked on.
    InProgress,
    /// Finished.
    Done,
    /// Can't proceed; see [`Todo::reason`].
    Blocked,
    /// Won't be done; excluded from the roll-up total.
    Skipped,
    /// A status this build doesn't know.
    #[serde(other)]
    Unknown,
}

/// One entry of a session's todo list, edited by both the agent and the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct Todo {
    /// The entry.
    pub id: TodoId,
    /// What to do.
    pub text: String,
    /// Its status.
    pub status: TodoStatus,
    /// Why it is blocked (or skipped).
    pub reason: Option<String>,
    /// Who made the last change.
    pub updated_by: Author,
    /// When.
    pub updated_at: UnixMillis,
}

/// Where auto-continue stands. It restarts the agent after a turn while open todo entries
/// remain, unless something else will wake it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AutoContinueStatus {
    /// Enabled and able to continue.
    On,
    /// Disabled for the session.
    Off,
    /// Paused with attention: only blocked entries remain, or the user cancelled a run.
    Paused,
    /// Paused with attention: three runs made no progress.
    Stalled,
    /// Paused with attention: the run budget is used up.
    Budget,
    /// A status this build doesn't know.
    #[serde(other)]
    Unknown,
}

/// Auto-continue details for the todo panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AutoContinueInfo {
    /// The status.
    pub status: AutoContinueStatus,
    /// Why it is paused, or why an `on` auto-continue isn't starting a run right now (e.g.
    /// "waiting on a child session"); `null` when nothing is in the way.
    pub reason: Option<String>,
    /// Auto-continue runs used so far.
    pub runs_used: u32,
    /// Auto-continue runs allowed before it pauses with `budget`.
    pub budget: u32,
}

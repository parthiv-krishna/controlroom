//! The Web Push payload: what the controller encrypts for a device and the service worker
//! (`web/sw/sw.js`) turns into a notification with a deep link.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ids::{AgentId, SessionId};

/// What a pushed session needs from the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PushState {
    /// A blocking approval or dialog.
    Approval,
    /// A non-blocking question.
    Question,
    /// A failed or interrupted run.
    Problem,
    /// A finished run with unread output.
    Finished,
    /// The agent's warning or error notice (never its text).
    Notice,
    /// A state this build doesn't know.
    #[serde(other)]
    Unknown,
}

/// The JSON payload of one push.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PushPayload {
    /// The session, for the deep link and as the notification's tag.
    pub session_id: SessionId,
    /// The session's display name, the notification's title.
    pub name: String,
    /// The session's agent, when two or more agents are declared (the notification names it).
    pub agent: Option<AgentId>,
    /// What the session needs.
    pub state: PushState,
    /// The deep link, relative to the app root (`#/s/<id>`).
    pub url: String,
}

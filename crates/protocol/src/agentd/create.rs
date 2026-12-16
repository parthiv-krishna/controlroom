//! Creating sessions.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agentd::{InitialPrompt, PromptResult};
use crate::ids::{OpId, SessionId};
use crate::session::SessionSummary;

/// Params of `session.create`: create a session and start its agent (pi, on the server, in the
/// session's own working directory).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SessionCreateParams {
    /// Idempotency key.
    pub op_id: OpId,
    /// A user-set name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The parent session, for subagents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<SessionId>,
    /// A first prompt, queued in the same transaction as the session (under this `op_id`), and
    /// sent once the agent is ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<InitialPrompt>,
}

/// Result of `session.create`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SessionCreateResult {
    /// The new session (state `starting`).
    pub session: SessionSummary,
    /// What happened to the first prompt, if one was given: `queued`.
    pub prompt: Option<PromptResult>,
}

//! Creating sessions.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agentd::{InitialPrompt, PromptResult};
use crate::ids::{OpId, RemotePath, SessionId};
use crate::session::SessionSummary;

/// Params of `session.create`: create a session and start its agent (pi, in the agent's VM, in
/// the session's working directory).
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
    /// pi's working directory in the agent's VM: an absolute path, or one under the agent's
    /// home (`~/…`); created if missing. Default: `~/work/<name>-<id8>` (the name as a slug,
    /// the last eight characters of the session id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<RemotePath>,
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

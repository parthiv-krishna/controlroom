//! Sessions as the UI sees them (with their agent), session creation and focus reports: what
//! the controller does more for than pass it through to the agent daemon.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agentd::SessionCreateParams;
use crate::ids::{AgentId, DeviceId, SessionId, TaskId};
use crate::session::SessionSummary;

/// A session in the state feed: its agent daemon's summary and the agent it runs on (taken from
/// the connection it arrived on). Session ids are unique across agents: the controller refuses a
/// session id another agent already has.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct UiSessionSummary {
    /// The agent.
    pub agent: AgentId,
    /// The agent daemon's summary.
    #[serde(flatten)]
    pub summary: SessionSummary,
}

/// Params of the UI `session.create`: the agent to run it on, the agent daemon's create
/// (optional name and first `prompt`) and the tasks to link the new session to.
///
/// The controller fills in the prompt's origin (the caller's device, replacing any value sent),
/// creates the session with its first prompt atomically on the agent's daemon, then links it to
/// every task in `task_ids`, moving tasks in `backlog` or `todo` to `doing`. Retrying with the
/// same `op_id` is safe. A subagent's parent must run on the same agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UiSessionCreateParams {
    /// The agent.
    pub agent: AgentId,
    /// The agent daemon's create params (boxed: they are by far the largest UI params).
    #[serde(flatten)]
    pub create: Box<SessionCreateParams>,
    /// Tasks to link the new session to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_ids: Vec<TaskId>,
}

/// Params of `client.focus`: what this client shows, so pushes for a session the user is
/// looking at are skipped. Send it whenever the open session, visibility or focus changes;
/// closing the connection clears it. A visible client that also reports user input
/// (`client.activity`) makes its device active, which holds pushes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ClientFocusParams {
    /// This browser's device.
    pub device_id: DeviceId,
    /// The open session, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Whether the page is visible and focused.
    pub visible: bool,
}

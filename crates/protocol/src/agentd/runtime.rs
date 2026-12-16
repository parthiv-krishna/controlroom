//! Runtime commands: answering requests, dismissing notices and editing todos.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agentd::PromptResult;
use crate::ids::{ItemId, OpId, RequestId, SessionId, TodoId};
use crate::session::{ContentPart, DeviceRef, Request, Response, Todo, TodoStatus};

/// Params of `request.respond`: answer a permission, question, dialog or contact request. The first answer wins; later ones get `already_resolved` with the winner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RequestRespondParams {
    /// Idempotency key; `then` is applied atomically under it.
    pub op_id: OpId,
    /// The session the request belongs to (for a rolled-up request, the child session).
    pub id: SessionId,
    /// The request.
    pub request_id: RequestId,
    /// The answer.
    pub response: Response,
    /// A prompt to send right after, ahead of the queue ("deny and steer").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub then: Option<Vec<ContentPart>>,
    /// The deciding device, recorded as [`crate::session::RequestAnswer::by`]. The controller
    /// fills it in from the authenticated UI connection and **overwrites** any value a client
    /// sent, so a browser can't answer in another device's name. Debug clients omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<DeviceRef>,
}

/// Result of `request.respond`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RequestRespondResult {
    /// The request with its recorded answer.
    pub request: Request,
    /// What happened to `then`, if given.
    pub then: Option<PromptResult>,
}

/// Params of `notice.dismiss`: unpin an agent's open warning or error notice. The agent isn't
/// told. Dismissing a notice that is already dismissed succeeds and changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct NoticeDismissParams {
    /// Idempotency key.
    pub op_id: OpId,
    /// The session the notice belongs to (for a rolled-up notice, the child session).
    pub id: SessionId,
    /// The notice's timeline item ([`crate::session::OpenNotice::item_id`]).
    pub item_id: ItemId,
    /// The dismissing device, recorded as [`crate::timeline::NoticeDismissal::by`]. Filled in
    /// by the controller like [`RequestRespondParams::by`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<DeviceRef>,
}

/// Params of `todo.add`: add entries (e.g. seeded from a task checklist) atomically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TodoAddParams {
    /// Idempotency key.
    pub op_id: OpId,
    /// The session.
    pub id: SessionId,
    /// One new `pending` entry per text, in order.
    pub texts: Vec<String>,
    /// Insert position; default: the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    /// The editing device, recorded as the entries' [`crate::session::Author`]. Filled in by
    /// the controller like [`RequestRespondParams::by`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<DeviceRef>,
}

/// Result of `todo.add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TodoAddResult {
    /// The new entries.
    pub todos: Vec<Todo>,
}

/// Params of `todo.update`. Absent fields are left unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TodoUpdateParams {
    /// Idempotency key.
    pub op_id: OpId,
    /// The session.
    pub id: SessionId,
    /// The entry.
    pub todo_id: TodoId,
    /// New text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// New status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TodoStatus>,
    /// New reason (for `blocked` or `skipped`); `""` clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The editing device (see [`TodoAddParams::by`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<DeviceRef>,
}

/// Params of `todo.remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TodoRemoveParams {
    /// Idempotency key.
    pub op_id: OpId,
    /// The session.
    pub id: SessionId,
    /// The entry.
    pub todo_id: TodoId,
    /// The editing device (see [`TodoAddParams::by`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<DeviceRef>,
}

/// Params of `todo.reorder`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TodoReorderParams {
    /// Idempotency key.
    pub op_id: OpId,
    /// The session.
    pub id: SessionId,
    /// The entry to move.
    pub todo_id: TodoId,
    /// Its new 0-based index, clamped to the list length.
    pub to_index: u32,
    /// The editing device (see [`TodoAddParams::by`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<DeviceRef>,
}

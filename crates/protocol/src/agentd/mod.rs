//! The agent daemon API: controller ↔ `controlroom-agentd` in an agent's VM, over vsock port
//! 1024 (the controller reaches it through cloud-hypervisor's hybrid vsock socket; a local
//! debugging client through the daemon's unix socket in the VM).
//!
//! The agent daemon runs every pi session of its agent and delivers mailbox messages between
//! them itself, so it never calls the controller.
//!
//! **Connection lifecycle:**
//! 1. `hello` first (`hello_required` otherwise), with the single-controller rule
//!    ([`ClientRole`]; `controlroom-agentd ctl` uses the debug role).
//! 2. The controller pushes the agent's model accounts (`models.configure`), then subscribes
//!    with `sessions.subscribe {since_rev}` and `session.subscribe {id, since_seq}` per open
//!    session. After a reconnect it does the same, from the last `rev` / `head_seq`.
//! 3. Mutating commands carry an `op_id`; repeating one returns the original result.
//!
//! A terminal's bytes take a connection of their own: `hello` with the `terminal` role, then
//! `terminal.attach` ([`crate::terminal::frames`]).
//!
//! The session-scoped command types, the `hello` types and the settings live here; the UI API
//! reuses them for its pass-through methods.

mod commands;
mod create;
mod doctor;
mod feeds;
mod handshake;
mod models;
mod runtime;
mod sessions;
mod settings;
mod terminals;

pub use commands::*;
pub use create::*;
pub use doctor::*;
pub use feeds::*;
pub use handshake::*;
pub use models::*;
pub use runtime::*;
pub use sessions::*;
pub use settings::*;
pub use terminals::*;

use crate::jsonrpc::{Ack, NoParams};
use crate::session::Todo;

/// Marker types for every agent daemon method; see [`crate::jsonrpc::Method`].
pub mod methods {
    use super::*;

    rpc_methods! {
        /// A typed agent daemon request: `{method, params}` for every method.
        pub enum AgentdRequest;

        /// Handshake; must be the first call.
        Hello = "hello" (HelloParams) -> HelloResult;
        /// Subscribe to every session's summary and the settings.
        SessionsSubscribe = "sessions.subscribe" (SessionsSubscribeParams) -> SessionsSubscribeResult;
        /// Subscribe to one session's timeline and detail.
        SessionSubscribe = "session.subscribe" (SessionSubscribeParams) -> SessionSubscribeResult;
        /// End a subscription.
        Unsubscribe = "unsubscribe" (UnsubscribeParams) -> Ack;

        /// Create a session and start its agent.
        SessionCreate = "session.create" (SessionCreateParams) -> SessionCreateResult;
        /// Send a prompt now, or queue it while a run is active.
        SessionPrompt = "session.prompt" (SessionPromptParams) -> PromptResult;
        /// Cancel the active run; pending blocking requests are withdrawn, running tool calls
        /// interrupted.
        SessionCancel = "session.cancel" (SessionOpParams) -> Ack;
        /// Close ("archive") a session: stop the agent, keep the history.
        SessionClose = "session.close" (SessionOpParams) -> Ack;
        /// Reopen a closed session as `dormant`; `deleted` if retention purged it.
        SessionReopen = "session.reopen" (SessionOpParams) -> Ack;
        /// Reattach a `dormant` or `interrupted` session's agent.
        SessionResume = "session.resume" (SessionResumeParams) -> Ack;
        /// Start a new agent session in the same controlroom session.
        SessionStartFresh = "session.start_fresh" (SessionStartFreshParams) -> StartFreshResult;
        /// Relaunch a session's agent (a fresh launch: agent dir, model defaults) and resume its
        /// conversation; a running run stops.
        SessionRestart = "session.restart" (SessionRestartParams) -> Ack;
        /// Delete a session, its transcript and its working directory.
        SessionDelete = "session.delete" (SessionOpParams) -> Ack;
        /// Rename a session or change its queue and auto-continue settings.
        SessionUpdate = "session.update" (SessionUpdateParams) -> Ack;
        /// Move the read cursor forward.
        SessionMarkRead = "session.mark_read" (SessionMarkReadParams) -> ReadCursor;
        /// Move the read cursor back to just before the last run's end.
        SessionMarkUnread = "session.mark_unread" (SessionOpParams) -> ReadCursor;
        /// Change an agent option (model, thinking level, ...).
        SessionSetOption = "session.set_option" (SessionSetOptionParams) -> Ack;
        /// Deliver a queued item ahead of everything else.
        QueueSendNow = "queue.send_now" (QueueSendNowParams) -> SendNowResult;
        /// Replace a queued item's content.
        QueueEdit = "queue.edit" (QueueEditParams) -> Ack;
        /// Remove a queued item.
        QueueRemove = "queue.remove" (QueueRemoveParams) -> Ack;
        /// Move a queued item.
        QueueReorder = "queue.reorder" (QueueReorderParams) -> Ack;
        /// Restart a paused queue.
        QueueResume = "queue.resume" (SessionOpParams) -> Ack;

        /// Answer any request.
        RequestRespond = "request.respond" (RequestRespondParams) -> RequestRespondResult;
        /// Dismiss an agent's open notice (the agent isn't told).
        NoticeDismiss = "notice.dismiss" (NoticeDismissParams) -> Ack;

        /// Add todo entries.
        TodoAdd = "todo.add" (TodoAddParams) -> TodoAddResult;
        /// Edit a todo entry.
        TodoUpdate = "todo.update" (TodoUpdateParams) -> Todo;
        /// Remove a todo entry.
        TodoRemove = "todo.remove" (TodoRemoveParams) -> Ack;
        /// Move a todo entry.
        TodoReorder = "todo.reorder" (TodoReorderParams) -> Ack;

        /// The agents the server can run, with their dependency checks.
        AgentsList = "agents.list" (NoParams) -> AgentsListResult;
        /// Run the server's environment checks (the configured agents).
        DoctorReportMethod = "doctor.report" (NoParams) -> DoctorReport;
        /// Read the settings.
        SettingsGet = "settings.get" (NoParams) -> DaemonSettings;
        /// Change the settings.
        SettingsSet = "settings.set" (SettingsSetParams) -> DaemonSettings;

        /// The agent's model accounts as its pi sees them (idempotent: an unchanged agent dir
        /// changes nothing).
        ModelsConfigure = "models.configure" (ModelsConfigureParams) -> Ack;
        /// The models the agent's pi offers with its accounts, and their usage.
        ModelsCatalogGet = "models.catalog" (NoParams) -> ModelsCatalog;

        /// Open a terminal: a login shell as the agent's user.
        TerminalOpen = "terminal.open" (TerminalOpenParams) -> Terminal;
        /// The open terminals.
        TerminalListMethod = "terminal.list" (NoParams) -> TerminalList;
        /// Close a terminal: its shell's process group gets SIGHUP, then SIGKILL.
        TerminalClose = "terminal.close" (TerminalRef) -> Ack;
        /// On a `terminal` connection only: attach to a terminal; after the result the
        /// connection carries its frames ([`crate::terminal::frames`]).
        TerminalAttach = "terminal.attach" (TerminalRef) -> Ack;
    }
}

/// Marker types for every agent daemon notification; see
/// [`crate::jsonrpc::NotificationMethod`].
pub mod notifications {
    use super::*;

    rpc_notifications! {
        /// A typed agent daemon → controller notification.
        pub enum AgentdNotification;

        /// Changes for a `sessions.subscribe` subscription.
        SessionsEvents = "sessions.events" (SessionsEventsParams);
        /// Timeline ops, raw frames and detail for a `session.subscribe` subscription.
        SessionEvents = "session.events" (SessionEventsParams);
    }
}

pub use methods::AgentdRequest;
pub use notifications::AgentdNotification;

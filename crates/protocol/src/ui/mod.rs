//! The UI API: browser ↔ controller, JSON-RPC over one WebSocket per tab.
//!
//! Sessions live on the agent daemon, and session commands pass through to it unchanged; read
//! marks are each user's own and stay with the controller. The state feed (`state.subscribe`)
//! aggregates the sessions of the agents the user may use (an agent's `access`) and the
//! controller's own data: tasks, devices, schedules and push. `doctor.report` goes to the
//! agent daemon; `models.*` go to the accounts service ([`crate::accounts`]), for admins only
//! (`models.catalog`, the agents' models, is anyone's); `terminal.*` go to the named agent's
//! daemon, and their bytes flow on a stream of their own ([`crate::terminal`]).
//!
//! **Connection lifecycle:** `hello` (with the device id), `devices.register`, then
//! `state.subscribe {since}` and `session.subscribe {id, since_seq}` per open session. Session
//! subscriptions are shared by the server across tabs and resumed without duplicates. `op_id`s
//! pass through to the agent daemon unchanged; while the agent daemon can't be reached, a
//! pass-through command fails with `timeout` and is never queued by the server.

mod agents;
mod egress;
mod hello;
mod people;
mod push;
mod schedules;
mod sessions;
mod state;
mod tasks;
mod terminals;

pub use agents::*;
pub use egress::*;
pub use hello::*;
pub use people::*;
pub use push::*;
pub use schedules::*;
pub use sessions::*;
pub use state::*;
pub use tasks::*;
pub use terminals::*;

use crate::accounts::*;
use crate::agentd::*;
use crate::jsonrpc::{Ack, NoParams};
use crate::session::Todo;

/// Marker types for every UI method; see [`crate::jsonrpc::Method`].
pub mod methods {
    use super::*;

    rpc_methods! {
        /// A typed UI request: `{method, params}` for every UI method.
        pub enum UiRequest;

        /// Handshake; must be the first call.
        Hello = "hello" (UiHelloParams) -> UiHelloResult;
        /// Heartbeat: answers at once, so a client can tell a live connection from a dead one.
        Ping = "ping" (NoParams) -> Ack;
        /// Subscribe to the aggregated state feed.
        StateSubscribe = "state.subscribe" (StateSubscribeParams) -> StateSubscribeResult;
        /// Subscribe to one session's timeline and detail.
        SessionSubscribe = "session.subscribe" (SessionSubscribeParams) -> SessionSubscribeResult;
        /// End a subscription.
        Unsubscribe = "unsubscribe" (UnsubscribeParams) -> Ack;

        /// Create a task.
        TasksCreate = "tasks.create" (TasksCreateParams) -> Task;
        /// Change a task's fields.
        TasksUpdate = "tasks.update" (TasksUpdateParams) -> Task;
        /// Move a task to a column and position.
        TasksMove = "tasks.move" (TasksMoveParams) -> Task;
        /// Delete a task.
        TasksDelete = "tasks.delete" (TaskRef) -> Ack;
        /// Link a session to a task.
        TasksLink = "tasks.link" (TasksLinkParams) -> Task;
        /// Unlink a session from a task.
        TasksUnlink = "tasks.unlink" (TasksLinkParams) -> Task;
        /// Add a checklist entry.
        TasksChecklistAdd = "tasks.checklist_add" (ChecklistAddParams) -> Task;
        /// Edit or tick a checklist entry.
        TasksChecklistUpdate = "tasks.checklist_update" (ChecklistUpdateParams) -> Task;
        /// Remove a checklist entry.
        TasksChecklistRemove = "tasks.checklist_remove" (ChecklistRemoveParams) -> Task;

        /// Register this browser (idempotent; the server's label wins).
        DevicesRegister = "devices.register" (DevicesRegisterParams) -> Device;
        /// Rename a device.
        DevicesRename = "devices.rename" (DevicesRenameParams) -> Device;
        /// Remove a device and sign it out everywhere.
        DevicesRemove = "devices.remove" (DeviceRefParams) -> Ack;

        /// Which events push.
        NotificationsPreferences = "notifications.preferences" (NoParams) -> NotificationPreferences;
        /// Change which events push.
        NotificationsSetPreferences = "notifications.set_preferences" (NotificationsSetPreferencesParams) -> NotificationPreferences;
        /// Attach a Web Push subscription to a device.
        NotificationsSubscribe = "notifications.subscribe" (NotificationsSubscribeParams) -> Device;
        /// Drop a device's push subscription.
        NotificationsUnsubscribe = "notifications.unsubscribe" (DeviceRefParams) -> Device;

        /// Create a schedule.
        SchedulesCreate = "schedules.create" (SchedulesCreateParams) -> Schedule;
        /// Change a schedule.
        SchedulesUpdate = "schedules.update" (SchedulesUpdateParams) -> Schedule;
        /// Delete a schedule.
        SchedulesDelete = "schedules.delete" (ScheduleRef) -> Ack;
        /// Fire a schedule now.
        SchedulesRunNow = "schedules.run_now" (ScheduleRef) -> Schedule;

        /// Report what this client shows, for push deduplication.
        ClientFocus = "client.focus" (ClientFocusParams) -> Ack;
        /// Report user input on this client (a throttled heartbeat), so pushes are held while
        /// the user is active.
        ClientActivity = "client.activity" (NoParams) -> Ack;

        /// Create a session with its first prompt, and link it to tasks.
        SessionCreate = "session.create" (UiSessionCreateParams) -> SessionCreateResult;
        /// Pass-through: send or queue a prompt.
        SessionPrompt = "session.prompt" (SessionPromptParams) -> PromptResult;
        /// Pass-through: cancel the active run.
        SessionCancel = "session.cancel" (SessionOpParams) -> Ack;
        /// Pass-through: close a session.
        SessionClose = "session.close" (SessionOpParams) -> Ack;
        /// Pass-through: reopen a closed session.
        SessionReopen = "session.reopen" (SessionOpParams) -> Ack;
        /// Pass-through: reattach a session's agent.
        SessionResume = "session.resume" (SessionResumeParams) -> Ack;
        /// Pass-through: start a new agent session.
        SessionStartFresh = "session.start_fresh" (SessionStartFreshParams) -> StartFreshResult;
        /// Pass-through: relaunch a session's agent and resume it (logged with the device).
        SessionRestart = "session.restart" (SessionRestartParams) -> Ack;
        /// Pass-through: delete a session.
        SessionDelete = "session.delete" (SessionOpParams) -> Ack;
        /// Pass-through: rename a session or change its settings.
        SessionUpdate = "session.update" (SessionUpdateParams) -> Ack;
        /// Move the user's read cursor forward (read marks are each user's own).
        SessionMarkRead = "session.mark_read" (SessionMarkReadParams) -> ReadCursor;
        /// Mark the last run unread for the user.
        SessionMarkUnread = "session.mark_unread" (SessionOpParams) -> ReadCursor;
        /// Pass-through: change an agent option.
        SessionSetOption = "session.set_option" (SessionSetOptionParams) -> Ack;
        /// Pass-through: send a queued item now.
        QueueSendNow = "queue.send_now" (QueueSendNowParams) -> SendNowResult;
        /// Pass-through: edit a queued item.
        QueueEdit = "queue.edit" (QueueEditParams) -> Ack;
        /// Pass-through: remove a queued item.
        QueueRemove = "queue.remove" (QueueRemoveParams) -> Ack;
        /// Pass-through: move a queued item.
        QueueReorder = "queue.reorder" (QueueReorderParams) -> Ack;
        /// Pass-through: restart a paused queue.
        QueueResume = "queue.resume" (SessionOpParams) -> Ack;
        /// Pass-through: answer a request.
        RequestRespond = "request.respond" (RequestRespondParams) -> RequestRespondResult;
        /// Pass-through: dismiss an agent's open notice (`by` is filled in).
        NoticeDismiss = "notice.dismiss" (NoticeDismissParams) -> Ack;
        /// Pass-through: add todo entries.
        TodoAdd = "todo.add" (TodoAddParams) -> TodoAddResult;
        /// Pass-through: edit a todo entry.
        TodoUpdate = "todo.update" (TodoUpdateParams) -> Todo;
        /// Pass-through: remove a todo entry.
        TodoRemove = "todo.remove" (TodoRemoveParams) -> Ack;
        /// Pass-through: move a todo entry.
        TodoReorder = "todo.reorder" (TodoReorderParams) -> Ack;
        /// Start an agent's VM (the user's action; nothing starts a stopped agent otherwise), or
        /// wake a sleeping one.
        AgentStart = "agent.start" (AgentRef) -> Ack;
        /// Stop an agent's VM; its sessions stay, and calls to it fail with `agent_stopped`.
        AgentStop = "agent.stop" (AgentRef) -> Ack;
        /// Restart an agent's VM, which boots its declared configuration.
        AgentRestart = "agent.restart" (AgentRef) -> Ack;
        /// A page of an agent's egress log, newest first.
        AgentEgressLog = "agent.egress_log" (EgressLogParams) -> EgressLogPage;
        /// To the agent's daemon: the harnesses it can run.
        AgentsList = "agents.list" (AgentRef) -> AgentsListResult;
        /// To the agent's daemon: its settings.
        SettingsGet = "settings.get" (AgentRef) -> DaemonSettings;
        /// To the agent's daemon: change its settings.
        SettingsSet = "settings.set" (UiSettingsSetParams) -> DaemonSettings;
        /// The models the caller's agents offer, for a session's model picker (any user).
        ModelsCatalogMethod = "models.catalog" (NoParams) -> UiModelsCatalog;
        /// To the accounts service: Settings › Models (the agent's catalog filled in). This and
        /// every other `models.*` but `models.catalog` are for admins.
        ModelsList = "models.list" (NoParams) -> ModelsState;
        /// To the accounts service: add or replace an API key.
        ModelsSetKey = "models.set_key" (ModelsSetKeyParams) -> ModelsState;
        /// To the accounts service: add or edit a custom gateway.
        ModelsSetGateway = "models.set_gateway" (ModelsSetGatewayParams) -> ModelsState;
        /// To the accounts service: remove an API key or a gateway.
        ModelsRemove = "models.remove" (ModelsProviderParams) -> ModelsState;
        /// To the accounts service: sign out of a subscription.
        ModelsSignOut = "models.sign_out" (ModelsProviderParams) -> ModelsState;
        /// To the accounts service: test a provider.
        ModelsTest = "models.test" (ModelsProviderParams) -> ModelsState;
        /// To the accounts service: set the defaults of new sessions.
        ModelsSetDefaults = "models.set_defaults" (ModelsSetDefaultsParams) -> ModelsState;
        /// To the accounts service: start signing in to a subscription.
        ModelsLoginStart = "models.login_start" (LoginStartParams) -> LoginState;
        /// To the accounts service: answer a sign-in step.
        ModelsLoginInput = "models.login_input" (LoginInputParams) -> LoginState;
        /// To the accounts service: wait for a sign-in's next step.
        ModelsLoginWait = "models.login_wait" (LoginWaitParams) -> LoginState;
        /// To the accounts service: cancel a sign-in.
        ModelsLoginCancel = "models.login_cancel" (LoginCancelParams) -> LoginState;
        /// To the accounts service: add a named account to a provider.
        ModelsAddAccount = "models.add_account" (ModelsAddAccountParams) -> ModelsState;
        /// To the accounts service: rename an account.
        ModelsRenameAccount = "models.rename_account" (ModelsRenameAccountParams) -> ModelsState;
        /// To the accounts service: the accounts of providers with several.
        ModelsAccountsList = "models.accounts" (NoParams) -> ModelsAccounts;
        /// Re-run the doctor checks of the agent's daemon.
        DoctorReportMethod = "doctor.report" (AgentRef) -> DoctorReport;
        /// Open a terminal in an agent's VM: a login shell as its user.
        TerminalOpen = "terminal.open" (UiTerminalOpenParams) -> Terminal;
        /// An agent's open terminals; none while it is stopped or failed (they died with its
        /// VM).
        TerminalListMethod = "terminal.list" (AgentRef) -> TerminalList;
        /// Close one of an agent's terminals.
        TerminalClose = "terminal.close" (UiTerminalRef) -> Ack;
    }
}

/// Marker types for every UI notification; see [`crate::jsonrpc::NotificationMethod`].
pub mod notifications {
    use super::*;

    rpc_notifications! {
        /// A typed controller → UI notification.
        pub enum UiNotification;

        /// Changes for a `state.subscribe` subscription.
        StateEvents = "state.events" (StateEventsParams);
        /// Timeline ops, raw frames and detail for a `session.subscribe` subscription.
        SessionEvents = "session.events" (SessionEventsParams);
    }
}

pub use methods::UiRequest;
pub use notifications::UiNotification;

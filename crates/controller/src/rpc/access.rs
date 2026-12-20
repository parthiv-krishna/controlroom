//! The access check every UI call passes before it does anything (spec §3.1): what the call acts
//! on ([`Target`]), from its params, and whether the user may (`crate::hub::Hub::agent` and its
//! siblings). Every call resolves to an agent (the one it names, the agent of the session or
//! schedule it names), to Settings › Models, or to the user's own data. An agent, session or
//! schedule the user may not use is refused like one that doesn't exist (`invalid_params`,
//! `unknown_session`, `not_found`), so nobody can probe for them; Settings › Models is refused to
//! a non-admin with `forbidden`, which the UI can tell from a failure (it hides the tab).
//!
//! The match is exhaustive: a new method gets a target before it compiles.

use controlroom_protocol::ids::{AgentId, ScheduleId, SessionId};
use controlroom_protocol::ui::UiRequest;
use controlroom_protocol::{ErrorData, RpcError};

use super::Conn;

/// What a UI call acts on.
pub(super) enum Target<'a> {
    /// The user's own data (tasks, devices, preferences, their subscriptions, focus) or the
    /// connection.
    Own,
    /// An agent.
    Agent(&'a AgentId),
    /// A session (of its agent).
    Session(SessionId),
    /// Sessions (a new task's links).
    Sessions(&'a [SessionId]),
    /// A schedule (of its agent).
    Schedule(ScheduleId),
    /// Settings › Models: the model accounts, admins only.
    Models,
}

/// What `call` acts on.
pub(super) fn target(call: &UiRequest) -> Target<'_> {
    use Target::{Agent, Models, Own, Schedule, Session, Sessions};
    match call {
        UiRequest::Hello(_)
        | UiRequest::Ping(_)
        | UiRequest::StateSubscribe(_)
        | UiRequest::Unsubscribe(_)
        | UiRequest::TasksUpdate(_)
        | UiRequest::TasksMove(_)
        | UiRequest::TasksDelete(_)
        | UiRequest::TasksUnlink(_)
        | UiRequest::TasksChecklistAdd(_)
        | UiRequest::TasksChecklistUpdate(_)
        | UiRequest::TasksChecklistRemove(_)
        | UiRequest::DevicesRegister(_)
        | UiRequest::DevicesRename(_)
        | UiRequest::DevicesRemove(_)
        | UiRequest::NotificationsPreferences(_)
        | UiRequest::NotificationsSetPreferences(_)
        | UiRequest::NotificationsSubscribe(_)
        | UiRequest::NotificationsUnsubscribe(_)
        | UiRequest::ClientFocus(_)
        | UiRequest::ClientActivity(_)
        | UiRequest::ModelsCatalogMethod(_) => Own,
        UiRequest::TasksCreate(p) => Sessions(&p.links),
        UiRequest::TasksLink(p) => Session(p.session_id),
        UiRequest::SchedulesCreate(p) => Session(p.session_id),
        UiRequest::SchedulesUpdate(p) => Schedule(p.schedule_id),
        UiRequest::SchedulesDelete(p) | UiRequest::SchedulesRunNow(p) => Schedule(p.schedule_id),
        UiRequest::SessionSubscribe(p) => Session(p.id),
        UiRequest::SessionCreate(p) => Agent(&p.agent),
        UiRequest::SessionPrompt(p) => Session(p.id),
        UiRequest::SessionCancel(p)
        | UiRequest::SessionClose(p)
        | UiRequest::SessionReopen(p)
        | UiRequest::SessionDelete(p)
        | UiRequest::SessionMarkUnread(p)
        | UiRequest::QueueResume(p) => Session(p.id),
        UiRequest::SessionResume(p) => Session(p.id),
        UiRequest::SessionStartFresh(p) => Session(p.id),
        UiRequest::SessionRestart(p) => Session(p.id),
        UiRequest::SessionUpdate(p) => Session(p.id),
        UiRequest::SessionMarkRead(p) => Session(p.id),
        UiRequest::SessionSetOption(p) => Session(p.id),
        UiRequest::QueueSendNow(p) => Session(p.id),
        UiRequest::QueueEdit(p) => Session(p.id),
        UiRequest::QueueRemove(p) => Session(p.id),
        UiRequest::QueueReorder(p) => Session(p.id),
        UiRequest::RequestRespond(p) => Session(p.id),
        UiRequest::NoticeDismiss(p) => Session(p.id),
        UiRequest::TodoAdd(p) => Session(p.id),
        UiRequest::TodoUpdate(p) => Session(p.id),
        UiRequest::TodoRemove(p) => Session(p.id),
        UiRequest::TodoReorder(p) => Session(p.id),
        UiRequest::AgentStart(p)
        | UiRequest::AgentStop(p)
        | UiRequest::AgentRestart(p)
        | UiRequest::AgentsList(p)
        | UiRequest::SettingsGet(p)
        | UiRequest::DoctorReportMethod(p)
        | UiRequest::TerminalListMethod(p) => Agent(&p.agent),
        UiRequest::AgentEgressLog(p) => Agent(&p.agent),
        UiRequest::SettingsSet(p) => Agent(&p.agent),
        UiRequest::TerminalOpen(p) => Agent(&p.agent),
        UiRequest::TerminalClose(p) => Agent(&p.agent),
        UiRequest::ModelsList(_)
        | UiRequest::ModelsSetKey(_)
        | UiRequest::ModelsSetGateway(_)
        | UiRequest::ModelsRemove(_)
        | UiRequest::ModelsSignOut(_)
        | UiRequest::ModelsTest(_)
        | UiRequest::ModelsSetDefaults(_)
        | UiRequest::ModelsLoginStart(_)
        | UiRequest::ModelsLoginInput(_)
        | UiRequest::ModelsLoginWait(_)
        | UiRequest::ModelsLoginCancel(_)
        | UiRequest::ModelsAddAccount(_)
        | UiRequest::ModelsRenameAccount(_)
        | UiRequest::ModelsAccountsList(_) => Models,
    }
}

/// Whether the connection's user may make a call acting on `target`; else the error to answer
/// with.
pub(super) fn authorize(conn: &Conn, target: &Target<'_>) -> Result<(), RpcError> {
    let hub = &conn.hub;
    match target {
        Target::Own => Ok(()),
        Target::Agent(agent) => hub.agent(agent),
        Target::Session(session) => hub.session_agent(*session).map(drop),
        Target::Sessions(sessions) => sessions
            .iter()
            .try_for_each(|s| hub.session_agent(*s).map(drop)),
        Target::Schedule(schedule) => hub.schedule(*schedule).map(drop),
        // An admin by the login's groups and by the user's latest sign-in's: one who signed in
        // again without the admin group is no admin on their older logins either.
        Target::Models if conn.principal.admin && hub.is_admin() => Ok(()),
        Target::Models => Err(RpcError::new(
            ErrorData::Forbidden,
            "Settings › Models is for admins",
        )),
    }
}

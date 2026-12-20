//! Routes one UI request to its handler after validating its params against the method's type,
//! so malformed params are `invalid_params` before anything happens, and checking that the user
//! may make it ([`access`]).
//!
//! Session commands pass through to the daemon of the session's agent ([`passthrough`]);
//! `session.create` does more (the agent, attribution, task links); `doctor.report` goes to the
//! named agent's daemon with a longer timeout; `agent.*` start, stop and restart agents
//! (`crate::agents`) and read an agent's egress log (`crate::egress_log`); `terminal.*` go to the
//! named agent's daemon ([`terminals`]). A call addressed to a sleeping agent wakes it and waits
//! for it (`crate::fleet::Fleet::agent_ready`). Read marks are the user's own and stay with the
//! controller (`crate::hub`). Lifecycle actions, session creation and terminals are logged with
//! the user and the device.

use std::path::PathBuf;
use std::sync::Arc;

use controlroom_protocol::agentd::DoctorReport;
use controlroom_protocol::agentd::SessionCreateResult;
use controlroom_protocol::agentd::methods::{DoctorReportMethod, SessionCreate};
use controlroom_protocol::error::Resource;
use controlroom_protocol::ids::AgentId;
use controlroom_protocol::session::PromptOrigin;
use controlroom_protocol::ui::{
    EgressLogPage, EgressLogParams, TaskLink, TaskStatus, UiModelsCatalog, UiRequest,
    UiSessionCreateParams,
};
use controlroom_protocol::{Ack, NoParams, RpcError, RpcRequest};
use serde_json::Value;

use super::{
    Conn, Reply, access, board, passthrough, people, reply, schedules, state, subscriptions,
    terminals,
};
use crate::agentd::client::{CallOptions, CallTimeout};
use crate::agents::Verb;
use crate::errors::{internal, not_found, store_error};
use crate::hub::Focus;

pub(super) async fn dispatch(
    conn: &Arc<Conn>,
    request: RpcRequest<Value>,
) -> Result<Reply, RpcError> {
    let RpcRequest { method, params, .. } = request;
    let call = UiRequest::from_parts(&method, params.clone())?;
    access::authorize(conn, &access::target(&call))?;
    if passthrough::is_passed_through(&method) {
        return passthrough::pass(conn, &method, params).await;
    }
    match call {
        UiRequest::Hello(p) => reply(state::hello(conn, p)?),
        UiRequest::Ping(_) => reply(Ack {}),
        UiRequest::StateSubscribe(p) => state::subscribe(conn, p),
        UiRequest::SessionSubscribe(p) => subscriptions::subscribe(conn, p).await,
        UiRequest::Unsubscribe(p) => reply(subscriptions::unsubscribe(conn, p).await?),
        UiRequest::SessionCreate(p) => reply(create(conn, p).await?),
        UiRequest::SessionMarkRead(p) => reply(conn.hub.mark_read(p.id, p.seq)?),
        UiRequest::SessionMarkUnread(p) => reply(conn.hub.mark_unread(p.id)?),
        UiRequest::ModelsCatalogMethod(_) => reply(models_catalog(conn).await),

        UiRequest::TasksCreate(p) => reply(board::tasks_create(conn, p)?),
        UiRequest::TasksUpdate(p) => reply(board::tasks_update(conn, p)?),
        UiRequest::TasksMove(p) => reply(board::tasks_move(conn, p)?),
        UiRequest::TasksDelete(p) => reply(board::tasks_delete(conn, p)?),
        UiRequest::TasksLink(p) => reply(board::tasks_link(conn, p.task_id, p.session_id)?),
        UiRequest::TasksUnlink(p) => reply(board::tasks_unlink(conn, p.task_id, p.session_id)?),
        UiRequest::TasksChecklistAdd(p) => reply(board::checklist_add(conn, p)?),
        UiRequest::TasksChecklistUpdate(p) => reply(board::checklist_update(conn, p)?),
        UiRequest::TasksChecklistRemove(p) => reply(board::checklist_remove(conn, p)?),

        UiRequest::DevicesRegister(p) => reply(people::devices_register(conn, p)?),
        UiRequest::DevicesRename(p) => reply(people::devices_rename(conn, p)?),
        UiRequest::DevicesRemove(p) => reply(people::devices_remove(conn, p)?),
        UiRequest::NotificationsPreferences(_) => reply(people::preferences(conn)?),
        UiRequest::NotificationsSetPreferences(p) => reply(people::set_preferences(conn, p)?),
        UiRequest::NotificationsSubscribe(p) => reply(people::push_subscribe(conn, p)?),
        UiRequest::NotificationsUnsubscribe(p) => reply(people::push_unsubscribe(conn, p)?),
        UiRequest::ClientFocus(p) => reply(people::focus(
            conn,
            Focus {
                device_id: p.device_id,
                session_id: p.session_id,
                visible: p.visible,
            },
        )),
        UiRequest::ClientActivity(_) => reply(people::activity(conn)),

        UiRequest::SchedulesCreate(p) => reply(schedules::create(
            conn,
            schedules::Create {
                session_id: p.session_id,
                name: p.name,
                spec: p.spec,
                timezone: p.timezone,
                message: p.message,
                enabled: p.enabled,
                if_busy: p.if_busy,
                missed: p.missed,
            },
        )?),
        UiRequest::SchedulesUpdate(p) => reply(schedules::update(conn, p)?),
        UiRequest::SchedulesDelete(p) => reply(schedules::delete(conn, p)?),
        UiRequest::SchedulesRunNow(p) => reply(schedules::run_now(conn, p).await?),

        UiRequest::DoctorReportMethod(p) => reply(doctor(conn, &p.agent).await?),
        UiRequest::AgentStart(p) => reply(lifecycle(conn, &p.agent, Verb::Start).await?),
        UiRequest::AgentStop(p) => reply(lifecycle(conn, &p.agent, Verb::Stop).await?),
        UiRequest::AgentRestart(p) => reply(lifecycle(conn, &p.agent, Verb::Restart).await?),
        UiRequest::AgentEgressLog(p) => reply(egress_log(conn, p).await?),
        UiRequest::TerminalOpen(p) => reply(terminals::open(conn, p).await?),
        UiRequest::TerminalListMethod(p) => reply(terminals::list(conn, &p.agent).await?),
        UiRequest::TerminalClose(p) => reply(terminals::close(conn, p).await?),

        // Everything else is in the pass-through table (checked above).
        other => Err(internal(format!("{} is not dispatched", other.method()))),
    }
}

/// `session.create`: the agent's daemon creates the session with its first prompt (atomically,
/// under the `op_id`), then the controller links it to the tasks, moving tasks in `backlog` or
/// `todo` to `doing`. The controller fills in the prompt's origin (this connection's device),
/// replacing whatever a client sent. The new session is the agent's from here on (it came over
/// the agent's link). Links are set-like, so a retry is safe.
async fn create(
    conn: &Arc<Conn>,
    p: UiSessionCreateParams,
) -> Result<SessionCreateResult, RpcError> {
    let hub = &conn.hub;
    for task in &p.task_ids {
        hub.task(*task)?;
    }
    let mut create = *p.create;
    if let Some(prompt) = &mut create.prompt {
        prompt.origin = PromptOrigin::User {
            device: conn.device_ref(),
        };
    }
    let created = hub
        .agent_ready(&p.agent)
        .await?
        .call::<SessionCreate>(&create)
        .await
        .map_err(|e| passthrough::agentd_error(&p.agent, e))?;
    let session = created.session.id;
    hub.fleet.session_created(&p.agent, &created.session);
    if hub.fleet.session_agent(session)? != p.agent {
        return Err(internal(format!(
            "agent {} answered with session {session}, another agent's",
            p.agent
        )));
    }
    let link = TaskLink {
        agent: p.agent.clone(),
        session_id: session,
    };
    for task in &p.task_ids {
        let mut st = hub.lock();
        let repo = hub.repo();
        let tasks = repo.tasks();
        if !tasks.link(*task, &link).map_err(store_error)? {
            return Err(not_found(Resource::Task, task));
        }
        tasks
            .move_if_in(
                *task,
                &[TaskStatus::Backlog, TaskStatus::Todo],
                TaskStatus::Doing,
            )
            .map_err(store_error)?;
        let row = hub.task(*task)?;
        hub.emit_task(&mut st, &row);
    }
    tracing::info!(agent = %p.agent, %session, user = %conn.principal.user(), device = %passthrough::device(conn), "session created");
    Ok(created)
}

/// `models.catalog`: the models of the agents the user may use.
async fn models_catalog(conn: &Conn) -> UiModelsCatalog {
    let usable: Vec<AgentId> = conn.hub.lock().usable.iter().cloned().collect();
    crate::accounts::catalog(&conn.hub.fleet, &usable).await
}

/// `doctor.report`: the checks of `agent`'s daemon.
async fn doctor(conn: &Arc<Conn>, agent: &AgentId) -> Result<DoctorReport, RpcError> {
    let hub = &conn.hub;
    let options = CallOptions {
        timeout: CallTimeout::After(hub.services.tuning.slow_call_timeout),
        ..CallOptions::default()
    };
    hub.agent_ready(agent)
        .await?
        .call_with::<DoctorReportMethod>(&NoParams {}, options)
        .await
        .map_err(|e| passthrough::agentd_error(agent, e))
}

/// `agent.egress_log`: a page of the agent's egress log, read off the connection loop (the log
/// is on the host, so it is there whether the agent runs or not).
async fn egress_log(conn: &Conn, p: EgressLogParams) -> Result<EgressLogPage, RpcError> {
    conn.hub.agent(&p.agent)?;
    let path = conn
        .hub
        .fleet
        .lock()
        .agents
        .get(&p.agent)
        .map(|a| PathBuf::from(&a.manifest.egress_log))
        .ok_or_else(|| crate::fleet::no_agent(&p.agent))?;
    let query = crate::egress_log::Query {
        before: p.before,
        limit: p.limit,
        filter: p.filter,
    };
    tokio::task::spawn_blocking(move || crate::egress_log::read(&path, query))
        .await
        .map_err(|e| internal(format!("reading the egress log: {e}")))?
        .map_err(|e| {
            tracing::warn!(agent = %p.agent, "reading the egress log: {e}");
            internal(format!("can't read the egress log of {}: {e}", p.agent))
        })
}

/// `agent.start`, `agent.stop` and `agent.restart`, logged with the user and the device.
async fn lifecycle(conn: &Conn, agent: &AgentId, verb: Verb) -> Result<Ack, RpcError> {
    conn.hub.agent(agent)?;
    crate::agents::act(&conn.hub.fleet, agent, verb).await?;
    tracing::info!(%agent, ?verb, user = %conn.principal.user(), device = %passthrough::device(conn), "agent lifecycle");
    Ok(Ack {})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The handlers above and the pass-through table must cover every UI method.
    #[test]
    fn every_ui_method_is_handled_or_passed_through() {
        let handled = [
            "hello",
            "ping",
            "state.subscribe",
            "session.subscribe",
            "unsubscribe",
            "session.create",
            "session.mark_read",
            "session.mark_unread",
            "models.catalog",
            "doctor.report",
            "agent.start",
            "agent.stop",
            "agent.restart",
            "agent.egress_log",
            "terminal.open",
            "terminal.list",
            "terminal.close",
        ];
        let namespaces = [
            "tasks.",
            "devices.",
            "notifications.",
            "client.",
            "schedules.",
        ];
        for method in UiRequest::METHODS {
            let ours = handled.contains(method) || namespaces.iter().any(|n| method.starts_with(n));
            assert!(
                ours != passthrough::is_passed_through(method),
                "{method} must be either handled or passed through"
            );
        }
    }
}

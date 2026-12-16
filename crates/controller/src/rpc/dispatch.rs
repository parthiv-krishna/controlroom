//! Routes one UI request to its handler after validating its params against the method's type,
//! so malformed params are `invalid_params` before anything happens.
//!
//! Session commands pass through to the agent daemon ([`passthrough`]); `session.create`
//! does more (attribution, task links); `doctor.report` goes to the agent daemon with a longer
//! timeout.

use std::sync::Arc;

use controlroom_protocol::agentd::DoctorReport;
use controlroom_protocol::agentd::SessionCreateResult;
use controlroom_protocol::agentd::methods::{DoctorReportMethod, SessionCreate};
use controlroom_protocol::error::Resource;
use controlroom_protocol::session::PromptOrigin;
use controlroom_protocol::ui::{TaskStatus, UiRequest, UiSessionCreateParams};
use controlroom_protocol::{Ack, NoParams, RpcError, RpcRequest};
use serde_json::Value;

use super::{Conn, Reply, board, passthrough, people, reply, schedules, state, subscriptions};
use crate::agentd::client::{CallOptions, CallTimeout};
use crate::errors::{internal, not_found, store_error};
use crate::hub::Focus;

pub(super) async fn dispatch(
    conn: &Arc<Conn>,
    request: RpcRequest<Value>,
) -> Result<Reply, RpcError> {
    let RpcRequest { method, params, .. } = request;
    let call = UiRequest::from_parts(&method, params.clone())?;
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

        UiRequest::TasksCreate(p) => reply(board::tasks_create(conn, p)?),
        UiRequest::TasksUpdate(p) => reply(board::tasks_update(conn, p)?),
        UiRequest::TasksMove(p) => reply(board::tasks_move(conn, p)?),
        UiRequest::TasksDelete(p) => reply(board::tasks_delete(conn, p)?),
        UiRequest::TasksLink(p) => reply(board::tasks_link(conn, p.task_id, p.session_id)?),
        UiRequest::TasksUnlink(p) => reply(board::tasks_unlink(conn, p.task_id, p.session_id)?),
        UiRequest::TasksChecklistAdd(p) => reply(board::checklist_add(conn, p)?),
        UiRequest::TasksChecklistUpdate(p) => reply(board::checklist_update(conn, p)?),
        UiRequest::TasksChecklistRemove(p) => reply(board::checklist_remove(conn, p)?),

        UiRequest::ContactGrantsRevoke(p) => reply(people::contact_grants_revoke(conn, p)?),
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

        UiRequest::DoctorReportMethod(_) => reply(doctor(conn).await?),

        // Everything else is in the pass-through table (checked above).
        other => Err(internal(format!("{} is not dispatched", other.method()))),
    }
}

/// `session.create`: the agent daemon creates the session with its first prompt (atomically,
/// under the `op_id`), then the controller links it to the tasks, moving tasks in `backlog` or
/// `todo` to `doing`. The controller fills in the prompt's origin (this connection's device),
/// replacing whatever a client sent. Links are set-like, so a retry is safe.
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
        .agentd()?
        .call::<SessionCreate>(&create)
        .await
        .map_err(passthrough::agentd_error)?;
    let session = created.session.id;
    for task in &p.task_ids {
        let mut st = hub.lock();
        let repo = hub.repo();
        let tasks = repo.tasks();
        if !tasks.link(*task, session).map_err(store_error)? {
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
    Ok(created)
}

/// `doctor.report`: the agent daemon's checks.
async fn doctor(conn: &Conn) -> Result<DoctorReport, RpcError> {
    let hub = &conn.hub;
    let options = CallOptions {
        timeout: CallTimeout::After(hub.services.tuning.slow_call_timeout),
        ..CallOptions::default()
    };
    hub.agentd()?
        .call_with::<DoctorReportMethod>(&NoParams {}, options)
        .await
        .map_err(passthrough::agentd_error)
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
            "doctor.report",
        ];
        let namespaces = [
            "tasks.",
            "contact_grants.",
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

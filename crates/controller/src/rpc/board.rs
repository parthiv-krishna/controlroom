//! Tasks (`tasks.*`): each user's own board. A task links sessions (of any agents); the user sees
//! and adds links to the sessions of the agents they may use only. Each handler writes the changed
//! columns and emits the result to the state feed under the hub lock, so the feed order matches
//! the store's.

use controlroom_protocol::error::Resource;
use controlroom_protocol::ids::{SessionId, TaskId};
use controlroom_protocol::ui::{
    ChecklistAddParams, ChecklistRemoveParams, ChecklistUpdateParams, Priority, Task, TaskLink,
    TaskRef, TaskStatus, TasksCreateParams, TasksMoveParams, TasksUpdateParams,
};
use controlroom_protocol::{Ack, RpcError};

use super::Conn;
use crate::errors::{invalid_params, not_found, store_error};
use crate::store::{NewTask, StoreResult, Tasks};

fn finite(order: f64) -> Result<f64, RpcError> {
    if order.is_finite() {
        Ok(order)
    } else {
        Err(invalid_params("order must be a finite number"))
    }
}

/// Applies a task write, then re-reads and emits the task, all under the hub lock;
/// `not_found` if the write found no task.
fn edit_task(
    conn: &Conn,
    id: TaskId,
    write: impl FnOnce(&Tasks<'_>) -> StoreResult<bool>,
) -> Result<Task, RpcError> {
    let mut st = conn.hub.lock();
    let repo = conn.hub.repo();
    if !write(&repo.tasks()).map_err(store_error)? {
        return Err(not_found(Resource::Task, id));
    }
    let task = conn.hub.task(id)?;
    conn.hub.emit_task(&mut st, &task);
    Ok(st.shown_task(task))
}

pub(super) fn tasks_create(conn: &Conn, p: TasksCreateParams) -> Result<Task, RpcError> {
    let links = p
        .links
        .into_iter()
        .map(|session| link_of(conn, session))
        .collect::<Result<_, _>>()?;
    let task = NewTask {
        title: p.title,
        status: p.status.unwrap_or(TaskStatus::Backlog),
        order: p.order.map(finite).transpose()?,
        priority: p.priority.unwrap_or(Priority::P2),
        notes: p.notes,
        checklist: p.checklist,
        links,
    };
    let mut st = conn.hub.lock();
    let task = conn.hub.repo().tasks().insert(task).map_err(store_error)?;
    conn.hub.emit_task(&mut st, &task);
    Ok(st.shown_task(task))
}

pub(super) fn tasks_update(conn: &Conn, p: TasksUpdateParams) -> Result<Task, RpcError> {
    edit_task(conn, p.task_id, |tasks| {
        tasks.update(
            p.task_id,
            p.title.as_deref(),
            p.priority,
            p.notes.as_deref(),
        )
    })
}

pub(super) fn tasks_move(conn: &Conn, p: TasksMoveParams) -> Result<Task, RpcError> {
    let order = finite(p.order)?;
    edit_task(conn, p.task_id, |tasks| {
        tasks.move_to(p.task_id, p.status, order)
    })
}

pub(super) fn tasks_delete(conn: &Conn, p: TaskRef) -> Result<Ack, RpcError> {
    let mut st = conn.hub.lock();
    if !conn
        .hub
        .repo()
        .tasks()
        .delete(p.task_id)
        .map_err(store_error)?
    {
        return Err(not_found(Resource::Task, p.task_id));
    }
    conn.hub.emit_task_removed(&mut st, p.task_id);
    Ok(Ack {})
}

/// A link to `session` with its agent; `unknown_session` when no agent the user may use has it.
fn link_of(conn: &Conn, session: SessionId) -> Result<TaskLink, RpcError> {
    Ok(TaskLink {
        agent: conn.hub.session_agent(session)?,
        session_id: session,
    })
}

/// Links a session an agent has; the link stays when the session is deleted.
pub(super) fn tasks_link(conn: &Conn, task: TaskId, session: SessionId) -> Result<Task, RpcError> {
    let link = link_of(conn, session)?;
    edit_task(conn, task, |tasks| tasks.link(task, &link))
}

pub(super) fn tasks_unlink(
    conn: &Conn,
    task: TaskId,
    session: SessionId,
) -> Result<Task, RpcError> {
    edit_task(conn, task, |tasks| tasks.unlink(task, session))
}

pub(super) fn checklist_add(conn: &Conn, p: ChecklistAddParams) -> Result<Task, RpcError> {
    edit_task(conn, p.task_id, |tasks| {
        tasks.checklist_add(p.task_id, &p.text, p.index)
    })
}

pub(super) fn checklist_update(conn: &Conn, p: ChecklistUpdateParams) -> Result<Task, RpcError> {
    conn.hub.task(p.task_id)?;
    edit_task(conn, p.task_id, |tasks| {
        tasks.checklist_update(p.task_id, p.item_id, p.text.as_deref(), p.done)
    })
    .map_err(|_| not_found(Resource::ChecklistItem, p.item_id))
}

pub(super) fn checklist_remove(conn: &Conn, p: ChecklistRemoveParams) -> Result<Task, RpcError> {
    conn.hub.task(p.task_id)?;
    edit_task(conn, p.task_id, |tasks| {
        tasks.checklist_remove(p.task_id, p.item_id)
    })
    .map_err(|_| not_found(Resource::ChecklistItem, p.item_id))
}

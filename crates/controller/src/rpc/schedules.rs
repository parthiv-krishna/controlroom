//! Schedules (`schedules.*`, spec §8.1). A schedule is its agent's: every user who may use the
//! agent sees and changes it, and it records who created it. Edits validate the spec and time
//! zone and reset the timing when the spec, zone or `enabled` changes; the scheduler
//! (`crate::schedules`) fires them at the daemon of the session's agent (fixed when the
//! schedule is created). A schedule can't be enabled on a session that is known to be closed.
//! Changes are logged with the user and the device.
//!
//! Every write happens under the fleet lock, like the scheduler's, so edits and the scheduler
//! never interleave, and every member's feed gets them in the store's order.

use controlroom_protocol::agentd::IfBusy;
use controlroom_protocol::error::Resource;
use controlroom_protocol::ids::SessionId;
use controlroom_protocol::session::SessionState;
use controlroom_protocol::ui::{
    MissedPolicy, Schedule, ScheduleRef, ScheduleSpec, SchedulesUpdateParams,
};
use controlroom_protocol::{Ack, RpcError};

use super::Conn;
use super::passthrough::device;
use crate::errors::{invalid_params, not_found, store_error};
use crate::fleet::FleetState;
use crate::schedules::{Recurrence, run_now as fire_now};
use crate::store::{NewSchedule, Timing};

/// A schedule to create.
pub(super) struct Create {
    pub session_id: SessionId,
    pub name: String,
    pub spec: ScheduleSpec,
    pub timezone: String,
    pub message: String,
    pub enabled: Option<bool>,
    pub if_busy: Option<IfBusy>,
    pub missed: Option<MissedPolicy>,
}

fn recurrence(spec: &ScheduleSpec, tz: &str) -> Result<Recurrence, RpcError> {
    Recurrence::new(spec, tz).map_err(|e| invalid_params(e.to_string()))
}

fn check_text(name: &str, message: &str) -> Result<(), RpcError> {
    if name.trim().is_empty() {
        return Err(invalid_params("the schedule needs a name"));
    }
    if message.trim().is_empty() {
        return Err(invalid_params("the schedule needs a message"));
    }
    Ok(())
}

/// Refuses enabling a schedule on a closed session (closing disables them).
fn check_open(st: &FleetState, session: SessionId) -> Result<(), RpcError> {
    let state = st.sessions.get(session).map(|s| s.summary.state);
    if state == Some(SessionState::Closed) {
        return Err(invalid_params(
            "the session is closed; reopen it to enable its schedules",
        ));
    }
    Ok(())
}

/// Logs a schedule change with who made it.
fn log(conn: &Conn, schedule: &Schedule, what: &str) {
    tracing::info!(
        schedule = %schedule.id, agent = %schedule.agent, name = %schedule.name,
        user = %conn.principal.user(), device = %device(conn), "{what}"
    );
}

pub(super) fn create(conn: &Conn, p: Create) -> Result<Schedule, RpcError> {
    let r = recurrence(&p.spec, &p.timezone)?;
    check_text(&p.name, &p.message)?;
    let agent = conn.hub.session_agent(p.session_id)?;
    let enabled = p.enabled.unwrap_or(true);
    let fleet = &conn.hub.fleet;
    let now = conn.hub.services.tuning.clock.now();
    let schedule = {
        let st = fleet.lock();
        if enabled {
            check_open(&st, p.session_id)?;
        }
        let schedule = conn
            .hub
            .services
            .store
            .schedules()
            .insert(NewSchedule {
                agent,
                session_id: p.session_id,
                name: p.name,
                spec: p.spec,
                timezone: p.timezone,
                message: p.message,
                enabled,
                if_busy: p.if_busy.unwrap_or_default(),
                missed: p.missed.unwrap_or_default(),
                next_run: if enabled { r.first_after(now) } else { None },
                created_by: conn.principal.subject.clone(),
            })
            .map_err(store_error)?;
        st.emit_schedule(&schedule);
        schedule
    };
    log(conn, &schedule, "schedule created");
    fleet.scheduler.wake();
    Ok(schedule)
}

pub(super) fn update(conn: &Conn, p: SchedulesUpdateParams) -> Result<Schedule, RpcError> {
    let fleet = &conn.hub.fleet;
    let now = conn.hub.services.tuning.clock.now();
    let schedule = {
        let st = fleet.lock();
        let old = conn.hub.schedule(p.schedule_id)?;
        let spec = p.spec.as_ref().unwrap_or(&old.spec);
        let timezone = p.timezone.as_deref().unwrap_or(&old.timezone);
        let r = recurrence(spec, timezone)?;
        check_text(
            p.name.as_deref().unwrap_or(&old.name),
            p.message.as_deref().unwrap_or(&old.message),
        )?;
        let enabled = p.enabled.unwrap_or(old.enabled);
        if enabled && !old.enabled {
            check_open(&st, old.session_id)?;
        }
        let retimed = *spec != old.spec || timezone != old.timezone || enabled != old.enabled;
        let timing = retimed.then(|| Timing {
            next_run: if enabled { r.first_after(now) } else { None },
            pending_run: None,
        });
        let schedules = conn.hub.services.store.schedules();
        if !schedules.update(&p, timing).map_err(store_error)? {
            return Err(not_found(Resource::Schedule, p.schedule_id));
        }
        let schedule = schedules
            .get(p.schedule_id)
            .map_err(store_error)?
            .ok_or_else(|| not_found(Resource::Schedule, p.schedule_id))?;
        st.emit_schedule(&schedule);
        schedule
    };
    log(conn, &schedule, "schedule changed");
    fleet.scheduler.wake();
    Ok(schedule)
}

pub(super) fn delete(conn: &Conn, p: ScheduleRef) -> Result<Ack, RpcError> {
    let st = conn.hub.fleet.lock();
    let schedule = conn.hub.schedule(p.schedule_id)?;
    if !conn
        .hub
        .services
        .store
        .schedules()
        .delete(p.schedule_id)
        .map_err(store_error)?
    {
        return Err(not_found(Resource::Schedule, p.schedule_id));
    }
    st.emit_schedule_removed(&schedule.agent, p.schedule_id);
    log(conn, &schedule, "schedule deleted");
    Ok(Ack {})
}

/// Sends the message now and records the outcome; an unreachable agent daemon is an error.
pub(super) async fn run_now(conn: &Conn, p: ScheduleRef) -> Result<Schedule, RpcError> {
    let schedule = conn.hub.schedule(p.schedule_id)?;
    log(conn, &schedule, "schedule run now");
    fire_now(&conn.hub.fleet, p.schedule_id).await
}

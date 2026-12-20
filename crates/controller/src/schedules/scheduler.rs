//! The scheduler task (one, the fleet's: a schedule is its agent's).
//!
//! Each pass re-reads every enabled schedule under the fleet lock (so it never races an edit),
//! applies [`plan::step`], records misses, claims due times, and starts a delivery for each
//! pending due time that isn't being delivered or waiting to retry. Deliveries run
//! concurrently, so a slow delivery never holds up another schedule. A delivery that can't
//! reach the schedule's agent is retried when an agent connects, or after
//! [`Tuning::schedule_retry`](crate::Tuning), until the due time's deadline.
//!
//! Passes run when a time is due, when a schedule changes ([`Scheduler::wake`]), when a
//! delivery ends, and on bus events that matter: an agent's daemon connecting, a session
//! closing or being removed. The first pass after a start applies each schedule's `missed`
//! policy to the due times that passed while the controller was down.
//!
//! Schedules of a closed or removed session are disabled.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

use controlroom_protocol::error::Resource;
use controlroom_protocol::ids::ScheduleId;
use controlroom_protocol::session::SessionState;
use controlroom_protocol::ui::{Schedule, ScheduleRun};
use controlroom_protocol::{RpcError, UnixMillis};
use tokio::sync::{Notify, broadcast};
use tokio::task::{JoinHandle, JoinSet};

use super::deliver::{Delivered, deliver};
use super::plan;
use super::recurrence::Recurrence;
use super::runs;
use crate::errors::{not_found, store_error};
use crate::fleet::{Fleet, FleetState};
use crate::hub::BusEvent;
use crate::store::Timing;

/// The handle the fleet keeps: wakes and stops the task.
#[derive(Default)]
pub(crate) struct Scheduler {
    wake: Arc<Notify>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Scheduler {
    /// Starts the task.
    pub(crate) fn start(&self, fleet: &Arc<Fleet>) {
        let task = Task {
            fleet: Arc::downgrade(fleet),
            wake: self.wake.clone(),
            in_flight: HashSet::new(),
            retry_at: HashMap::new(),
            notes: HashMap::new(),
            attempts: JoinSet::new(),
            connects: 0,
        };
        let bus = fleet.subscribe_bus();
        let handle = tokio::spawn(task.run(bus));
        *self.lock() = Some(handle);
    }

    /// Runs a pass soon (a schedule was created or changed).
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }

    /// Stops the task and its deliveries.
    pub(crate) async fn stop(&self) {
        let task = self.lock().take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<JoinHandle<()>>> {
        self.task.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// A finished delivery.
struct Attempt {
    id: ScheduleId,
    at: UnixMillis,
    result: Delivered,
    /// [`Task::connects`] when the delivery started.
    connects: u64,
}

struct Task {
    fleet: Weak<Fleet>,
    wake: Arc<Notify>,
    /// Schedules with a delivery running.
    in_flight: HashSet<ScheduleId>,
    /// After a failed delivery: retry at this time, or when an agent daemon connects.
    retry_at: HashMap<ScheduleId, UnixMillis>,
    /// Notes for claimed due times, added to their run entry.
    notes: HashMap<(ScheduleId, UnixMillis), String>,
    attempts: JoinSet<Attempt>,
    /// How often an agent daemon connected. A delivery that fails after a connect that
    /// happened while it ran retries at once: that connect's retry already passed it by.
    connects: u64,
}

impl Task {
    async fn run(mut self, mut bus: broadcast::Receiver<BusEvent>) {
        let Some(clock) = self
            .fleet
            .upgrade()
            .map(|h| h.services.tuning.clock.clone())
        else {
            return;
        };
        let mut first = true;
        let mut dirty = true;
        let mut wake_at = None;
        loop {
            if dirty {
                let Some(fleet) = self.fleet.upgrade() else {
                    return;
                };
                wake_at = self.pass(&fleet, clock.now(), first);
                first = false;
                dirty = false;
            }
            let sleep = async {
                match wake_at {
                    Some(at) => clock.sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = sleep => dirty = true,
                () = self.wake.notified() => dirty = true,
                Some(done) = self.attempts.join_next(), if !self.attempts.is_empty() => {
                    if let (Ok(attempt), Some(fleet)) = (done, self.fleet.upgrade()) {
                        self.finish(&fleet, attempt, clock.now());
                    }
                    dirty = true;
                }
                event = bus.recv() => match event {
                    Ok(event) => dirty |= self.on_bus(event),
                    Err(broadcast::error::RecvError::Lagged(_)) => dirty = true,
                    Err(broadcast::error::RecvError::Closed) => return,
                },
            }
        }
    }

    /// Whether a bus event needs a pass.
    fn on_bus(&mut self, event: BusEvent) -> bool {
        match event {
            BusEvent::Agent { connected: true } => {
                self.connects += 1;
                self.retry_at.clear();
                true
            }
            BusEvent::Session { current, .. } => current.state == SessionState::Closed,
            BusEvent::SessionRemoved { session_id } => {
                if let Some(fleet) = self.fleet.upgrade() {
                    let ids = fleet
                        .services
                        .store
                        .schedules()
                        .enabled_for_session(session_id);
                    match ids {
                        Ok(ids) => ids.into_iter().for_each(|id| disable(&fleet, id)),
                        Err(e) => tracing::warn!(error = %e, "reading schedules"),
                    }
                }
                false
            }
            BusEvent::Agent { connected: false } | BusEvent::PresenceChanged => false,
        }
    }

    /// One pass; returns when the next one is due.
    fn pass(&mut self, fleet: &Arc<Fleet>, now: UnixMillis, first: bool) -> Option<UnixMillis> {
        let schedules = match fleet.services.store.schedules().list() {
            Ok(list) => list,
            Err(e) => {
                tracing::warn!(error = %e, "reading schedules");
                return Some(retry_time(fleet, now));
            }
        };
        let mut wake_at: Option<UnixMillis> = None;
        let mut soonest = |t: Option<UnixMillis>| {
            if let Some(t) = t {
                wake_at = Some(wake_at.map_or(t, |w| w.min(t)));
            }
        };
        for s in schedules {
            if !s.enabled || self.in_flight.contains(&s.id) {
                continue;
            }
            let Some(s) = self.advance(fleet, s.id, now, first) else {
                continue;
            };
            soonest(s.next_run);
            let Some(at) = s.pending_run else {
                continue;
            };
            match self.retry_at.get(&s.id) {
                Some(retry) if *retry > now => soonest(Some(*retry)),
                _ => self.start_delivery(fleet, s, at),
            }
        }
        wake_at
    }

    /// Re-reads a schedule under the fleet lock and applies the plan; returns it, unless it is
    /// no longer enabled.
    fn advance(
        &mut self,
        fleet: &Fleet,
        id: ScheduleId,
        now: UnixMillis,
        first: bool,
    ) -> Option<Schedule> {
        let mut st = fleet.lock();
        let schedules = fleet.services.store.schedules();
        let s = schedules.get(id).ok().flatten()?;
        if !s.enabled {
            return None;
        }
        if gone(&st, &s) {
            disable_locked(fleet, &mut st, id);
            return None;
        }
        // A spec stored by another build may not parse here: it never fires.
        let r = Recurrence::new(&s.spec, &s.timezone).ok()?;
        let Some(step) = plan::step(
            &r,
            s.next_run,
            s.pending_run,
            now,
            first.then_some(s.missed),
        ) else {
            return Some(s);
        };
        if let Some((at, Some(note))) = &step.claim {
            self.notes.insert((id, *at), note.clone());
        }
        self.retry_at.remove(&id);
        let timing = Timing {
            next_run: step.next_run,
            pending_run: step.pending_run,
        };
        match schedules.advance(id, &step.missed, timing) {
            Ok(Some(s)) => {
                st.emit_schedule(&s);
                Some(s)
            }
            Ok(None) => None,
            Err(e) => {
                tracing::warn!(error = %e, "advancing a schedule");
                None
            }
        }
    }

    fn start_delivery(&mut self, fleet: &Arc<Fleet>, s: Schedule, at: UnixMillis) {
        self.in_flight.insert(s.id);
        let fleet = fleet.clone();
        let connects = self.connects;
        self.attempts.spawn(async move {
            let result = deliver(&fleet, &s, at).await;
            Attempt {
                id: s.id,
                at,
                result,
                connects,
            }
        });
    }

    fn finish(&mut self, fleet: &Fleet, attempt: Attempt, now: UnixMillis) {
        let Attempt {
            id,
            at,
            result,
            connects,
        } = attempt;
        self.in_flight.remove(&id);
        match result {
            Delivered::Retry(e) if connects != self.connects => {
                tracing::debug!(schedule = %id, error = %e.message, "schedule delivery failed across a reconnect; retrying now");
                self.retry_at.remove(&id);
            }
            Delivered::Retry(e) => {
                tracing::debug!(schedule = %id, error = %e.message, "schedule delivery will be retried");
                self.retry_at.insert(id, retry_time(fleet, now));
            }
            Delivered::Done {
                outcome,
                detail,
                disable: off,
            } => {
                self.retry_at.remove(&id);
                let note = self.notes.remove(&(id, at));
                let detail = match (note, detail) {
                    (Some(n), Some(d)) => Some(format!("{n}; {d}")),
                    (n, d) => n.or(d),
                };
                record(fleet, id, runs::run(at, outcome, detail), Some(at));
                if off {
                    disable(fleet, id);
                }
            }
        }
    }
}

fn retry_time(fleet: &Fleet, now: UnixMillis) -> UnixMillis {
    let retry = i64::try_from(fleet.services.tuning.schedule_retry.as_millis()).unwrap_or(i64::MAX);
    UnixMillis(now.0.saturating_add(retry))
}

/// The schedule's session is closed.
fn gone(st: &FleetState, s: &Schedule) -> bool {
    st.sessions
        .get(s.session_id)
        .is_some_and(|e| e.summary.state == SessionState::Closed)
}

fn disable(fleet: &Fleet, id: ScheduleId) {
    let mut st = fleet.lock();
    disable_locked(fleet, &mut st, id);
}

fn disable_locked(fleet: &Fleet, st: &mut FleetState, id: ScheduleId) {
    match fleet.services.store.schedules().disable(id) {
        Ok(Some(schedule)) => st.emit_schedule(&schedule),
        Ok(None) => {}
        Err(e) => tracing::warn!(error = %e, "disabling a schedule"),
    }
}

/// Records a run and emits the schedule; returns it.
fn record(
    fleet: &Fleet,
    id: ScheduleId,
    run: ScheduleRun,
    resolves: Option<UnixMillis>,
) -> Option<Schedule> {
    let st = fleet.lock();
    match fleet.services.store.schedules().record(id, run, resolves) {
        Ok(Some(schedule)) => {
            st.emit_schedule(&schedule);
            Some(schedule)
        }
        Ok(None) => None,
        Err(e) => {
            tracing::warn!(error = %e, "recording a schedule run");
            None
        }
    }
}

/// `schedules.run_now`: delivers the message now (same busy rule), as due time "now". An
/// unreachable agent daemon is an error and records nothing.
pub(crate) async fn run_now(fleet: &Arc<Fleet>, id: ScheduleId) -> Result<Schedule, RpcError> {
    let schedule = fleet
        .services
        .store
        .schedules()
        .get(id)
        .map_err(store_error)?
        .ok_or_else(|| not_found(Resource::Schedule, id))?;
    let at = fleet.services.tuning.clock.now();
    match deliver(fleet, &schedule, at).await {
        Delivered::Retry(e) => Err(e),
        Delivered::Done {
            outcome,
            detail,
            disable: off,
        } => {
            let detail = Some(detail.map_or("run now".to_owned(), |d| format!("run now; {d}")));
            record(fleet, id, runs::run(at, outcome, detail), None);
            if off {
                disable(fleet, id);
            }
            fleet
                .services
                .store
                .schedules()
                .get(id)
                .map_err(store_error)?
                .ok_or_else(|| not_found(Resource::Schedule, id))
        }
    }
}

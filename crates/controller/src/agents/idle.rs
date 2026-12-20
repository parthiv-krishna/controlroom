//! The idle policy (spec §12, "Idle stop"): an agent idle for its `idle_stop_s` (declared
//! in Nix, `idleStop`) is stopped to free its memory: it sleeps, and anything
//! addressed to it starts it again (`crate::fleet::Fleet::agent_ready`).
//!
//! **Idle** means its feed is in sync with its daemon (so the controller sees its sessions as
//! they are) and nothing of it runs or is about to:
//!
//! - no session is starting, working or waiting on a blocking request, and none has anything
//!   queued;
//! - no terminal stream is open into its VM, and its daemon lists no terminal (a shell lives on
//!   without a browser attached; asked right before the stop, a failed answer counts as one);
//! - no schedule of it is due within [`SCHEDULE_LEAD`] (or its idle window, if shorter; a
//!   pending or retried due time counts as due now), so it isn't stopped right before a
//!   schedule fires. A schedule due later wakes it when due.
//!
//! (Background jobs would count too; agents have none.) The idle window starts over whenever
//! the agent isn't idle at a look, gets a call, or a session of it changes, so a short run
//! between two looks counts. Idle time is measured on the controller's wall clock
//! ([`crate::Tuning::clock`]).

use std::sync::Arc;
use std::time::Duration;

use controlroom_protocol::agentd::methods::TerminalListMethod;
use controlroom_protocol::ids::AgentId;
use controlroom_protocol::session::SessionSummary;
use controlroom_protocol::ui::Schedule;
use controlroom_protocol::{NoParams, UnixMillis};

use super::{Verb, upgrade};
use crate::agentd::client::{CallOptions, CallTimeout};
use crate::fleet::{Fleet, FleetState, Rest};

/// How long before a schedule's due time its agent isn't stopped: about a cold boot, since the
/// due time wakes it anyway.
const SCHEDULE_LEAD: Duration = Duration::from_secs(120);

/// How long the idle stop waits for an agent's daemon to list its terminals.
const LIST_TERMINALS: Duration = Duration::from_secs(5);

/// The earliest due time of `agent`'s enabled schedules (a pending one is due now).
fn next_due(schedules: &[Schedule], agent: &AgentId, now: UnixMillis) -> Option<UnixMillis> {
    schedules
        .iter()
        .filter(|s| s.enabled && s.agent == *agent)
        .filter_map(|s| {
            if s.pending_run.is_some() {
                Some(now)
            } else {
                s.next_run
            }
        })
        .min()
}

/// Whether nothing of an agent runs or is about to, for an idle window of `window` (see the
/// module doc).
fn quiet<'a>(
    synced: bool,
    sessions: impl Iterator<Item = &'a SessionSummary>,
    terminal_streams: usize,
    next_due: Option<UnixMillis>,
    now: UnixMillis,
    window: Duration,
) -> bool {
    let lead = i64::try_from(window.min(SCHEDULE_LEAD).as_millis()).unwrap_or(i64::MAX);
    synced
        && terminal_streams == 0
        && next_due.is_none_or(|at| at.0 > now.0.saturating_add(lead))
        && upgrade::safe_point(sessions)
}

/// Looks at `name` for the idle policy at `now`: whether it has been idle for its whole idle
/// window, so it must stop. An agent that isn't idle starts its window over.
pub(crate) fn stop_due(
    st: &mut FleetState,
    schedules: &[Schedule],
    name: &AgentId,
    now: UnixMillis,
) -> bool {
    let Some(entry) = st.agents.get(name) else {
        return false;
    };
    let Some(window) = entry.manifest.idle_stop_s.filter(|s| *s > 0) else {
        return false;
    };
    let window = Duration::from_secs(u64::from(window));
    if entry.rest != Rest::Awake || entry.client.is_none() {
        return false;
    }
    let idle = quiet(
        entry.feed_synced,
        st.sessions.of_agent(name),
        st.terminal_streams_of(name),
        next_due(schedules, name, now),
        now,
        window,
    );
    let Some(entry) = st.agents.get_mut(name) else {
        return false;
    };
    if !idle {
        entry.last_active = now;
        return false;
    }
    now.0.saturating_sub(entry.last_active.0)
        >= i64::try_from(window.as_millis()).unwrap_or(i64::MAX)
}

/// Stops `name` if it is still due (looked at again under its lifecycle lock, so no wake or user
/// action runs meanwhile) and its daemon lists no terminal: it is marked asleep, its daemon
/// connection is dropped (its link doesn't dial a sleeping agent), and its VM unit is stopped.
/// A terminal (or no answer) starts its idle window over. A stop `systemctl` refuses leaves it
/// awake, with its window started over; then this returns true: its link must dial it again.
pub(crate) async fn stop(fleet: &Arc<Fleet>, name: &AgentId) -> bool {
    let Some(systemctl) = &fleet.services.systemctl else {
        return false;
    };
    let Some((unit, lock, window)) = fleet.lock().agents.get(name).map(|a| {
        (
            a.manifest.vm_unit.clone(),
            a.lifecycle_lock.clone(),
            a.manifest.idle_stop_s,
        )
    }) else {
        return false;
    };
    // A lifecycle action runs: the next look decides again.
    let Ok(_turn) = lock.try_lock() else {
        return false;
    };
    if has_terminals(fleet, name).await {
        restart_window(fleet, name);
        return false;
    }
    let now = fleet.services.tuning.clock.now();
    let schedules = fleet.services.store.schedules().list().unwrap_or_else(|e| {
        tracing::warn!(error = %e, "reading the schedules");
        Vec::new()
    });
    {
        let mut st = fleet.lock();
        if !stop_due(&mut st, &schedules, name, now) {
            return false;
        }
        st.set_rest(&fleet.services.store, name, Rest::Asleep, now);
        st.drop_connection(name);
    }
    tracing::info!(agent = %name, idle_s = window.unwrap_or_default(), "stopping the agent: it is idle");
    if let Err(e) = systemctl.act(Verb::Stop, &unit).await {
        tracing::warn!(agent = %name, "stopping the idle agent: {e}");
        fleet
            .lock()
            .set_rest(&fleet.services.store, name, Rest::Awake, now);
        restart_window(fleet, name);
        return true;
    }
    false
}

/// Whether `name`'s daemon lists a terminal, or can't say.
async fn has_terminals(fleet: &Fleet, name: &AgentId) -> bool {
    let Ok(client) = fleet.agent_client(name) else {
        return true;
    };
    let options = CallOptions {
        timeout: CallTimeout::After(LIST_TERMINALS),
        ..CallOptions::default()
    };
    match client
        .call_with::<TerminalListMethod>(&NoParams {}, options)
        .await
    {
        Ok(list) => !list.terminals.is_empty(),
        Err(e) => {
            tracing::warn!(agent = %name, "listing the terminals before an idle stop: {e}");
            true
        }
    }
}

/// Starts `name`'s idle window over, now.
fn restart_window(fleet: &Fleet, name: &AgentId) {
    let now = fleet.services.tuning.clock.now();
    if let Some(entry) = fleet.lock().agents.get_mut(name) {
        entry.last_active = now;
    }
}

#[cfg(test)]
mod tests {
    use controlroom_protocol::agentd::IfBusy;
    use controlroom_protocol::ids::{ScheduleId, SessionId};
    use controlroom_protocol::session::SessionState;
    use controlroom_protocol::ui::{MissedPolicy, ScheduleSpec};

    use super::*;
    use crate::attention::tests::summary;

    const MIN: Duration = Duration::from_secs(60);

    fn schedule(agent: &str, next_run: i64) -> Schedule {
        Schedule {
            id: ScheduleId::generate(),
            agent: AgentId::new(agent),
            session_id: SessionId::generate(),
            name: "inbox".into(),
            spec: ScheduleSpec::Interval { every_s: 3600 },
            timezone: "UTC".into(),
            message: "check".into(),
            enabled: true,
            if_busy: IfBusy::Queue,
            missed: MissedPolicy::Skip,
            next_run: Some(UnixMillis(next_run)),
            pending_run: None,
            recent_runs: Vec::new(),
            created_at: UnixMillis(0),
            created_by: "alice".into(),
        }
    }

    #[test]
    fn an_idle_agent_has_a_synced_feed_and_nothing_running_or_about_to() {
        let now = UnixMillis(10 * 60_000);
        let idle = summary();
        let quiet_with = |synced, sessions: &[&SessionSummary], streams, due| {
            quiet(synced, sessions.iter().copied(), streams, due, now, MIN)
        };
        assert!(quiet_with(true, &[&idle], 0, None));
        assert!(!quiet_with(false, &[&idle], 0, None), "a feed not in sync");
        for state in [
            SessionState::Starting,
            SessionState::Working,
            SessionState::AwaitingPermission,
            SessionState::AwaitingInput,
        ] {
            let mut busy = summary();
            busy.state = state;
            assert!(!quiet_with(true, &[&idle, &busy], 0, None), "{state:?}");
        }
        let mut queued = summary();
        queued.queue.len = 1;
        assert!(!quiet_with(true, &[&queued], 0, None), "something queued");
        assert!(!quiet_with(true, &[&idle], 1, None), "a terminal stream");
        let due = |ms: i64| Some(UnixMillis(now.0 + ms));
        assert!(
            !quiet_with(true, &[&idle], 0, due(60_000)),
            "a schedule within the window"
        );
        assert!(quiet_with(true, &[&idle], 0, due(60_001)), "one after it");
    }

    #[test]
    fn only_a_schedule_due_within_the_lead_time_keeps_an_agent_awake() {
        // An hourly schedule that last ran at :05, seen at :35 by a 30-minute window.
        let now = UnixMillis(35 * 60_000);
        let quiet_due = |at: i64| {
            let idle = summary();
            quiet(
                true,
                [&idle].into_iter(),
                0,
                Some(UnixMillis(at)),
                now,
                30 * MIN,
            )
        };
        assert!(quiet_due(65 * 60_000), "due at the next :05");
        assert!(quiet_due(now.0 + 120_001), "due after the lead time");
        assert!(!quiet_due(now.0 + 120_000), "due within the lead time");
    }

    #[test]
    fn a_schedules_next_due_time_is_its_agents_and_a_pending_one_is_due_now() {
        let now = UnixMillis(1_000);
        let alpha = AgentId::new("agent-alpha");
        let mut off = schedule("agent-alpha", 2_000);
        off.enabled = false;
        let schedules = [
            schedule("agent-beta", 3_000),
            off,
            schedule("agent-alpha", 9_000),
        ];
        assert_eq!(next_due(&schedules, &alpha, now), Some(UnixMillis(9_000)));
        let mut pending = schedule("agent-alpha", 99_000);
        pending.pending_run = Some(UnixMillis(500));
        assert_eq!(next_due(&[pending], &alpha, now), Some(now));
        assert_eq!(next_due(&[], &alpha, now), None);
    }
}

//! The idle policy (spec §12, "Idle stop"; R17): an agent idle for its `idle_stop_s` (declared
//! in Nix, `idleStop`) is stopped to free its memory, and recorded as asleep; anything
//! addressed to it starts it again (`crate::Hub::agent_ready`).
//!
//! **Idle** means its feed is in sync with its daemon (so the controller sees its sessions as
//! they are) and nothing of it runs or is about to:
//!
//! - no session is starting, working or waiting on a blocking request, and none has anything
//!   queued;
//! - no terminal stream is open into its VM;
//! - no schedule of it is due before the idle window would end again (a pending or retried
//!   due time counts as due now), so it isn't stopped right before a schedule fires.
//!
//! (Background jobs would count too; agents have none.) The idle window starts over whenever
//! the agent isn't idle at a look, gets a call, or a session of it changes, so a short run
//! between two looks counts. Idle time is measured on the controller's wall clock
//! ([`crate::Tuning::clock`]).

use std::sync::Arc;
use std::time::Duration;

use controlroom_protocol::UnixMillis;
use controlroom_protocol::ids::AgentId;
use controlroom_protocol::session::SessionSummary;
use controlroom_protocol::ui::Schedule;

use super::{Verb, upgrade};
use crate::hub::{Hub, HubState, Rest};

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

/// Whether nothing of an agent runs or is about to within `window` (see the module doc).
fn quiet<'a>(
    synced: bool,
    sessions: impl Iterator<Item = &'a SessionSummary>,
    terminal_streams: usize,
    next_due: Option<UnixMillis>,
    now: UnixMillis,
    window: Duration,
) -> bool {
    let window = i64::try_from(window.as_millis()).unwrap_or(i64::MAX);
    synced
        && terminal_streams == 0
        && next_due.is_none_or(|at| at.0 > now.0.saturating_add(window))
        && upgrade::safe_point(sessions)
}

/// Looks at `name` for the idle policy at `now`: whether it has been idle for its whole idle
/// window, so it must stop. An agent that isn't idle starts its window over.
pub(crate) fn stop_due(
    st: &mut HubState,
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
/// action runs meanwhile): it is recorded as asleep, its daemon connection is dropped (its link
/// doesn't dial a sleeping agent), and its VM unit is stopped. A stop `systemctl` refuses leaves
/// it awake.
pub(crate) async fn stop(hub: &Arc<Hub>, name: &AgentId) {
    let Some(systemctl) = &hub.services.systemctl else {
        return;
    };
    let Some((unit, lock, window)) = hub.lock().agents.get(name).map(|a| {
        (
            a.manifest.vm_unit.clone(),
            a.lifecycle_lock.clone(),
            a.manifest.idle_stop_s,
        )
    }) else {
        return;
    };
    // A lifecycle action runs: the next look decides again.
    let Ok(_turn) = lock.try_lock() else { return };
    let now = hub.services.tuning.clock.now();
    let schedules = hub.repo().schedules().list().unwrap_or_else(|e| {
        tracing::warn!(error = %e, "reading the schedules");
        Vec::new()
    });
    {
        let mut st = hub.lock();
        if !stop_due(&mut st, &schedules, name, now) {
            return;
        }
        st.set_rest(&hub.repo(), name, Rest::Asleep, now);
        st.drop_connection(name);
    }
    tracing::info!(agent = %name, idle_s = window.unwrap_or_default(), "stopping the agent: it is idle");
    if let Err(e) = systemctl.act(Verb::Stop, &unit).await {
        tracing::warn!(agent = %name, "stopping the idle agent: {e}");
        hub.lock().set_rest(&hub.repo(), name, Rest::Awake, now);
        hub.agents_wake.notify_one();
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

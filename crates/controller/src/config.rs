//! What the shell configures, and the services the fleet and every hub share.

use std::path::PathBuf;
use std::time::Duration;

use controlroom_protocol::ids::ControllerId;

use crate::agents::Systemctl;
use crate::auth::AuthPolicy;
use crate::limits::Rate;
use crate::notify::PushConfig;
use crate::schedules::Clock;
use crate::store::Store;

/// Everything the shell provides to [`crate::Controller::start`].
pub struct ControllerConfig {
    /// The SQLite client store (created if missing).
    pub store_path: PathBuf,
    /// The server's version, reported in the UI `hello`.
    pub server_version: String,
    /// Who may sign in.
    pub auth: AuthPolicy,
    /// Web Push; `None` disables it.
    pub push: Option<PushConfig>,
    /// The agent manifest (`/etc/controlroom/agents.json` in a deployment): sessions run on its
    /// agents. Read at start and again every [`Tuning::agent_poll`]. `None` runs without agents
    /// (no sessions).
    pub agents_manifest: Option<PathBuf>,
    /// `systemctl`, which starts, stops and restarts the agents' VM units (polkit allows the
    /// controller's user exactly those) and reports their state. `None`: the agents' lifecycle
    /// isn't the controller's (`agent.*` are unsupported, an unreachable agent shows as
    /// starting).
    pub systemctl: Option<PathBuf>,
    /// The accounts service's models API socket (Settings › Models, and what the agent's pi
    /// gets); `None` runs without one.
    pub accounts_socket: Option<PathBuf>,
    /// Timeouts, backoff and limits.
    pub tuning: Tuning,
}

/// Timeouts, backoff and limits; the defaults suit a deployment.
#[derive(Debug, Clone)]
pub struct Tuning {
    /// Reconnect delays after a failed or lost connection.
    pub backoff: Backoff,
    /// The timeout of daemon calls that don't set their own.
    pub call_timeout: Duration,
    /// The timeout of slow daemon calls (`doctor.report`).
    pub slow_call_timeout: Duration,
    /// Requests one UI connection may have running at once; the server stops reading the
    /// connection while at the cap.
    pub max_concurrent_requests: usize,
    /// Outbound messages buffered per UI connection; a client that falls further behind is
    /// closed and catches up after reconnecting.
    pub client_buffer: usize,
    /// How long a login session lasts without use (sliding).
    pub auth_session_ttl: Duration,
    /// The wall clock of the scheduler and the idle policy (the system clock by default; tests
    /// use a manual one).
    pub clock: Clock,
    /// How often an agent's model configuration is pushed again while it is connected (it is
    /// pushed on connect and after Settings › Models changes too; the agent ignores one that
    /// changes nothing).
    pub configure_every: Duration,
    /// How long Settings › Models waits for the agent's catalog (its pi's models and the
    /// accounts' usage) before answering without it.
    pub catalog_timeout: Duration,
    /// How long the scheduler waits before delivering a due schedule again after the agent
    /// daemon couldn't be reached (it also retries as soon as it connects).
    pub schedule_retry: Duration,
    /// How often the manifest, the agents' VM units and their configuration links are looked
    /// at (also right after a lifecycle action).
    pub agent_poll: Duration,
    /// Each agent's sessions feed: summaries applied to the state feed, coalesced per session
    /// beyond it.
    pub feed_rate: Rate,
    /// Each agent's Web Push: pushes sent; beyond it they are dropped.
    pub push_rate: Rate,
    /// Sessions one agent may have; the controller ignores more.
    pub max_sessions_per_agent: usize,
    /// How often an agent's changed session summaries are saved (also when its connection is
    /// lost and at shutdown), for listing them after a restart while it isn't running.
    pub save_summaries_every: Duration,
    /// How long a call to a sleeping agent waits for it to wake before it fails with
    /// `agent_starting`.
    pub wake_deadline: Duration,
    /// Calls one sleeping agent may hold at once; more are refused with `busy`.
    pub max_held_calls: usize,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            backoff: Backoff {
                initial: Duration::from_secs(1),
                max: Duration::from_secs(60),
            },
            call_timeout: Duration::from_secs(30),
            slow_call_timeout: Duration::from_secs(120),
            max_concurrent_requests: 8,
            client_buffer: 4096,
            auth_session_ttl: Duration::from_secs(30 * 24 * 60 * 60),
            clock: Clock::system(),
            schedule_retry: Duration::from_secs(30),
            configure_every: Duration::from_secs(60),
            catalog_timeout: Duration::from_secs(3),
            agent_poll: Duration::from_secs(5),
            feed_rate: Rate {
                burst: 200,
                per_second: 50.0,
            },
            push_rate: Rate {
                burst: 10,
                per_second: 1.0 / 60.0,
            },
            max_sessions_per_agent: 2000,
            save_summaries_every: Duration::from_secs(5),
            wake_deadline: Duration::from_secs(60),
            max_held_calls: 64,
        }
    }
}

/// Exponential backoff: `initial`, doubling up to `max`.
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    /// The first delay.
    pub initial: Duration,
    /// The longest delay.
    pub max: Duration,
}

impl Backoff {
    /// The delay before retry number `attempt` (from 0).
    pub fn delay(&self, attempt: u32) -> Duration {
        self.initial
            .saturating_mul(1u32.checked_shl(attempt.min(31)).unwrap_or(u32::MAX))
            .min(self.max)
    }
}

/// The services the fleet and every hub share.
pub(crate) struct Services {
    pub store: Store,
    pub server_version: String,
    pub controller_id: ControllerId,
    pub auth: AuthPolicy,
    pub push: Option<PushConfig>,
    /// The agent manifest.
    pub agents_manifest: Option<PathBuf>,
    /// The agents' lifecycle, when the controller has it.
    pub systemctl: Option<Systemctl>,
    /// The accounts service, when configured.
    pub accounts: Option<crate::accounts::Accounts>,
    pub tuning: Tuning,
}

impl Services {
    /// The `client_name` in daemon `hello`s.
    pub(crate) fn client_name(&self) -> String {
        format!("controlroom-web {}", self.server_version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_up_to_the_max() {
        let b = Backoff {
            initial: Duration::from_millis(100),
            max: Duration::from_secs(1),
        };
        let delays: Vec<_> = (0..6).map(|a| b.delay(a).as_millis()).collect();
        assert_eq!(delays, [100, 200, 400, 800, 1000, 1000]);
        assert_eq!(b.delay(u32::MAX), Duration::from_secs(1));
    }
}

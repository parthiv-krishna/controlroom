//! `doctor.report`: the agent daemon's environment checks.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agentd::AgentInfo;
use crate::ids::{RemotePath, UnixMillis};

/// The `controlroom-agentd doctor` report, returned by `doctor.report`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DoctorReport {
    /// The daemon version that ran the checks.
    pub daemon_version: String,
    /// The Unix user the daemon runs as, if known.
    pub user: Option<String>,
    /// The `agents.toml` that was read; `null` when absent and defaults apply.
    pub agents_config: Option<RemotePath>,
    /// Set when `agents.toml` exists but could not be used.
    pub agents_config_error: Option<String>,
    /// Per-agent dependency checks.
    pub agents: Vec<AgentInfo>,
    /// When the checks ran.
    pub checked_at: UnixMillis,
}

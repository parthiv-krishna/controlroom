//! Agents as the UI sees them: each declared agent (a microVM) with its state, and the calls
//! addressed to one agent rather than to a session.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agentd::SettingsSetParams;
use crate::ids::AgentId;

/// Whether an agent runs, as the controller sees its VM's unit and its agent daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    /// The VM is stopped. Calls to the agent fail with `agent_stopped` until it is started.
    Stopped,
    /// The VM is starting (or running) and its agent daemon isn't connected yet. Calls to the
    /// agent fail with `timeout`.
    Starting,
    /// The controller is connected to the agent daemon.
    Running,
    /// The VM failed, or its agent daemon can't serve this controller (see `error`). Calls to
    /// the agent fail with `agent_stopped`.
    Failed,
    /// A state this build doesn't know.
    #[serde(other)]
    Unknown,
}

/// A declared agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct Agent {
    /// The agent's name.
    pub name: AgentId,
    /// Whether it runs.
    pub state: AgentState,
    /// The running VM booted an older configuration than the one declared now: the controller
    /// restarts it once no session of it is busy and nothing is queued.
    pub config_changed: bool,
    /// Why it is `failed`.
    pub error: Option<String>,
    /// What its Nix file declares (from the agent manifest).
    pub declaration: AgentDeclaration,
}

/// What an agent's Nix file declares, as far as the UI shows it: no secrets, no upstreams.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentDeclaration {
    /// The VM's memory in MiB.
    pub memory: u32,
    /// The VM's virtual CPUs.
    pub vcpus: u32,
    /// The model accounts it may use (account ids, as in Settings › Models).
    pub accounts: Vec<String>,
    /// Its file routes (forge, declared HTTP APIs, binary caches).
    pub routes: Vec<AgentRoute>,
    /// The hosts a CONNECT may reach (`host[:port]`, `*.domain`).
    pub egress_allow: Vec<String>,
}

/// A file route of an agent's egress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentRoute {
    /// The route's name.
    pub name: String,
    /// The host the guest reaches it at.
    pub host: String,
}

/// Params of the calls addressed to one agent: `agent.start`, `agent.stop`, `agent.restart`,
/// and the agent daemon's `agents.list`, `settings.get` and `doctor.report`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentRef {
    /// The agent.
    pub agent: AgentId,
}

/// Params of the UI `settings.set`: the agent daemon's, for one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UiSettingsSetParams {
    /// The agent.
    pub agent: AgentId,
    /// The agent daemon's params.
    #[serde(flatten)]
    pub settings: SettingsSetParams,
}

//! Agents as the UI sees them: each declared agent (a microVM) with its state, and the calls
//! addressed to one agent rather than to a session.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::accounts::ModelChoice;
use crate::agentd::SettingsSetParams;
use crate::ids::AgentId;

/// Whether an agent runs, as the controller sees its VM's unit and its agent daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    /// The user stopped the VM (`agent.stop`). Calls to the agent fail with `agent_stopped` until
    /// the user starts it.
    Stopped,
    /// The VM doesn't run, and the user didn't stop it: it never started, the host rebooted, or
    /// the idle policy stopped it (the agent was idle for its `idle_stop_s`). A call to the agent
    /// wakes it: the controller starts it and holds the call until it is back.
    Sleeping,
    /// The VM is starting because something was addressed to the sleeping agent, or the user
    /// started it; calls to it are held until it is back (each at most 60 s, then
    /// `agent_starting`).
    Waking,
    /// The VM is starting (or running) and its agent daemon isn't connected yet. Calls to the
    /// agent fail with `timeout`.
    Starting,
    /// The controller is connected to the agent daemon.
    Running,
    /// The VM failed, it didn't wake, or its agent daemon can't serve this controller (see
    /// `error`). Calls to the agent fail with `agent_failed`.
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
    /// After how many idle seconds the controller stops the agent (it sleeps until something
    /// is addressed to it); `None`: never.
    pub idle_stop_s: Option<u32>,
    /// Who may use it.
    pub access: AgentAccess,
}

/// Who may use an agent (`access` in its Nix file): a user whose OIDC subject is in `users` or
/// who is in one of `groups`. Both empty: admins only. A listed agent is its members' only;
/// admins aren't members unless listed. A member may use all of it: its sessions, schedules,
/// terminals, egress log and lifecycle.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentAccess {
    /// OIDC subjects.
    #[serde(default)]
    pub users: Vec<String>,
    /// OIDC groups.
    #[serde(default)]
    pub groups: Vec<String>,
}

impl AgentAccess {
    /// No access list: admins only.
    pub fn is_empty(&self) -> bool {
        self.users.is_empty() && self.groups.is_empty()
    }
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

/// Result of the UI `models.catalog`: the models the caller's agents offer (their pi's catalogs,
/// merged), for a session's model picker. Unlike Settings › Models (`models.list`, admins only)
/// it holds no accounts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct UiModelsCatalog {
    /// The models any of the caller's agents offers.
    pub models: Vec<ModelChoice>,
    /// Why `models` may be incomplete (an agent or its pi couldn't be asked).
    pub models_error: Option<String>,
    /// None of the caller's agents has a catalog yet (each has slept since before it first
    /// ran).
    pub no_catalog: bool,
}

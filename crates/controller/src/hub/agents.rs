//! The declared agents as a hub sees them: each one's manifest entry, the connection to its
//! agent daemon, its VM unit's state and configuration links, what the user or the idle policy
//! did to it ([`Rest`]), and the state the UI shows ([`Agent`]). The agent manager (`crate::agents`) and
//! the links (`crate::agentd`) fill it in.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use controlroom_protocol::UnixMillis;
use controlroom_protocol::agentd::{ModelsCatalog, SessionMarkReadParams};
use controlroom_protocol::ids::{AgentId, SessionId};
use controlroom_protocol::manifest::ManifestAgent;
use controlroom_protocol::ui::{Agent, AgentDeclaration, AgentRoute, AgentState, StateEvent};
use controlroom_protocol::{ErrorData, RpcError};
use tokio::time::Instant;

use super::HubState;
use crate::agentd::client::DaemonClient;
use crate::agents::{ConfigLinks, UnitState, UnitStatus};
use crate::store::OwnerRepo;

/// What the user or the idle policy did to an agent (spec §12, "Idle stop"). An agent whose VM
/// doesn't run sleeps unless the user stopped it: never started, after a host reboot, or stopped
/// by the idle policy, a call to it wakes it. Only `Stopped` is recorded in the store, so a
/// restarted controller still tells the two apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rest {
    /// Nothing: the agent's state is its VM's and its link's (a VM that doesn't run sleeps).
    Awake,
    /// The idle policy stopped it: a call to it wakes it.
    Asleep,
    /// A call or the user started it while it slept: calls are held until its feed is in sync,
    /// and it failed to wake if it isn't back `until`.
    Waking {
        /// When it fails to wake.
        until: Instant,
    },
    /// It failed to wake, and why; until it connects, its VM starts anew or the user acts.
    NotWoken(String),
    /// The user stopped it: nothing but the user starts it (a VM started anyway ends it).
    Stopped,
}

/// One declared agent.
pub(crate) struct AgentEntry {
    /// Its declaration.
    pub manifest: ManifestAgent,
    /// The connection to its agent daemon, while it is up.
    pub client: Option<DaemonClient>,
    /// Whether its sessions feed caught up with its daemon on this connection: until then the
    /// hub's copy of its sessions may be old (saved, or from before a reconnect).
    pub feed_synced: bool,
    /// Why its sessions feed can't be taken, until it syncs.
    pub feed_error: Option<String>,
    /// Serializes session subscription changes on its daemon.
    pub subscription_lock: Arc<tokio::sync::Mutex<()>>,
    /// Its VM unit's state.
    pub unit: UnitStatus,
    /// Its VM's configuration links.
    pub links: ConfigLinks,
    /// Why its agent daemon can't serve this controller (another protocol major at `hello`).
    pub incompatible: Option<String>,
    /// The declared configuration a restart was asked for; not asked again for the same one.
    pub restarted_for: Option<PathBuf>,
    /// What the user or the idle policy did to it.
    pub rest: Rest,
    /// Calls waiting for it to wake.
    pub held: usize,
    /// When it was last seen busy, got a call, or a session of it changed (the idle policy's
    /// clock): it is idle for as long as nothing happened since.
    pub last_active: UnixMillis,
    /// Serializes the lifecycle actions on its VM unit (the user's, idle stops and wakes), so
    /// a wake can't overtake the idle stop it follows.
    pub lifecycle_lock: Arc<tokio::sync::Mutex<()>>,
    /// Its last model catalog (also in the store), shown in Settings › Models while it sleeps.
    pub catalog: Option<ModelsCatalog>,
    /// `session.mark_read` calls kept while it sleeps, the furthest per session, for its next
    /// connection.
    pub read_marks: BTreeMap<SessionId, SessionMarkReadParams>,
    /// What the UI was last told.
    shown: Option<Agent>,
}

impl AgentEntry {
    fn new(
        manifest: ManifestAgent,
        stopped: bool,
        catalog: Option<ModelsCatalog>,
        now: UnixMillis,
    ) -> Self {
        Self {
            manifest,
            client: None,
            feed_synced: false,
            feed_error: None,
            subscription_lock: Arc::default(),
            unit: UnitStatus::default(),
            links: ConfigLinks::default(),
            incompatible: None,
            restarted_for: None,
            rest: if stopped { Rest::Stopped } else { Rest::Awake },
            held: 0,
            last_active: now,
            lifecycle_lock: Arc::default(),
            catalog,
            read_marks: BTreeMap::new(),
            shown: None,
        }
    }

    /// The agent as the UI sees it.
    pub(crate) fn info(&self) -> Agent {
        let unit_failed = || (AgentState::Failed, Some("its VM's unit failed".to_owned()));
        let (state, error) = if let Some(why) = &self.feed_error {
            (AgentState::Failed, Some(why.clone()))
        } else {
            match &self.rest {
                Rest::Asleep | Rest::Waking { .. } if self.unit.state == UnitState::Failed => {
                    unit_failed()
                }
                Rest::Asleep => (AgentState::Sleeping, None),
                Rest::Waking { .. } => (AgentState::Waking, None),
                Rest::NotWoken(why) if self.client.is_none() => {
                    (AgentState::Failed, Some(why.clone()))
                }
                _ if self.client.is_some() => (AgentState::Running, None),
                _ => match (self.unit.state, &self.incompatible) {
                    (UnitState::Inactive, _) if self.rest == Rest::Stopped => {
                        (AgentState::Stopped, None)
                    }
                    (UnitState::Inactive, _) => (AgentState::Sleeping, None),
                    (UnitState::Failed, _) => unit_failed(),
                    (_, Some(why)) => (AgentState::Failed, Some(why.clone())),
                    (_, None) => (AgentState::Starting, None),
                },
            }
        };
        Agent {
            name: self.manifest.name.clone(),
            state,
            config_changed: self.links.changed(),
            error,
            declaration: declaration(&self.manifest),
        }
    }

    /// The connection to its agent daemon, or why a call to the agent can't go through now:
    /// `agent_stopped` while it is stopped, `agent_failed` (with the reason) while it is
    /// failed, `timeout` while it starts, sleeps or wakes (a call that wakes it waits instead:
    /// `crate::Hub::agent_ready`).
    pub(crate) fn connection(&self) -> Result<DaemonClient, RpcError> {
        let info = self.info();
        if info.state == AgentState::Running
            && let Some(client) = &self.client
        {
            return Ok(client.clone());
        }
        let name = &self.manifest.name;
        match info.state {
            AgentState::Stopped => Err(RpcError::new(
                ErrorData::AgentStopped {
                    agent: name.clone(),
                },
                format!("agent {name} is stopped"),
            )),
            AgentState::Failed => {
                let reason = info.error.unwrap_or_default();
                Err(RpcError::new(
                    ErrorData::AgentFailed {
                        agent: name.clone(),
                        reason: reason.clone(),
                    },
                    format!("agent {name} failed: {reason}"),
                ))
            }
            _ => Err(RpcError::new(
                ErrorData::Timeout,
                format!("agent {name} can't be reached"),
            )),
        }
    }
}

impl HubState {
    /// Emits the agent's state if it changed.
    pub(crate) fn refresh_agent(&mut self, name: &AgentId) {
        let Some(entry) = self.agents.get_mut(name) else {
            return;
        };
        let info = entry.info();
        if entry.shown.as_ref() == Some(&info) {
            return;
        }
        entry.shown = Some(info.clone());
        self.emit(StateEvent::AgentChanged { agent: info });
        self.agents_changed.send_replace(());
    }

    /// Sets what the user or the idle policy did to `name`, recording in the store whether the
    /// user stopped it (a store that can't be written is logged: after a restart, the agent is
    /// then taken for sleeping, or for stopped), and emits its state.
    pub(crate) fn set_rest(
        &mut self,
        repo: &OwnerRepo<'_>,
        name: &AgentId,
        rest: Rest,
        now: UnixMillis,
    ) {
        let Some(entry) = self.agents.get_mut(name) else {
            return;
        };
        let (was, is) = (entry.rest == Rest::Stopped, rest == Rest::Stopped);
        entry.rest = rest;
        let saved = match (was, is) {
            (false, true) => repo.stopped_agents().set(name, now),
            (true, false) => repo.stopped_agents().clear(name),
            _ => Ok(()),
        };
        if let Err(e) = saved {
            tracing::warn!(agent = %name, error = %e, "recording whether the user stopped the agent");
        }
        self.refresh_agent(name);
    }

    /// Takes the manifest's agents: new ones are added (stopped if the store says the user
    /// stopped them, with their last catalog), gone ones removed with their sessions (from the
    /// feed only: their ids stay theirs), catalogs and stop marks, changed declarations replaced. Returns the agents whose link must (re)start: new ones and those
    /// whose vsock socket moved.
    pub(crate) fn set_agents(
        &mut self,
        repo: &OwnerRepo<'_>,
        declared: Vec<ManifestAgent>,
        now: UnixMillis,
    ) -> Vec<AgentId> {
        let names: HashSet<AgentId> = declared.iter().map(|a| a.name.clone()).collect();
        let gone: Vec<AgentId> = self
            .agents
            .keys()
            .filter(|name| !names.contains(*name))
            .cloned()
            .collect();
        for name in gone {
            tracing::info!(agent = %name, "agent no longer declared");
            if let Some(client) = self.agents.remove(&name).and_then(|e| e.client) {
                client.close();
            }
            self.drop_agent_sessions(&name);
            self.terminal_owners.agent_gone(&name);
            if let Err(e) = repo.agent_catalogs().remove(&name) {
                tracing::warn!(agent = %name, error = %e, "forgetting the agent's catalog");
            }
            if let Err(e) = repo.stopped_agents().clear(&name) {
                tracing::warn!(agent = %name, error = %e, "forgetting the agent's stop");
            }
            self.emit(StateEvent::AgentRemoved { name });
            self.agents_changed.send_replace(());
        }
        let mut relink = Vec::new();
        for manifest in declared {
            let name = manifest.name.clone();
            match self.agents.get_mut(&name) {
                Some(entry) if entry.manifest == manifest => continue,
                Some(entry) => {
                    if entry.manifest.vsock_socket != manifest.vsock_socket {
                        relink.push(name.clone());
                    }
                    entry.manifest = manifest;
                }
                None => {
                    tracing::info!(agent = %name, "agent declared");
                    let stopped = repo
                        .stopped_agents()
                        .list()
                        .inspect_err(|e| tracing::warn!(error = %e, "reading the stopped agents"))
                        .unwrap_or_default()
                        .contains(&name);
                    let catalog = repo
                        .agent_catalogs()
                        .get(&name)
                        .inspect_err(|e| tracing::warn!(error = %e, "reading the agent's catalog"))
                        .unwrap_or_default();
                    let entry = AgentEntry::new(manifest, stopped, catalog, now);
                    self.agents.insert(name.clone(), entry);
                    self.restore_agent_sessions(&name);
                    relink.push(name.clone());
                }
            }
            self.refresh_agent(&name);
        }
        relink
    }

    /// Every agent as the UI sees it, by name.
    pub(crate) fn agents_info(&self) -> Vec<Agent> {
        self.agents.values().map(AgentEntry::info).collect()
    }
}

/// What the UI shows of an agent's declaration.
fn declaration(manifest: &ManifestAgent) -> AgentDeclaration {
    AgentDeclaration {
        memory: manifest.memory,
        vcpus: manifest.vcpus,
        accounts: manifest.accounts.clone(),
        routes: manifest
            .routes
            .iter()
            .map(|r| AgentRoute {
                name: r.name.clone(),
                host: r.host.clone(),
            })
            .collect(),
        egress_allow: manifest.egress_allow.clone(),
        idle_stop_s: manifest.idle_stop_s.filter(|s| *s > 0),
    }
}

/// The hub's agents, by name.
pub(crate) type Agents = BTreeMap<AgentId, AgentEntry>;

//! The agent manager (spec §12): one task per hub that keeps the hub's agents in line with the
//! manifest and their VMs.
//!
//! Every [`crate::Tuning::agent_poll`], and right after a lifecycle action or a refused
//! `hello`, it
//!
//! - reads the manifest (`crate::ControllerConfig::agents_manifest`): declared agents get a
//!   link to their daemon (`crate::agentd`), agents no longer declared lose theirs; a manifest
//!   that can't be read keeps the agents as they were;
//! - asks `systemctl` for the state of their VM units ([`systemd`]);
//! - reads their VMs' configuration links ([`upgrade`]) and restarts an agent whose
//!   configuration changed once it is at a safe point, or at once when its agent daemon can't
//!   serve this controller.
//!
//! The user starts, stops and restarts agents through the UI API (`agent.*`,
//! [`act`]); nothing starts a stopped agent otherwise.

mod systemd;
mod upgrade;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use controlroom_protocol::ids::AgentId;
use controlroom_protocol::manifest::{Manifest, ManifestAgent};
use controlroom_protocol::{ErrorData, RpcError};
use tokio::sync::Notify;
use tokio::task::AbortHandle;

pub(crate) use systemd::Systemctl;
pub(crate) use systemd::{UnitState, UnitStatus, Verb};
pub(crate) use upgrade::ConfigLinks;

use crate::errors::invalid_params;
use crate::hub::Hub;

/// The running links, by agent; dropping it ends them.
#[derive(Default)]
struct Links(HashMap<AgentId, Link>);

struct Link {
    task: AbortHandle,
    /// Cuts the link's backoff short (its VM just started).
    retry: Arc<Notify>,
}

impl Drop for Links {
    fn drop(&mut self) {
        for link in self.0.values() {
            link.task.abort();
        }
    }
}

impl Links {
    /// Ends the links of agents no longer declared and starts `relink`'s (ending the old one
    /// with its connection).
    fn sync(&mut self, hub: &Arc<Hub>, relink: Vec<AgentId>) {
        let declared: Vec<AgentId> = hub.lock().agents.keys().cloned().collect();
        let mut ended = Vec::new();
        self.0.retain(|name, link| {
            let keep = declared.contains(name) && !relink.contains(name);
            if !keep {
                link.task.abort();
                ended.push(name.clone());
            }
            keep
        });
        // The link's connection goes with it: nothing may keep using it.
        for name in &ended {
            hub.link_ended(name);
        }
        for name in relink {
            let Some(socket) = hub
                .lock()
                .agents
                .get(&name)
                .map(|a| PathBuf::from(&a.manifest.vsock_socket))
            else {
                continue;
            };
            let retry = Arc::new(Notify::new());
            let task = tokio::spawn(crate::agentd::run(
                Arc::downgrade(hub),
                name.clone(),
                socket,
                retry.clone(),
            ));
            self.0.insert(
                name,
                Link {
                    task: task.abort_handle(),
                    retry,
                },
            );
        }
    }

    fn retry(&self, name: &AgentId) {
        if let Some(link) = self.0.get(name) {
            link.retry.notify_one();
        }
    }
}

/// Runs the manager until the hub is gone (the hub aborts it on shutdown).
pub(crate) async fn run(hub: Weak<Hub>) {
    let mut links = Links::default();
    let mut manifest_error = None;
    let mut declared = None;
    loop {
        let Some(strong) = hub.upgrade() else { return };
        let (poll, wake) = (
            strong.services.tuning.agent_poll,
            strong.agents_wake.clone(),
        );
        if let Some(path) = &strong.services.agents_manifest {
            match read_manifest(path).await {
                Ok(agents) => {
                    manifest_error = None;
                    if agents.is_empty() && declared != Some(0) {
                        tracing::warn!(manifest = %path.display(), "no agent declared: sessions can't run");
                    }
                    declared = Some(agents.len());
                    let relink = strong.lock().set_agents(agents);
                    links.sync(&strong, relink);
                }
                Err(e) if manifest_error.as_ref() != Some(&e) => {
                    tracing::error!(manifest = %path.display(), "the agents as they were: {e}");
                    manifest_error = Some(e);
                }
                Err(_) => {}
            }
        }
        for name in observe(&strong).await {
            links.retry(&name);
        }
        drop(strong);
        tokio::select! {
            () = tokio::time::sleep(poll) => {}
            () = wake.notified() => {}
        }
    }
}

async fn read_manifest(path: &Path) -> Result<Vec<ManifestAgent>, String> {
    let text = tokio::fs::read_to_string(path)
        .await
        .map_err(|e| e.to_string())?;
    Ok(Manifest::parse(&text).map_err(|e| e.to_string())?.agents)
}

/// Looks at every agent's VM unit and configuration links, applies them to the hub, and
/// restarts agents whose configuration changed when they may be. Returns the agents whose VM
/// started since the last look.
async fn observe(hub: &Arc<Hub>) -> Vec<AgentId> {
    let agents: Vec<(AgentId, String, PathBuf)> = hub
        .lock()
        .agents
        .values()
        .map(|a| {
            (
                a.manifest.name.clone(),
                a.manifest.vm_unit.clone(),
                PathBuf::from(&a.manifest.vm_state_dir),
            )
        })
        .collect();
    if agents.is_empty() {
        return Vec::new();
    }
    let units = match &hub.services.systemctl {
        Some(systemctl) => {
            let names: Vec<&str> = agents.iter().map(|(_, unit, _)| unit.as_str()).collect();
            systemctl.states(&names).await.unwrap_or_else(|e| {
                tracing::warn!("the agents' VM units: {e}");
                HashMap::new()
            })
        }
        None => HashMap::new(),
    };
    let mut started = Vec::new();
    let mut restarts = Vec::new();
    for (name, unit, dir) in agents {
        let links = ConfigLinks::read(&dir).await;
        let status = units.get(&unit).cloned().unwrap_or_default();
        let mut st = hub.lock();
        let Some(entry) = st.agents.get_mut(&name) else {
            continue;
        };
        if status.started_since(&entry.unit) {
            started.push(name.clone());
        }
        if status.state == UnitState::Inactive {
            // A stopped agent boots whatever is declared: nothing to restart for, and its feed
            // is taken afresh.
            entry.incompatible = None;
            entry.restarted_for = None;
            entry.feed_error = None;
        }
        entry.unit = status;
        entry.links = links;
        let due = restart_due(&mut st, &name);
        st.refresh_agent(&name);
        if let Some(why) = due {
            restarts.push((name, unit, why));
        }
    }
    if let Some(systemctl) = &hub.services.systemctl {
        for (name, unit, why) in restarts {
            tracing::info!(agent = %name, "restarting the agent: {why}");
            if let Err(e) = systemctl.act(Verb::Restart, &unit).await {
                tracing::warn!(agent = %name, "restarting the agent: {e}");
                if let Some(entry) = hub.lock().agents.get_mut(&name) {
                    entry.restarted_for = None;
                }
            }
        }
    }
    started
}

/// Why `name` must restart now, if it must: its configuration changed and either nothing of it
/// is busy (a safe point, judged only on a feed in sync with its daemon: saved summaries or a
/// snapshot still being applied may be old) or its agent daemon can't serve this controller.
/// Records the configuration the restart is for, so it isn't asked for twice.
fn restart_due(st: &mut crate::hub::HubState, name: &AgentId) -> Option<&'static str> {
    let entry = st.agents.get(name)?;
    if !entry.links.changed() || entry.restarted_for == entry.links.current {
        return None;
    }
    let why = if entry.incompatible.is_some() {
        "its agent daemon can't serve this controller and a new configuration is waiting"
    } else if entry.client.is_some()
        && entry.feed_synced
        && upgrade::safe_point(st.sessions.of_agent(name))
    {
        "its configuration changed, and no session is busy"
    } else {
        return None;
    };
    let entry = st.agents.get_mut(name)?;
    entry.restarted_for = entry.links.current.clone();
    Some(why)
}

/// The user's lifecycle actions (`agent.start`, `agent.stop`, `agent.restart`): runs `verb` on
/// `name`'s VM unit and looks at the agents again right after.
pub(crate) async fn act(hub: &Hub, name: &AgentId, verb: Verb) -> Result<(), RpcError> {
    let unit = hub
        .lock()
        .agents
        .get(name)
        .map(|a| a.manifest.vm_unit.clone())
        .ok_or_else(|| invalid_params(format!("no agent {name} is declared")))?;
    let systemctl = hub.services.systemctl.as_ref().ok_or_else(|| {
        RpcError::new(
            ErrorData::Unsupported,
            "the agents' lifecycle isn't this controller's",
        )
    })?;
    systemctl
        .act(verb, &unit)
        .await
        .map_err(crate::errors::internal)?;
    hub.agents_wake.notify_one();
    Ok(())
}

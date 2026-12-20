//! The agent manager (spec §12): one task, for the fleet, that keeps the agents in line with the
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
//!   serve this controller;
//! - stops agents that were idle for their idle window ([`idle`]): they sleep.
//!
//! A user who may use an agent starts, stops and restarts it through the UI API (`agent.*`,
//! [`act`]); nothing else starts an agent a user stopped. Any other agent whose VM doesn't run sleeps (never
//! started, after a host reboot, or stopped by the idle policy) and is woken by anything
//! addressed to it ([`wake`], `crate::fleet::Fleet::agent_ready`). Lifecycle actions on one agent's VM
//! unit (the user's, idle stops and wakes) take turns.

mod idle;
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
use tokio::time::Instant;

pub(crate) use systemd::Systemctl;
pub(crate) use systemd::{UnitState, UnitStatus, Verb};
pub(crate) use upgrade::ConfigLinks;

use crate::fleet::{Fleet, Rest, no_agent};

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
    fn sync(&mut self, fleet: &Arc<Fleet>, relink: Vec<AgentId>) {
        let declared: Vec<AgentId> = fleet.lock().agents.keys().cloned().collect();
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
            fleet.link_ended(name);
        }
        for name in relink {
            let Some(socket) = fleet
                .lock()
                .agents
                .get(&name)
                .map(|a| PathBuf::from(&a.manifest.vsock_socket))
            else {
                continue;
            };
            let retry = Arc::new(Notify::new());
            let task = tokio::spawn(crate::agentd::run(
                Arc::downgrade(fleet),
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

/// Runs the manager until the fleet is gone (the fleet aborts it on shutdown).
pub(crate) async fn run(fleet: Weak<Fleet>) {
    let mut links = Links::default();
    let mut manifest_error = None;
    let mut declared = None;
    loop {
        let Some(strong) = fleet.upgrade() else {
            return;
        };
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
                    let now = strong.services.tuning.clock.now();
                    let relink = strong
                        .lock()
                        .set_agents(&strong.services.store, agents, now);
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

/// Looks at every agent's VM unit and configuration links, applies them to the fleet, restarts
/// agents whose configuration changed when they may be, and stops the idle ones. Returns the
/// agents whose link must dial now: their VM started since the last look, or their idle stop
/// was refused. An agent whose lifecycle action runs is looked at next time: its unit's state,
/// read meanwhile, may predate the action.
async fn observe(fleet: &Arc<Fleet>) -> Vec<AgentId> {
    let locks: Vec<(AgentId, String, PathBuf, Arc<tokio::sync::Mutex<()>>)> = fleet
        .lock()
        .agents
        .values()
        .map(|a| {
            (
                a.manifest.name.clone(),
                a.manifest.vm_unit.clone(),
                PathBuf::from(&a.manifest.vm_state_dir),
                a.lifecycle_lock.clone(),
            )
        })
        .collect();
    // Each agent's turn is held from before its unit's state is read until that is applied.
    let agents: Vec<_> = locks
        .into_iter()
        .filter_map(|(name, unit, dir, lock)| {
            let turn = lock.try_lock_owned().ok()?;
            Some((name, unit, dir, turn))
        })
        .collect();
    if agents.is_empty() {
        return Vec::new();
    }
    let units = match &fleet.services.systemctl {
        Some(systemctl) => {
            let names: Vec<&str> = agents.iter().map(|(_, unit, ..)| unit.as_str()).collect();
            systemctl.states(&names).await.unwrap_or_else(|e| {
                tracing::warn!("the agents' VM units: {e}");
                HashMap::new()
            })
        }
        None => HashMap::new(),
    };
    let schedules = fleet.services.store.schedules().list().unwrap_or_else(|e| {
        tracing::warn!(error = %e, "reading the schedules");
        Vec::new()
    });
    let mut started = Vec::new();
    let mut restarts = Vec::new();
    let mut idle = Vec::new();
    for (name, unit, dir, _turn) in agents {
        let links = ConfigLinks::read(&dir).await;
        let status = units.get(&unit).cloned().unwrap_or_default();
        let now = fleet.services.tuning.clock.now();
        let mut st = fleet.lock();
        let Some(entry) = st.agents.get_mut(&name) else {
            continue;
        };
        let rest = rest_seen(&entry.rest, &entry.unit, &status);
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
        if let Some(rest) = rest {
            st.set_rest(&fleet.services.store, &name, rest, now);
        }
        let due = restart_due(&mut st, &name);
        if idle::stop_due(&mut st, &schedules, &name, now) && due.is_none() {
            idle.push(name.clone());
        }
        st.refresh_agent(&name);
        if let Some(why) = due {
            restarts.push((name, unit, why));
        }
    }
    if let Some(systemctl) = &fleet.services.systemctl {
        for (name, unit, why) in restarts {
            tracing::info!(agent = %name, "restarting the agent: {why}");
            if let Err(e) = systemctl.act(Verb::Restart, &unit).await {
                tracing::warn!(agent = %name, "restarting the agent: {e}");
                if let Some(entry) = fleet.lock().agents.get_mut(&name) {
                    entry.restarted_for = None;
                }
            }
        }
    }
    for name in idle {
        // A refused stop left it awake: its link, parked for the sleep, dials it again.
        if idle::stop(fleet, &name).await {
            started.push(name);
        }
    }
    started
}

/// What the mark on an agent becomes after a look at its VM unit, if it changes: a VM started
/// anew (by someone else, or at the host's boot) ends its sleep, a failed wake or the user's
/// stop; a waking agent whose unit failed, or that isn't back in time, failed to wake.
fn rest_seen(rest: &Rest, before: &UnitStatus, now: &UnitStatus) -> Option<Rest> {
    match rest {
        Rest::Asleep | Rest::NotWoken(_) | Rest::Stopped if now.started_since(before) => {
            Some(Rest::Awake)
        }
        Rest::Waking { .. } if now.state == UnitState::Failed => Some(Rest::NotWoken(
            "its VM's unit failed while it woke".to_owned(),
        )),
        Rest::Waking { until } if Instant::now() >= *until => {
            Some(Rest::NotWoken("it didn't wake in time".to_owned()))
        }
        _ => None,
    }
}

/// Why `name` must restart now, if it must: its configuration changed and either nothing of it
/// is busy (a safe point, judged only on a feed in sync with its daemon: saved summaries or a
/// snapshot still being applied may be old) or its agent daemon can't serve this controller.
/// Records the configuration the restart is for, so it isn't asked for twice.
fn restart_due(st: &mut crate::fleet::FleetState, name: &AgentId) -> Option<&'static str> {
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

/// A user's lifecycle actions (`agent.start`, `agent.stop`, `agent.restart`): runs `verb` on
/// `name`'s VM unit and looks at the agents again right after. A stop is recorded: nothing but
/// a user starts the agent again. A start or restart ends the stop and what the idle policy
/// did; one of an agent whose VM doesn't run wakes it (calls to it are held meanwhile).
pub(crate) async fn act(fleet: &Fleet, name: &AgentId, verb: Verb) -> Result<(), RpcError> {
    let (unit, lock) = fleet
        .lock()
        .agents
        .get(name)
        .map(|a| (a.manifest.vm_unit.clone(), a.lifecycle_lock.clone()))
        .ok_or_else(|| no_agent(name))?;
    let systemctl = fleet.services.systemctl.as_ref().ok_or_else(|| {
        RpcError::new(
            ErrorData::Unsupported,
            "the agents' lifecycle isn't this controller's",
        )
    })?;
    let _turn = lock.lock().await;
    // What it becomes, set before its unit changes (a look meanwhile sees it right).
    let now = fleet.services.tuning.clock.now();
    let Some((before, down)) = fleet.lock().agents.get(name).map(|a| {
        let down = matches!(a.rest, Rest::Asleep | Rest::Waking { .. })
            || a.unit.state == UnitState::Inactive;
        (a.rest.clone(), down)
    }) else {
        return Err(no_agent(name));
    };
    let waking = verb != Verb::Stop && down;
    let rest = match verb {
        Verb::Stop => Rest::Stopped,
        _ if waking => Rest::Waking {
            until: Instant::now() + fleet.services.tuning.wake_deadline,
        },
        _ => Rest::Awake,
    };
    fleet
        .lock()
        .set_rest(&fleet.services.store, name, rest, now);
    if let Err(e) = systemctl.act(verb, &unit).await {
        // A refused stop leaves the agent as it was; a refused wake failed.
        let rest = match verb {
            Verb::Stop => Some(before),
            _ if waking => Some(Rest::NotWoken(format!("it couldn't be started: {e}"))),
            _ => None,
        };
        if let Some(rest) = rest {
            fleet
                .lock()
                .set_rest(&fleet.services.store, name, rest, now);
        }
        return Err(crate::errors::internal(e));
    }
    fleet.agents_wake.notify_one();
    Ok(())
}

/// Starts `name`'s VM for a call addressed to it while it slept (`crate::fleet::Fleet::agent_ready`
/// marked it waking), unless the user acted meanwhile. A start `systemctl` refuses is a failure
/// to wake.
pub(crate) async fn wake(fleet: Arc<Fleet>, name: AgentId) {
    let Some(lock) = fleet
        .lock()
        .agents
        .get(&name)
        .map(|a| a.lifecycle_lock.clone())
    else {
        return;
    };
    let _turn = lock.lock().await;
    let unit = {
        let st = fleet.lock();
        match st.agents.get(&name) {
            Some(a) if matches!(a.rest, Rest::Waking { .. }) => a.manifest.vm_unit.clone(),
            _ => return,
        }
    };
    let failed = match &fleet.services.systemctl {
        None => Some("the agents' lifecycle isn't this controller's".to_owned()),
        Some(systemctl) => {
            tracing::info!(agent = %name, "waking the agent: a call is addressed to it");
            systemctl
                .act(Verb::Start, &unit)
                .await
                .err()
                .map(|e| format!("it couldn't be started: {e}"))
        }
    };
    if let Some(why) = failed {
        tracing::warn!(agent = %name, "waking the agent: {why}");
        let now = fleet.services.tuning.clock.now();
        fleet
            .lock()
            .set_rest(&fleet.services.store, &name, Rest::NotWoken(why), now);
    }
    fleet.agents_wake.notify_one();
}

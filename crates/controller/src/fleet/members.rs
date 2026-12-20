//! Who may use which agent (spec §3.1, §12). Each user's hub joins the fleet with who the user
//! is ([`Viewer`]); a user may use an agent if their subject is in its `access.users` or one of
//! their groups in its `access.groups`. An agent without an access list is the admins'; admins
//! aren't members of a listed agent unless listed.
//!
//! What a user may use is decided here only, under the fleet lock; each hub keeps a copy (the
//! agents its user may use, `crate::hub::HubState::usable`) that the access checks of its calls
//! read. When it changes (the manifest's `access` of an agent, or the user's groups at a new
//! sign-in), the user's feed gains the agent with its sessions and schedules, or loses them,
//! and their task links follow; a user who loses an agent loses its session subscriptions and
//! terminal streams too. Gaining an agent never pushes: its sessions' state is a first sight for
//! the user, and only what changes after it can push.

use std::collections::BTreeSet;
use std::sync::{Arc, Weak};

use controlroom_protocol::ids::AgentId;
use controlroom_protocol::ui::{AgentAccess, StateEvent};

use super::FleetState;
use crate::hub::{CloseReason, Hub, close_once};
use crate::store::{OwnerId, Store};

/// A user, as far as agent access goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Viewer {
    /// Their OIDC subject (or the dev-token identity's).
    pub subject: String,
    /// Their OIDC groups, as of their latest sign-in.
    pub groups: Vec<String>,
    /// An admin.
    pub admin: bool,
    /// The sign-in policy admits them now. A user it no longer admits (taken off the lists)
    /// keeps their hub, with their devices, but may use no agent: nothing reaches them.
    pub admitted: bool,
}

impl Viewer {
    /// Whether the user may use an agent with `access`.
    pub(crate) fn may_use(&self, access: &AgentAccess) -> bool {
        if !self.admitted {
            return false;
        }
        if access.is_empty() {
            return self.admin;
        }
        access.users.contains(&self.subject)
            || self.groups.iter().any(|g| access.groups.contains(g))
    }
}

/// A user's hub in the fleet.
pub(super) struct Member {
    viewer: Viewer,
    hub: Weak<Hub>,
}

impl FleetState {
    /// The hubs of the users who may use `agent`.
    pub(crate) fn members_of(&self, agent: &AgentId) -> Vec<Arc<Hub>> {
        let Some(entry) = self.agents.get(agent) else {
            return Vec::new();
        };
        self.members
            .values()
            .filter(|m| m.viewer.may_use(&entry.manifest.access))
            .filter_map(|m| m.hub.upgrade())
            .collect()
    }

    /// Every user's hub.
    pub(crate) fn hubs(&self) -> Vec<Arc<Hub>> {
        self.members
            .values()
            .filter_map(|m| m.hub.upgrade())
            .collect()
    }

    /// The agents `viewer` may use.
    fn usable_by(&self, viewer: &Viewer) -> BTreeSet<AgentId> {
        self.agents
            .iter()
            .filter(|(_, a)| viewer.may_use(&a.manifest.access))
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// A user's new hub joins (before any client connects to it).
    pub(crate) fn join(&mut self, hub: &Arc<Hub>, viewer: Viewer) {
        {
            let mut st = hub.lock();
            st.usable = self.usable_by(&viewer);
            st.admin = viewer.admin;
        }
        self.members.insert(
            hub.owner.clone(),
            Member {
                viewer,
                hub: Arc::downgrade(hub),
            },
        );
    }

    /// A user signed in again, maybe with other groups: their feed follows at once.
    pub(crate) fn set_viewer(&mut self, store: &Store, owner: &OwnerId, viewer: Viewer) {
        let Some(member) = self.members.get_mut(owner) else {
            return;
        };
        if member.viewer == viewer {
            return;
        }
        member.viewer = viewer;
        self.reshare(store, owner);
    }

    /// The manifest changed: every user's feed follows the agents' access (a newly declared
    /// agent shows to its members here).
    pub(super) fn reshare_all(&self, store: &Store) {
        for owner in self.members.keys() {
            self.reshare(store, owner);
        }
    }

    /// Takes `agent`, no longer declared, out of its members' feeds (before it is forgotten).
    pub(super) fn hide_from_members(&self, store: &Store, agent: &AgentId) {
        for hub in self.members_of(agent) {
            hub.lock().usable.remove(agent);
            self.hide(store, &hub, agent);
        }
    }

    /// Brings `owner`'s feed in line with the agents they may use now.
    fn reshare(&self, store: &Store, owner: &OwnerId) {
        let Some(member) = self.members.get(owner) else {
            return;
        };
        let Some(hub) = member.hub.upgrade() else {
            return;
        };
        let usable = self.usable_by(&member.viewer);
        let before = {
            let mut st = hub.lock();
            st.admin = member.viewer.admin;
            std::mem::replace(&mut st.usable, usable.clone())
        };
        for agent in usable.difference(&before) {
            tracing::debug!(%owner, %agent, "the user may use the agent");
            self.reveal(store, &hub, agent);
        }
        for agent in before.difference(&usable) {
            // An agent no longer declared left its members' feeds already.
            if self.agents.contains_key(agent) {
                tracing::info!(%owner, %agent, "the user may no longer use the agent");
                self.hide(store, &hub, agent);
            }
        }
    }

    /// Adds `agent` with its sessions and schedules to `hub`'s feed (no pushes: the user sees
    /// them for the first time), and shows its task links.
    fn reveal(&self, store: &Store, hub: &Hub, agent: &AgentId) {
        let Some(entry) = self.agents.get(agent) else {
            return;
        };
        let schedules = agent_schedules(store, agent);
        let mut st = hub.lock();
        st.emit(StateEvent::AgentChanged {
            agent: entry.info(),
        });
        for session in self.sessions.shown_of(agent) {
            st.show_session(session);
        }
        for schedule in schedules {
            st.emit(StateEvent::ScheduleUpserted { schedule });
        }
        hub.emit_tasks_linking(&mut st, agent);
    }

    /// Takes `agent` with its sessions and schedules out of `hub`'s feed and hides its task
    /// links; ends the user's session subscriptions and terminal streams on it.
    fn hide(&self, store: &Store, hub: &Hub, agent: &AgentId) {
        let ended = {
            let mut st = hub.lock();
            for id in self.sessions.ids_of(agent) {
                st.hide_session(id);
            }
            for schedule in agent_schedules(store, agent) {
                st.emit(StateEvent::ScheduleRemoved {
                    schedule_id: schedule.id,
                });
            }
            st.emit(StateEvent::AgentRemoved {
                name: agent.clone(),
            });
            hub.emit_tasks_linking(&mut st, agent);
            st.drop_timelines(agent)
        };
        if let Some(client) = self.agents.get(agent).and_then(|a| a.client.clone()) {
            for sub in ended {
                crate::hub::unsubscribe_on(client.clone(), sub);
            }
        }
        for stream in self.terminal_streams.values() {
            if stream.owner == hub.owner && stream.agent == *agent {
                close_once(&stream.close, CloseReason::Unauthenticated);
            }
        }
    }
}

/// `agent`'s schedules (a store that can't be read is logged: none).
fn agent_schedules(store: &Store, agent: &AgentId) -> Vec<controlroom_protocol::ui::Schedule> {
    store
        .schedules()
        .list()
        .inspect_err(|e| tracing::warn!(error = %e, "reading the schedules"))
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.agent == *agent)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewer(subject: &str, groups: &[&str], admin: bool) -> Viewer {
        Viewer {
            subject: subject.into(),
            groups: groups.iter().map(|g| (*g).into()).collect(),
            admin,
            admitted: true,
        }
    }

    fn access(users: &[&str], groups: &[&str]) -> AgentAccess {
        AgentAccess {
            users: users.iter().map(|u| (*u).into()).collect(),
            groups: groups.iter().map(|g| (*g).into()).collect(),
        }
    }

    #[test]
    fn members_are_listed_and_an_unlisted_agent_is_the_admins() {
        let alice = viewer("alice", &["staff"], false);
        let admin = viewer("root", &["admins"], true);
        assert!(alice.may_use(&access(&["alice"], &[])), "by subject");
        assert!(alice.may_use(&access(&[], &["staff"])), "by group");
        assert!(!alice.may_use(&access(&["bob"], &["ops"])));
        assert!(!alice.may_use(&AgentAccess::default()), "admins only");
        assert!(admin.may_use(&AgentAccess::default()));
        assert!(
            !admin.may_use(&access(&["alice"], &["staff"])),
            "an admin isn't a member unless listed"
        );
        assert!(admin.may_use(&access(&[], &["admins"])));
        let gone = Viewer {
            admitted: false,
            ..alice
        };
        assert!(
            !gone.may_use(&access(&["alice"], &["staff"])),
            "no longer admitted: nothing"
        );
    }
}

//! Every agent's sessions, applied from each agent's sessions feed (through its intake,
//! `crate::agentd::intake`) to the fleet's cache, which feeds the state feeds of the agent's
//! members (each overlays the user's own read marks, `crate::hub`).
//!
//! - **Keying:** a session is the agent's whose link reported it (spec §3.1). Its id is claimed
//!   for that agent in the store (`session_agents`); the same id from another agent is refused
//!   and logged with both agents. An agent has at most
//!   [`crate::Tuning::max_sessions_per_agent`] sessions.
//! - **Bounds:** only summaries cut to [`crate::limits`]' bounds reach the cache
//!   ([`BoundedSummary`]).
//! - **Credential problems** of (agent, account) show on the agent's sessions on the account
//!   ([`super::credentials`]).
//! - **Saved summaries:** each session's last summary is saved with its id
//!   ([`Self::take_unsaved`], `crate::fleet::Fleet::save_summaries`), so after a controller restart the
//!   sessions of an agent that isn't running are listed as they were. They show once the agent
//!   is declared.
//!
//! The cache survives a lost link to an agent and is replaced by its next snapshot.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use controlroom_protocol::ids::{AgentId, SessionId};
use controlroom_protocol::session::SessionSummary;
use controlroom_protocol::ui::UiSessionSummary;

use super::FleetState;
use super::credentials::CredentialProblems;
use crate::hub::BusEvent;
use crate::limits::BoundedSummary;
use crate::store::{Claim, OwnedSession, Store};

/// One session in the cache.
#[derive(Debug, Clone)]
pub(crate) struct SessionEntry {
    /// The agent it runs on.
    pub agent: AgentId,
    /// Its agent daemon's summary, bounded.
    pub summary: SessionSummary,
    /// The summary is the saved one, not yet seen on the agent's feed: the feed's next one is a
    /// first observation (for attention and pushes).
    pub restored: bool,
}

/// The fleet's view of every agent's sessions.
#[derive(Debug, Default)]
pub(crate) struct Sessions {
    entries: BTreeMap<SessionId, SessionEntry>,
    /// The agent of every session id claimed (the store's `session_agents`).
    owners: HashMap<SessionId, AgentId>,
    /// The saved summaries of agents that aren't declared (yet), by agent.
    saved: HashMap<AgentId, Vec<SessionSummary>>,
    /// Sessions whose summary changed since it was last saved.
    unsaved: BTreeSet<SessionId>,
    credentials: CredentialProblems,
}

/// One change of an agent's sessions.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SessionChange {
    /// A session appeared or changed.
    Upsert(Box<BoundedSummary>),
    /// A session was deleted.
    Remove,
}

impl Sessions {
    /// A cache knowing the session ids claimed before, with their saved summaries.
    pub(crate) fn new(owned: Vec<OwnedSession>) -> Self {
        let mut sessions = Self::default();
        for o in owned {
            if let Some(summary) = o.summary {
                sessions
                    .saved
                    .entry(o.agent.clone())
                    .or_default()
                    .push(summary);
            }
            sessions.owners.insert(o.session, o.agent);
        }
        sessions
    }

    /// A session.
    pub(crate) fn get(&self, id: SessionId) -> Option<&SessionEntry> {
        self.entries.get(&id)
    }

    /// The agent a session id belongs to (also after the session left the cache, e.g. its
    /// agent is no longer declared).
    pub(crate) fn agent_of(&self, id: SessionId) -> Option<&AgentId> {
        self.owners.get(&id)
    }

    /// The session ids `agent` owns.
    pub(crate) fn owned_by(&self, agent: &AgentId) -> BTreeSet<SessionId> {
        self.owners
            .iter()
            .filter(|(_, owner)| *owner == agent)
            .map(|(id, _)| *id)
            .collect()
    }

    /// The sessions of `agent`.
    pub(crate) fn of_agent<'a>(
        &'a self,
        agent: &'a AgentId,
    ) -> impl Iterator<Item = &'a SessionSummary> + 'a {
        self.entries
            .values()
            .filter(move |e| e.agent == *agent)
            .map(|e| &e.summary)
    }

    /// A session as the UI shows it (before the user's read marks).
    fn shown(&self, entry: &SessionEntry) -> UiSessionSummary {
        let mut summary = entry.summary.clone();
        summary.credential_problem = self.credentials.shown(&entry.agent, &entry.summary);
        UiSessionSummary {
            agent: entry.agent.clone(),
            summary,
        }
    }

    /// The sessions of the agents in `usable`, oldest first, as the UI shows them.
    pub(crate) fn feed(&self, usable: &BTreeSet<AgentId>) -> Vec<UiSessionSummary> {
        let mut sessions: Vec<_> = self
            .entries
            .values()
            .filter(|e| usable.contains(&e.agent))
            .map(|e| self.shown(e))
            .collect();
        sessions.sort_by_key(|s| (s.summary.created_at, s.summary.id));
        sessions
    }

    /// A session, as the UI shows it (before the user's read marks).
    pub(crate) fn shown_session(&self, id: SessionId) -> Option<UiSessionSummary> {
        self.entries.get(&id).map(|e| self.shown(e))
    }

    /// `agent`'s sessions, as the UI shows them.
    pub(crate) fn shown_of(&self, agent: &AgentId) -> Vec<UiSessionSummary> {
        self.entries
            .values()
            .filter(|e| e.agent == *agent)
            .map(|e| self.shown(e))
            .collect()
    }

    /// The ids of `agent`'s sessions in the cache.
    pub(crate) fn ids_of(&self, agent: &AgentId) -> Vec<SessionId> {
        self.entries
            .iter()
            .filter(|(_, e)| e.agent == *agent)
            .map(|(id, _)| *id)
            .collect()
    }

    /// The summaries changed since they were last saved, of `agent` (or of every agent), now
    /// taken as saved.
    pub(crate) fn take_unsaved(
        &mut self,
        agent: Option<&AgentId>,
    ) -> Vec<(AgentId, SessionSummary)> {
        let mut taken = Vec::new();
        self.unsaved.retain(|id| {
            let Some(entry) = self.entries.get(id) else {
                return false;
            };
            if agent.is_some_and(|a| *a != entry.agent) {
                return true;
            }
            taken.push((entry.agent.clone(), entry.summary.clone()));
            false
        });
        taken
    }
}

impl FleetState {
    /// Applies a batch of `agent`'s session changes.
    pub(crate) fn apply_sessions(
        &mut self,
        store: &Store,
        max_sessions: usize,
        agent: &AgentId,
        changes: Vec<(SessionId, SessionChange)>,
    ) {
        if !self.agents.contains_key(agent) {
            return;
        }
        for (id, change) in changes {
            match change {
                SessionChange::Upsert(summary) if summary.get().id == id => {
                    self.session_upserted(store, max_sessions, agent, summary.into_inner())
                }
                SessionChange::Upsert(_) => {}
                SessionChange::Remove => self.session_removed(store, agent, id),
            }
        }
    }

    /// Whether `agent` may have session `id`: its own already, or claimed for it now.
    fn claim(
        &mut self,
        store: &Store,
        max_sessions: usize,
        agent: &AgentId,
        id: SessionId,
    ) -> bool {
        match self.sessions.owners.get(&id) {
            Some(owner) if owner == agent => return true,
            Some(owner) => {
                tracing::warn!(
                    %agent, session = %id, owner = %owner,
                    "refused a session: another agent has its id"
                );
                return false;
            }
            None => {}
        }
        if self.sessions.owned_by(agent).len() >= max_sessions {
            tracing::warn!(%agent, session = %id, "refused a session: the agent has {max_sessions}");
            return false;
        }
        match store.session_agents().claim(id, agent) {
            Ok(Claim::Granted) => {
                self.sessions.owners.insert(id, agent.clone());
                true
            }
            Ok(Claim::Taken(owner)) => {
                tracing::warn!(
                    %agent, session = %id, owner = %owner,
                    "refused a session: another agent has its id"
                );
                self.sessions.owners.insert(id, owner);
                false
            }
            Err(e) => {
                tracing::warn!(%agent, session = %id, error = %e, "claiming a session");
                false
            }
        }
    }

    fn session_upserted(
        &mut self,
        store: &Store,
        max_sessions: usize,
        agent: &AgentId,
        summary: SessionSummary,
    ) {
        let id = summary.id;
        if !self.claim(store, max_sessions, agent, id) {
            return;
        }
        let entry = SessionEntry {
            agent: agent.clone(),
            summary,
            restored: false,
        };
        let previous = self.sessions.entries.insert(id, entry.clone());
        if previous.as_ref().is_none_or(|e| e.summary != entry.summary) {
            self.sessions.unsaved.insert(id);
        }
        // A restored summary was never observed: this one is the first.
        let previous = previous.filter(|e| !e.restored).map(|e| e.summary);
        if previous.as_ref() == Some(&entry.summary) {
            return;
        }
        let accounts = self
            .agents
            .get(agent)
            .map(|a| a.manifest.accounts.as_slice())
            .unwrap_or_default();
        let account =
            self.sessions
                .credentials
                .observe(agent, accounts, previous.as_ref(), &entry.summary);
        let _ = self.bus.send(BusEvent::Session {
            agent: agent.clone(),
            previous: previous.clone().map(Box::new),
            current: Box::new(entry.summary.clone()),
        });
        let shown = self.sessions.shown(&entry);
        for hub in self.members_of(agent) {
            hub.lock()
                .session_changed(shown.clone(), previous.as_ref(), &entry.summary);
        }
        if let Some(account) = account {
            self.emit_account(agent, &account, id);
        }
    }

    /// Shows `agent`'s sessions on `account` (but `except`) to its members again: their
    /// credential problem changed.
    fn emit_account(&self, agent: &AgentId, account: &str, except: SessionId) {
        let affected: Vec<UiSessionSummary> = self
            .sessions
            .entries
            .values()
            .filter(|e| e.agent == *agent && e.summary.id != except)
            .filter(|e| CredentialProblems::on_account(&e.summary, account))
            .map(|e| self.sessions.shown(e))
            .collect();
        for hub in self.members_of(agent) {
            let mut st = hub.lock();
            for session in &affected {
                st.show_session(session.clone());
            }
        }
    }

    fn session_removed(&mut self, store: &Store, agent: &AgentId, id: SessionId) {
        if self.sessions.owners.get(&id) != Some(agent) {
            return;
        }
        self.sessions.owners.remove(&id);
        self.sessions.unsaved.remove(&id);
        if let Err(e) = store.session_agents().release(id, agent) {
            tracing::warn!(%agent, session = %id, error = %e, "releasing a session id");
        }
        if self.sessions.entries.remove(&id).is_none() {
            return;
        }
        let _ = self.bus.send(BusEvent::SessionRemoved { session_id: id });
        for hub in self.members_of(agent) {
            hub.lock().session_removed(id);
        }
    }

    /// Takes a newly declared agent's saved sessions into the cache (as they were when last
    /// seen; its feed replaces them). Its members are shown them as they gain the agent.
    pub(crate) fn restore_agent_sessions(&mut self, agent: &AgentId) {
        for summary in self.sessions.saved.remove(agent).unwrap_or_default() {
            if self.sessions.owners.get(&summary.id) != Some(agent)
                || self.sessions.entries.contains_key(&summary.id)
            {
                continue;
            }
            let entry = SessionEntry {
                agent: agent.clone(),
                summary,
                restored: true,
            };
            self.sessions.entries.insert(entry.summary.id, entry);
        }
    }

    /// Takes an agent that is no longer declared out of the cache (its members' feeds lost it
    /// already). Its session ids stay its own, with their summaries, and nothing else about
    /// them changes (schedules, pushes, read marks): it may be declared again.
    pub(crate) fn drop_agent_sessions(&mut self, agent: &AgentId) {
        for id in self.sessions.ids_of(agent) {
            if let Some(entry) = self.sessions.entries.remove(&id) {
                self.sessions
                    .saved
                    .entry(agent.clone())
                    .or_default()
                    .push(entry.summary);
            }
        }
        self.sessions.credentials.forget(agent);
    }
}

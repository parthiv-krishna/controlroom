//! The agent daemon's sessions: its sessions feed (`sessions.subscribe`) applied to the hub's
//! cache, which feeds the UI state feed.
//!
//! The cache survives a lost link to the agent daemon and is replaced by the next snapshot.

use std::collections::{BTreeMap, HashSet};

use controlroom_protocol::Rev;
use controlroom_protocol::agentd::{
    SessionsChange, SessionsEvent, SessionsEventsParams, SessionsSubscribeResult,
};
use controlroom_protocol::ids::{SessionId, SubscriptionId};
use controlroom_protocol::session::SessionSummary;
use controlroom_protocol::ui::StateEvent;

use super::{BusEvent, HubState};

/// The hub's view of the agent daemon's sessions.
#[derive(Debug, Default)]
pub(crate) struct GlobalSessions {
    /// Every session, by id.
    pub sessions: BTreeMap<SessionId, SessionSummary>,
    /// The current `sessions.subscribe` subscription.
    pub sub: Option<SubscriptionId>,
    /// The last revision applied; resumes the feed after a reconnect.
    pub rev: Option<Rev>,
}

impl GlobalSessions {
    /// Every session, oldest first.
    pub(crate) fn feed(&self) -> Vec<SessionSummary> {
        let mut sessions: Vec<_> = self.sessions.values().cloned().collect();
        sessions.sort_by_key(|s| (s.created_at, s.id));
        sessions
    }
}

impl HubState {
    /// Stores a summary; emits it if it changed.
    fn global_upsert(&mut self, session: SessionSummary) {
        let previous = self.global.sessions.insert(session.id, session.clone());
        if previous.as_ref() == Some(&session) {
            return;
        }
        let _ = self.bus.send(BusEvent::Session {
            previous: previous.map(Box::new),
            current: Box::new(session.clone()),
        });
        self.emit(StateEvent::SessionUpserted {
            session: Box::new(session),
        });
    }

    fn global_remove(&mut self, id: SessionId) {
        if self.global.sessions.remove(&id).is_none() {
            return;
        }
        let _ = self.bus.send(BusEvent::SessionRemoved { session_id: id });
        self.emit(StateEvent::SessionRemoved { session_id: id });
    }

    /// Applies a `sessions.subscribe` result (from its response hook, before any of its
    /// events).
    pub(crate) fn sessions_subscribed(&mut self, result: SessionsSubscribeResult) {
        self.global.sub = Some(result.subscription_id);
        self.global.rev = Some(result.rev);
        if let Some(snapshot) = result.snapshot {
            let keep: HashSet<_> = snapshot.sessions.iter().map(|s| s.id).collect();
            let gone: Vec<_> = self
                .global
                .sessions
                .keys()
                .filter(|id| !keep.contains(id))
                .copied()
                .collect();
            for id in gone {
                self.global_remove(id);
            }
            for session in snapshot.sessions {
                self.global_upsert(session);
            }
        }
    }

    /// Applies `sessions.events` of the current subscription.
    pub(crate) fn sessions_events(&mut self, p: SessionsEventsParams) {
        if self.global.sub != Some(p.subscription_id) {
            return;
        }
        for SessionsChange { rev, event } in p.changes {
            self.global.rev = Some(rev);
            match event {
                SessionsEvent::SessionUpserted { session } => self.global_upsert(*session),
                SessionsEvent::SessionRemoved { id } => self.global_remove(id),
                SessionsEvent::SettingsChanged { .. } | SessionsEvent::Unknown => {}
            }
        }
    }
}

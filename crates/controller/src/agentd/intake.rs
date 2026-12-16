//! One agent's sessions feed on its way into the hub, bounded and rate-limited (spec §3.1):
//!
//! - the link's reader hands each `sessions.events` (and a subscription's snapshot) to the
//!   intake, which keeps only the latest change per session: at most one pending change per
//!   session, and no more sessions than [`crate::Tuning::max_sessions_per_agent`];
//! - [`apply`] moves pending changes into the hub no faster than the agent's
//!   [`crate::Tuning::feed_rate`], so a flooding agent's summaries are coalesced while the other
//!   agents and the hub carry on.
//!
//! Summaries are sent whole, so coalescing loses nothing a client needs. The feed's revision is
//! taken as applied once nothing is pending; a reconnect resumes from there.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, Weak};

use controlroom_protocol::Rev;
use controlroom_protocol::agentd::{
    SessionsChange, SessionsEvent, SessionsEventsParams, SessionsSubscribeResult,
};
use controlroom_protocol::ids::{AgentId, SessionId, SubscriptionId};
use tokio::sync::Notify;

use crate::hub::{Hub, SessionChange};
use crate::limits::Bucket;

#[derive(Default)]
struct Pending {
    /// The current `sessions.subscribe` subscription; events of any other are ignored.
    sub: Option<SubscriptionId>,
    /// The latest change per session.
    changes: BTreeMap<SessionId, SessionChange>,
    /// The latest revision received.
    rev: Option<Rev>,
    /// The latest revision whose changes are all applied.
    applied: Option<Rev>,
    /// Changes dropped since the last warning (the agent sent more sessions than it may have).
    dropped: u64,
}

/// One agent's pending session changes.
pub(crate) struct Intake {
    pending: Mutex<Pending>,
    wake: Notify,
    max_sessions: usize,
}

impl Intake {
    /// An empty intake holding changes for at most `max_sessions` sessions.
    pub(crate) fn new(max_sessions: usize) -> Self {
        Self {
            pending: Mutex::default(),
            wake: Notify::new(),
            max_sessions,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Where a new subscription resumes the feed.
    pub(crate) fn applied_rev(&self) -> Option<Rev> {
        self.lock().applied
    }

    /// Records a change, unless that would hold changes for too many sessions.
    fn put(&self, p: &mut Pending, id: SessionId, change: SessionChange) {
        if p.changes.len() >= self.max_sessions && !p.changes.contains_key(&id) {
            p.dropped += 1;
            return;
        }
        p.changes.insert(id, change);
    }

    /// A new `sessions.subscribe` result (from its response hook, before any of its events).
    /// A snapshot replaces what the hub has of the agent (`known`): sessions it lacks are
    /// removed.
    pub(crate) fn subscribed(&self, result: SessionsSubscribeResult, known: BTreeSet<SessionId>) {
        let mut p = self.lock();
        p.sub = Some(result.subscription_id);
        p.rev = Some(result.rev);
        if let Some(snapshot) = result.snapshot {
            let kept: BTreeSet<SessionId> = snapshot.sessions.iter().map(|s| s.id).collect();
            let pending: Vec<SessionId> = p.changes.keys().copied().collect();
            for id in known.into_iter().chain(pending) {
                if !kept.contains(&id) {
                    p.changes.insert(id, SessionChange::Remove);
                }
            }
            for session in snapshot.sessions {
                self.put(&mut p, session.id, SessionChange::Upsert(Box::new(session)));
            }
        }
        self.settle(&mut p);
    }

    /// `sessions.events` from the agent's daemon (on the link's reader task).
    pub(crate) fn events(&self, params: SessionsEventsParams) {
        let mut p = self.lock();
        if p.sub != Some(params.subscription_id) {
            return;
        }
        for SessionsChange { rev, event } in params.changes {
            p.rev = Some(rev);
            match event {
                SessionsEvent::SessionUpserted { session } => {
                    self.put(&mut p, session.id, SessionChange::Upsert(session))
                }
                SessionsEvent::SessionRemoved { id } => self.put(&mut p, id, SessionChange::Remove),
                SessionsEvent::SettingsChanged { .. } | SessionsEvent::Unknown => {}
            }
        }
        self.settle(&mut p);
    }

    /// Wakes [`apply`] for new changes, or marks the revision applied when none are pending.
    fn settle(&self, p: &mut Pending) {
        if p.changes.is_empty() {
            p.applied = p.rev;
        } else {
            self.wake.notify_one();
        }
    }

    /// Takes up to `n` pending changes, and the number of drops to warn about.
    fn take(&self, n: usize) -> (Vec<(SessionId, SessionChange)>, u64) {
        let mut p = self.lock();
        let ids: Vec<SessionId> = p.changes.keys().take(n).copied().collect();
        let batch = ids
            .into_iter()
            .filter_map(|id| p.changes.remove(&id).map(|c| (id, c)))
            .collect();
        if p.changes.is_empty() {
            p.applied = p.rev;
        }
        (batch, std::mem::take(&mut p.dropped))
    }

    fn pending(&self) -> usize {
        self.lock().changes.len()
    }
}

/// Moves `agent`'s pending changes into the hub at its feed rate, until the hub is gone.
pub(crate) async fn apply(hub: Weak<Hub>, agent: AgentId, intake: &Intake) {
    let Some(rate) = hub.upgrade().map(|h| h.services.tuning.feed_rate) else {
        return;
    };
    let mut bucket = Bucket::new(rate);
    loop {
        intake.wake.notified().await;
        loop {
            let pending = intake.pending();
            if pending == 0 {
                break;
            }
            let allowed = bucket.take(pending);
            if allowed == 0 {
                tokio::time::sleep(bucket.next_in()).await;
                continue;
            }
            let (batch, dropped) = intake.take(allowed);
            if dropped > 0 {
                tracing::warn!(%agent, dropped, "an agent reported more sessions than it may have");
            }
            let Some(hub) = hub.upgrade() else { return };
            hub.apply_sessions(&agent, batch);
        }
    }
}

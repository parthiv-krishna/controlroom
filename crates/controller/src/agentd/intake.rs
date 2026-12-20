//! One agent's sessions feed on its way into the fleet, bounded and rate-limited (spec §3.1):
//!
//! - the link's reader hands each `sessions.events` (and a subscription's snapshot) to the
//!   intake, which cuts every summary to the bounds first ([`BoundedSummary`]) and keeps only
//!   the latest change per session: at most one pending change per session, and no more
//!   sessions than [`crate::Tuning::max_sessions_per_agent`] (removals may go up to twice that,
//!   so a snapshot can remove every session the agent had);
//! - [`apply`] moves pending changes into the fleet no faster than the agent's
//!   [`crate::Tuning::feed_rate`], so a flooding agent's summaries are coalesced while the other
//!   agents and the fleet carry on.
//!
//! Summaries are sent whole, so coalescing loses nothing a client needs. The feed's revision is
//! taken as applied once nothing is pending; a reconnect resumes from there. Once a
//! subscription's result is applied in full, the agent's feed is in sync
//! ([`Fleet::feed_synced`]): only then does the fleet judge the agent's sessions (the safe point for
//! a restart, `crate::agents`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, Weak};

use controlroom_protocol::Rev;
use controlroom_protocol::agentd::{
    SessionsChange, SessionsEvent, SessionsEventsParams, SessionsSubscribeResult,
};
use controlroom_protocol::ids::{AgentId, SessionId, SubscriptionId};
use controlroom_protocol::session::SessionSummary;
use tokio::sync::Notify;

use crate::fleet::{Fleet, SessionChange};
use crate::limits::{BoundedSummary, Bucket};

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
    /// The revision of the current connection's subscription result, until every change up to
    /// it is applied.
    syncing: Option<Rev>,
    /// Changes dropped since the last warning (the agent sent more sessions than it may have,
    /// or a summary over the bounds).
    dropped: u64,
}

/// One agent's pending session changes.
pub(crate) struct Intake {
    pending: Mutex<Pending>,
    wake: Notify,
    max_sessions: usize,
}

/// A bounded change for `summary`, or `None` if it is refused.
fn upsert(summary: SessionSummary) -> Option<(SessionId, SessionChange)> {
    let id = summary.id;
    BoundedSummary::new(summary).map(|s| (id, SessionChange::Upsert(Box::new(s))))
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

    /// Records a change (`None`: a summary refused for its size), unless that would hold
    /// changes for too many sessions.
    fn put(&self, p: &mut Pending, change: Option<(SessionId, SessionChange)>) {
        let Some((id, change)) = change else {
            p.dropped += 1;
            return;
        };
        let max = match change {
            SessionChange::Upsert(_) => self.max_sessions,
            SessionChange::Remove => 2 * self.max_sessions,
        };
        if p.changes.len() >= max && !p.changes.contains_key(&id) {
            p.dropped += 1;
            return;
        }
        p.changes.insert(id, change);
    }

    /// A new `sessions.subscribe` result (from its response hook, before any of its events).
    /// A snapshot replaces what the fleet has of the agent: the sessions the agent owns (`owned`)
    /// that it lacks are removed.
    pub(crate) fn subscribed(&self, result: SessionsSubscribeResult, owned: BTreeSet<SessionId>) {
        let snapshot = result.snapshot.map(|snapshot| {
            let kept: BTreeSet<SessionId> = snapshot.sessions.iter().map(|s| s.id).collect();
            let upserts: Vec<_> = snapshot.sessions.into_iter().map(upsert).collect();
            (kept, upserts)
        });
        let mut p = self.lock();
        p.sub = Some(result.subscription_id);
        p.syncing = Some(result.rev);
        // Without a snapshot, the changes up to the result's revision follow as events.
        if let Some((kept, upserts)) = snapshot {
            p.rev = Some(result.rev);
            let pending: Vec<SessionId> = p.changes.keys().copied().collect();
            for id in owned.into_iter().chain(pending) {
                if !kept.contains(&id) {
                    self.put(&mut p, Some((id, SessionChange::Remove)));
                }
            }
            for change in upserts {
                self.put(&mut p, change);
            }
        }
        self.settle(&mut p);
    }

    /// `sessions.events` from the agent's daemon (on the link's reader task).
    pub(crate) fn events(&self, params: SessionsEventsParams) {
        if self.lock().sub != Some(params.subscription_id) {
            return;
        }
        let changes: Vec<_> = params
            .changes
            .into_iter()
            .map(|SessionsChange { rev, event }| {
                let change = match event {
                    SessionsEvent::SessionUpserted { session } => Some(upsert(*session)),
                    SessionsEvent::SessionRemoved { id } => Some(Some((id, SessionChange::Remove))),
                    SessionsEvent::SettingsChanged { .. } | SessionsEvent::Unknown => None,
                };
                (rev, change)
            })
            .collect();
        let mut p = self.lock();
        if p.sub != Some(params.subscription_id) {
            return;
        }
        for (rev, change) in changes {
            p.rev = Some(rev);
            if let Some(change) = change {
                self.put(&mut p, change);
            }
        }
        self.settle(&mut p);
    }

    /// The connection is gone: its subscription's result no longer brings the feed in sync.
    pub(crate) fn disconnected(&self) {
        self.lock().syncing = None;
    }

    /// Wakes [`apply`] for new changes or a sync to report, and marks the revision applied when
    /// nothing is pending.
    fn settle(&self, p: &mut Pending) {
        if p.changes.is_empty() {
            p.applied = p.rev;
        }
        if !p.changes.is_empty() || p.syncing.is_some() {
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

    /// Whether every change up to the current subscription's result was just applied (once per
    /// result).
    pub(crate) fn take_synced(&self) -> bool {
        let mut p = self.lock();
        let synced = p.changes.is_empty() && p.syncing.is_some_and(|rev| p.rev >= Some(rev));
        if synced {
            p.syncing = None;
        }
        synced
    }
}

/// Moves `agent`'s pending changes into the fleet at its feed rate, until the fleet is gone.
pub(crate) async fn apply(fleet: Weak<Fleet>, agent: AgentId, intake: &Intake) {
    let Some(rate) = fleet.upgrade().map(|h| h.services.tuning.feed_rate) else {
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
                tracing::warn!(
                    %agent, dropped,
                    "an agent reported more sessions than it may have, or summaries over the bounds"
                );
            }
            let Some(fleet) = fleet.upgrade() else { return };
            fleet.apply_sessions(&agent, batch);
        }
        let Some(fleet) = fleet.upgrade() else { return };
        fleet.feed_synced(&agent, intake);
    }
}

#[cfg(test)]
mod tests {
    use controlroom_protocol::ids::SubscriptionId;

    use super::*;
    use crate::attention::tests::summary;

    fn result(sessions: Vec<SessionSummary>) -> SessionsSubscribeResult {
        serde_json::from_value(serde_json::json!({
            "subscription_id": SubscriptionId::generate(), "rev": 1,
            "snapshot": {"sessions": sessions,
                         "settings": {"idle_timeout_h": 48, "retention": {"delete_closed_after_days": null}}}
        }))
        .unwrap()
    }

    fn session(id: SessionId) -> SessionSummary {
        let mut s = summary();
        s.id = id;
        s
    }

    #[test]
    fn a_snapshot_removes_every_owned_session_it_lacks_even_at_the_cap() {
        let intake = Intake::new(2);
        let owned: BTreeSet<SessionId> = (0..4).map(|_| SessionId::generate()).collect();
        let kept = SessionId::generate();
        intake.subscribed(result(vec![session(kept)]), owned.clone());
        let (batch, dropped) = intake.take(100);
        let removed: BTreeSet<SessionId> = batch
            .iter()
            .filter(|(_, c)| *c == SessionChange::Remove)
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(removed, owned, "every owned session it lacks");
        assert_eq!(dropped, 1, "the upsert past the cap");
    }

    #[test]
    fn summaries_are_bounded_before_they_are_held() {
        let intake = Intake::new(10);
        let subscribed = result(vec![]);
        let sub = subscribed.subscription_id;
        intake.subscribed(subscribed, BTreeSet::new());
        let mut long = session(SessionId::generate());
        long.preview = "x".repeat(1 << 20);
        let mut over = session(SessionId::generate());
        over.last_error = Some("\u{1}".repeat(1 << 20));
        over.preview = "\u{1}".repeat(1 << 20);
        over.title = Some("\u{1}".repeat(1 << 20));
        over.name = Some("\u{1}".repeat(1 << 20));
        over.model_unreachable = Some(controlroom_protocol::session::ModelUnreachable {
            error: "\u{1}".repeat(1 << 20),
            at: controlroom_protocol::UnixMillis(0),
        });
        over.credential_problem = Some(controlroom_protocol::session::CredentialProblem {
            provider: "mock".into(),
            label: "Mock".into(),
            sign_in: false,
            reason: "\u{1}".repeat(1 << 20),
            at: controlroom_protocol::UnixMillis(0),
        });
        let events = |sessions: Vec<SessionSummary>| SessionsEventsParams {
            subscription_id: sub,
            changes: sessions
                .into_iter()
                .enumerate()
                .map(|(n, session)| SessionsChange {
                    rev: Rev(n as u64 + 2),
                    event: SessionsEvent::SessionUpserted {
                        session: Box::new(session),
                    },
                })
                .collect(),
        };
        intake.events(events(vec![long.clone(), over]));
        let (batch, dropped) = intake.take(10);
        assert_eq!(dropped, 1, "the summary still over its size");
        let [(id, SessionChange::Upsert(held))] = &batch[..] else {
            panic!("one upsert: {batch:?}");
        };
        assert_eq!(*id, long.id);
        assert_eq!(held.get().preview.len(), 200);
    }

    #[test]
    fn the_feed_is_in_sync_once_a_subscriptions_result_is_applied() {
        let intake = Intake::new(10);
        assert!(!intake.take_synced(), "nothing subscribed");
        intake.subscribed(
            result(vec![session(SessionId::generate())]),
            BTreeSet::new(),
        );
        assert!(!intake.take_synced(), "a change is pending");
        intake.take(10);
        assert!(intake.take_synced());
        assert!(!intake.take_synced(), "once");
        intake.subscribed(result(vec![]), BTreeSet::new());
        intake.disconnected();
        assert!(!intake.take_synced(), "the connection is gone");

        // A resumed subscription (no snapshot) is in sync once the changes up to its revision,
        // which follow as events, are applied; until then it resumes from where it was.
        let resumed: SessionsSubscribeResult = serde_json::from_value(serde_json::json!({
            "subscription_id": SubscriptionId::generate(), "rev": 3, "snapshot": null
        }))
        .unwrap();
        let sub = resumed.subscription_id;
        intake.subscribed(resumed, BTreeSet::new());
        assert!(!intake.take_synced(), "its changes are still to come");
        assert_eq!(intake.applied_rev(), Some(Rev(1)));
        intake.events(SessionsEventsParams {
            subscription_id: sub,
            changes: (2..=3)
                .map(|rev| SessionsChange {
                    rev: Rev(rev),
                    event: SessionsEvent::SessionRemoved {
                        id: SessionId::generate(),
                    },
                })
                .collect(),
        });
        assert!(!intake.take_synced());
        intake.take(10);
        assert!(intake.take_synced());
        assert_eq!(intake.applied_rev(), Some(Rev(3)));
    }
}

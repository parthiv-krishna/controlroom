//! Pushes waiting to be sent: each waits its delay after the occurrence, and due pushes are
//! held while the owner is active. Each agent has at most [`MAX_WAITING_PER_AGENT`] waiting, so
//! one agent can't fill the queue.
//!
//! The queue lives in memory. After a controller restart it is rebuilt from current attention:
//! the first summary of each session raises its pending requests again (`attention::detect`),
//! and delivery dedup drops what was already sent.

use std::collections::HashMap;

use controlroom_protocol::ids::{AgentId, SessionId};
use tokio::time::Instant;

use crate::attention::AttentionEvent;

/// How many occurrences one agent may have waiting.
pub(crate) const MAX_WAITING_PER_AGENT: usize = 64;

/// The waiting pushes and the presence hold.
#[derive(Debug, Default)]
pub(crate) struct Queue {
    /// When each occurrence is due, and its session's agent.
    due: HashMap<(SessionId, AttentionEvent), (AgentId, Instant)>,
    /// While the owner is active: until when, unless they report input again or leave earlier.
    held_until: Option<Instant>,
}

impl Queue {
    /// Adds an occurrence of `agent`'s session due at `due`; one already waiting keeps its time.
    /// Returns `false` when the agent has too many waiting (the occurrence is dropped).
    pub(crate) fn add(
        &mut self,
        agent: &AgentId,
        session: SessionId,
        event: AttentionEvent,
        due: Instant,
    ) -> bool {
        let key = (session, event);
        if self.due.contains_key(&key) {
            return true;
        }
        let waiting = self.due.values().filter(|(a, _)| a == agent).count();
        if waiting >= MAX_WAITING_PER_AGENT {
            return false;
        }
        self.due.insert(key, (agent.clone(), due));
        true
    }

    /// Keeps only the session's occurrences that `keep` accepts.
    pub(crate) fn retain_session(
        &mut self,
        session: SessionId,
        keep: impl Fn(&AttentionEvent) -> bool,
    ) {
        self.due
            .retain(|(s, event), _| *s != session || keep(event));
    }

    /// Whether any occurrence is due at `now`.
    pub(crate) fn any_due(&self, now: Instant) -> bool {
        self.due.values().any(|(_, due)| *due <= now)
    }

    /// Sets the presence hold, re-evaluated on every look.
    pub(crate) fn set_hold(&mut self, until: Option<Instant>) {
        self.held_until = until;
    }

    /// Takes the occurrences due at `now`, oldest first, with their agents.
    pub(crate) fn take_due(&mut self, now: Instant) -> Vec<(AgentId, SessionId, AttentionEvent)> {
        let mut due: Vec<_> = self
            .due
            .iter()
            .filter(|(_, (_, due))| *due <= now)
            .map(|(key, (agent, due))| (*due, key.clone(), agent.clone()))
            .collect();
        due.sort_by_key(|(due, (session, event), _)| (*due, *session, event.event_key()));
        for (_, key, _) in &due {
            self.due.remove(key);
        }
        due.into_iter()
            .map(|(_, (session, event), agent)| (agent, session, event))
            .collect()
    }

    /// When to look again: the earliest due time, but not before the hold ends.
    pub(crate) fn next_wake(&self) -> Option<Instant> {
        let earliest = self.due.values().map(|(_, due)| *due).min()?;
        Some(self.held_until.map_or(earliest, |held| earliest.max(held)))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use controlroom_protocol::ids::RequestId;

    use super::*;
    use crate::attention::{AttentionKind, Occurrence};

    fn approval(id: &str) -> AttentionEvent {
        AttentionEvent {
            kind: AttentionKind::Approval,
            occurrence: Occurrence::Request(RequestId::new(id)),
        }
    }

    #[test]
    fn occurrences_wait_until_due_and_while_held() {
        let t0 = Instant::now();
        let secs = |s| t0 + Duration::from_secs(s);
        let agent = AgentId::new("agent-alpha");
        let session = SessionId::generate();
        let mut queue = Queue::default();
        assert_eq!(queue.next_wake(), None);
        queue.add(&agent, session, approval("r2"), secs(40));
        queue.add(&agent, session, approval("r1"), secs(30));
        queue.add(&agent, session, approval("r1"), secs(50));
        assert_eq!(queue.next_wake(), Some(secs(30)), "a repeat keeps its time");
        assert!(!queue.any_due(secs(29)));
        assert!(queue.any_due(secs(30)));

        queue.set_hold(Some(secs(100)));
        assert_eq!(queue.next_wake(), Some(secs(100)));
        queue.set_hold(None);
        let taken = queue.take_due(secs(45));
        assert_eq!(
            taken,
            [
                (agent.clone(), session, approval("r1")),
                (agent.clone(), session, approval("r2"))
            ]
        );
        assert_eq!(queue.next_wake(), None);

        queue.add(&agent, session, approval("r3"), secs(60));
        queue.add(&agent, session, approval("r4"), secs(70));
        queue.retain_session(session, |e| *e != approval("r3"));
        queue.retain_session(SessionId::generate(), |_| false);
        assert_eq!(
            queue.next_wake(),
            Some(secs(70)),
            "only the session's own are dropped"
        );
    }

    #[test]
    fn one_agent_cant_fill_the_queue() {
        let (alpha, beta) = (AgentId::new("agent-alpha"), AgentId::new("agent-beta"));
        let now = Instant::now();
        let mut queue = Queue::default();
        let flood = SessionId::generate();
        for i in 0..MAX_WAITING_PER_AGENT {
            assert!(queue.add(&alpha, flood, approval(&format!("r{i}")), now));
        }
        assert!(!queue.add(&alpha, flood, approval("one too many"), now));
        assert!(queue.add(&beta, SessionId::generate(), approval("r0"), now));
        assert_eq!(queue.take_due(now).len(), MAX_WAITING_PER_AGENT + 1);
    }
}

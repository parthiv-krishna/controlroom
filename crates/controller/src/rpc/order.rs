//! The per-connection ordering contract.
//!
//! Requests are read in arrival order. Each gets an ordering key: requests with the same key
//! run one at a time, in arrival order; requests with different keys (or none) run
//! concurrently. Keys:
//!
//! - a session-scoped command (`id`): that session;
//! - the handshake, heartbeat, a sign-in's long poll (`models.login_wait`), a provider test
//!   (`models.test`), `schedules.run_now`, `session.create`, `doctor.report` and `terminal.*`:
//!   none;
//! - everything else (controller data, subscriptions, focus): one shared key.
//!
//! So two edits of the same session's queue, or a task create followed by a task move, are
//! applied in the order they were sent, while a slow command never holds up another session.

use std::collections::HashMap;
use std::sync::Mutex;

use controlroom_protocol::ids::SessionId;
use serde_json::Value;
use tokio::sync::oneshot;

/// What a request is ordered with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum OrderKey {
    Session(SessionId),
    Local,
}

/// The ordering key of a request; `None` runs it unordered.
pub(crate) fn order_key(method: &str, params: &Value) -> Option<OrderKey> {
    if matches!(
        method,
        "hello"
            | "ping"
            | "schedules.run_now"
            | "models.login_wait"
            | "models.test"
            | "session.create"
            | "doctor.report"
            | "terminal.open"
            | "terminal.list"
            | "terminal.close"
    ) {
        return None;
    }
    let session: Option<SessionId> = params
        .get("id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse().ok());
    Some(session.map_or(OrderKey::Local, OrderKey::Session))
}

/// Hands out turns per key in arrival order.
#[derive(Default)]
pub(crate) struct Sequencer {
    tails: Mutex<HashMap<OrderKey, oneshot::Receiver<()>>>,
}

/// One request's place in its key's line; dropping it lets the next one run.
pub(crate) struct Turn {
    previous: Option<oneshot::Receiver<()>>,
    _done: Option<oneshot::Sender<()>>,
}

impl Turn {
    /// Waits until every earlier request with the same key has finished.
    pub(crate) async fn ready(&mut self) {
        if let Some(previous) = self.previous.take() {
            // The sender is dropped (never sent) when the previous request ends.
            let _ = previous.await;
        }
    }
}

impl Sequencer {
    /// Takes the next turn for `key`; call in arrival order.
    pub(crate) fn enter(&self, key: Option<OrderKey>) -> Turn {
        let Some(key) = key else {
            return Turn {
                previous: None,
                _done: None,
            };
        };
        let (done, next) = oneshot::channel();
        let mut tails = self.tails.lock().unwrap_or_else(|p| p.into_inner());
        let previous = tails.insert(key, next);
        Turn {
            previous,
            _done: Some(done),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;

    #[test]
    fn keys_follow_the_params() {
        let s = SessionId::generate();
        assert_eq!(
            order_key("queue.edit", &json!({"id": s})),
            Some(OrderKey::Session(s))
        );
        assert_eq!(order_key("session.create", &json!({})), None);
        assert_eq!(order_key("tasks.move", &json!({})), Some(OrderKey::Local));
        assert_eq!(order_key("models.login_wait", &json!({})), None);
    }

    #[tokio::test]
    async fn same_key_runs_in_arrival_order() {
        let seq = Sequencer::default();
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut handles = Vec::new();
        for i in 0..5 {
            let mut turn = seq.enter(Some(OrderKey::Local));
            let log = log.clone();
            handles.push(tokio::spawn(async move {
                // Later requests are ready sooner; the turn still orders them.
                tokio::task::yield_now().await;
                turn.ready().await;
                log.lock().unwrap().push(i);
                if i == 0 {
                    tokio::task::yield_now().await;
                }
                drop(turn);
            }));
        }
        // An unordered request never waits.
        seq.enter(None).ready().await;
        for h in handles.into_iter().rev() {
            h.await.unwrap();
        }
        assert_eq!(*log.lock().unwrap(), [0, 1, 2, 3, 4]);
    }
}

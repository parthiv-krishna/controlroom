//! pi's agent dir and the credentials behind it (spec §6.6, §11.2; R11, R13).
//!
//! **Changes.** A running agent keeps the agent dir of its launch (its providers and stand-ins).
//! The agent daemon writes a new agent dir only when its content changes, and then tells the
//! runtime ([`crate::Runtime::agent_dir_changed`]), which records when, persisted in the store's
//! `kv` table: an agent started before is stale and is replaced at its next safe point (see
//! `heal`). Keys rotating or tokens refreshing change nothing here: the egress injects them.
//!
//! **Problems.** When the egress can't produce an account's credential (signed out, a refresh
//! failing, the accounts service unreachable), it answers the model request with a 503 marked as
//! a credential problem, which pi reports as the run's error ([`credential_problem`]). That is
//! no connection error: no restart helps, so the session shows `credential_problem` until a run
//! completes (see `heal`).

use controlroom_protocol::ids::UnixMillis;
use serde::{Deserialize, Serialize};

use crate::core::Core;
use crate::store::Store;

/// The `kv` key of [`AgentDirChanges`].
const KEY: &str = "agent_dir_changes";

/// What the egress puts in the body of a credential problem's 503, followed by the account (or
/// route) and the reason: `controlroom egress: no credential for <name>: <reason>`.
pub const CREDENTIAL_PROBLEM_MARKER: &str = "controlroom egress: no credential for ";

/// When pi's agent dir last changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AgentDirChanges {
    changed_at: Option<UnixMillis>,
}

impl AgentDirChanges {
    /// The stored changes; none when nothing was stored yet.
    pub(crate) fn load(store: &Store) -> rusqlite::Result<Self> {
        Ok(store.kv_get(KEY)?.unwrap_or_default())
    }

    pub(crate) fn save(&self, store: &Store) -> rusqlite::Result<()> {
        store.kv_set(KEY, self)
    }

    /// Whether the agent dir changed after an agent started at `since`.
    pub(crate) fn changed_after(&self, since: UnixMillis) -> bool {
        self.changed_at.is_some_and(|at| at > since)
    }
}

impl Core {
    /// pi's agent dir changed now: running agents launched before are stale.
    pub(crate) fn agent_dir_changed(&mut self) {
        let now = self.clock.now();
        self.agent_dir_mut().changed_at = Some(now);
    }
}

/// The account (or route) and the reason of a run's error that is the egress's credential
/// problem, if it is one. pi reports the 503's body in the error (each SDK wraps it its own way),
/// so the marker is looked for anywhere in it.
pub(crate) fn credential_problem(error: &str) -> Option<(String, String)> {
    let at = error.find(CREDENTIAL_PROBLEM_MARKER)?;
    let rest = &error[at + CREDENTIAL_PROBLEM_MARKER.len()..];
    let name_len = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .unwrap_or(rest.len());
    let (name, rest) = rest.split_at(name_len);
    if name.is_empty() {
        return None;
    }
    let reason = rest
        .strip_prefix(": ")
        .map(|r| r.split(['"', '\n']).next().unwrap_or(r))
        .map(|r| r.trim_end_matches('\\').trim())
        .filter(|r| !r.is_empty())
        .unwrap_or("no credential");
    Some((name.to_owned(), reason.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changes_after_the_start_count() {
        let changes = AgentDirChanges {
            changed_at: Some(UnixMillis(20)),
        };
        assert!(changes.changed_after(UnixMillis(15)));
        assert!(!changes.changed_after(UnixMillis(20)));
        assert!(!AgentDirChanges::default().changed_after(UnixMillis(0)));
    }

    #[test]
    fn the_egress_marker_is_found_however_the_sdk_wraps_it() {
        let reason =
            "the OAuth token of provider openai-codex could not be refreshed: fetch failed";
        for error in [
            format!("503 controlroom egress: no credential for openai-codex: {reason}"),
            format!(
                "503 {{\"error\":{{\"type\":\"credential_problem\",\"message\":\"controlroom egress: no credential for openai-codex: {reason}\"}}}}"
            ),
            format!("Codex error: controlroom egress: no credential for openai-codex: {reason}\n"),
        ] {
            assert_eq!(
                credential_problem(&error),
                Some(("openai-codex".to_owned(), reason.to_owned())),
                "{error}"
            );
        }
        assert_eq!(
            credential_problem("503 controlroom egress: no credential for forge"),
            Some(("forge".to_owned(), "no credential".to_owned()))
        );
        assert_eq!(credential_problem("503 Service Unavailable"), None);
        assert_eq!(credential_problem("Connection error."), None);
    }
}

//! Credential changes and problems (spec §11.3).
//!
//! A running agent keeps the credential routes, accounts and model policy of its launch. The
//! runtime records when each provider's credential or route last changed in Settings › Models
//! (the agent daemon reports it with [`crate::Runtime::credentials_changed`]) and when each
//! profile's model policy last changed (`profiles.report`), persisted in the store's `kv`
//! table; an agent started before a change is stale and is replaced at its next safe point
//! (see `heal`).
//!
//! Credential problems are the other case: the agent's routes are current, but the agent
//! daemon's token broker can't produce the provider's credential (a sign-in whose refresh
//! fails, a key that can't be read), so nono fails the requests before they leave. The broker
//! reports each session's problem and its end ([`crate::Runtime::credential_served`]); the
//! summary carries it (`credential_problem`) so the session says why its requests fail.

use std::collections::BTreeMap;

use controlroom_protocol::ids::{ProfileId, SessionId, UnixMillis};
use controlroom_protocol::session::CredentialProblem;
use serde::{Deserialize, Serialize};

use crate::core::Core;
use crate::store::Store;

/// The `kv` key of [`CredentialChanges`].
const KEY: &str = "credential_changes";

/// When credentials and model policies last changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct CredentialChanges {
    /// By provider (account) id: its key, sign-in or gateway in Settings › Models.
    providers: BTreeMap<String, UnixMillis>,
    /// By profile: its model policy (the accounts it admits).
    profiles: BTreeMap<ProfileId, UnixMillis>,
}

impl CredentialChanges {
    /// The stored changes; none when nothing was stored yet.
    pub(crate) fn load(store: &Store) -> rusqlite::Result<Self> {
        Ok(store.kv_get(KEY)?.unwrap_or_default())
    }

    pub(crate) fn save(&self, store: &Store) -> rusqlite::Result<()> {
        store.kv_set(KEY, self)
    }

    /// Whether what an agent started at `since` depends on changed after it: the credential or
    /// route of any provider (the agent may switch models), or `profile`'s policy.
    pub(crate) fn changed_after(&self, profile: Option<ProfileId>, since: UnixMillis) -> bool {
        let provider_changed = self.providers.values().any(|at| *at > since);
        let policy_changed = profile
            .and_then(|id| self.profiles.get(&id))
            .is_some_and(|at| *at > since);
        provider_changed || policy_changed
    }
}

impl Core {
    /// Settings › Models changed the credentials or routes of `providers` now: running agents
    /// launched before are stale.
    pub(crate) fn credentials_changed(&mut self, providers: &[String]) {
        let now = self.clock.now();
        let changes = self.credentials_mut();
        for provider in providers {
            changes.providers.insert(provider.clone(), now);
        }
    }

    /// Records the profiles whose model policy differs from the last report (a profile new to
    /// the report counts: before it, its sessions were admitted nothing).
    pub(crate) fn policies_changed(&mut self, profiles: &[ProfileId]) {
        let now = self.clock.now();
        let changes = self.credentials_mut();
        for id in profiles {
            changes.profiles.insert(*id, now);
        }
    }

    /// The token broker's verdict on `provider`'s credential for session `id`: `problem`, or
    /// `None` once it was served again (which ends only a problem with that provider).
    pub(crate) fn credential_served(
        &mut self,
        id: SessionId,
        provider: &str,
        problem: Option<CredentialProblem>,
    ) {
        let changed = match problem {
            Some(problem) => {
                let same = self.credential_problems.get(&id).is_some_and(|open| {
                    open.provider == problem.provider && open.reason == problem.reason
                });
                self.credential_problems.insert(id, problem);
                !same
            }
            None => {
                let open = self.credential_problems.get(&id);
                let ends = open.is_some_and(|p| p.provider == provider);
                if ends {
                    self.credential_problems.remove(&id);
                }
                ends
            }
        };
        if changed && self.sessions.contains_key(&id) {
            self.touch(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changes_after_the_start_count() {
        let profile = ProfileId::generate();
        let mut changes = CredentialChanges::default();
        changes.providers.insert("anthropic".into(), UnixMillis(20));
        changes.profiles.insert(profile, UnixMillis(10));
        assert!(changes.changed_after(None, UnixMillis(15)));
        assert!(!changes.changed_after(None, UnixMillis(20)));
        assert!(changes.changed_after(Some(profile), UnixMillis(5)));
        assert!(!changes.changed_after(Some(profile), UnixMillis(25)));
        assert!(!changes.changed_after(Some(ProfileId::generate()), UnixMillis(20)));
    }
}

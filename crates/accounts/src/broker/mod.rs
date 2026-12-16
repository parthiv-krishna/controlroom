//! The token broker (spec §11.3): the accounts service holds each OAuth sign-in's access token in
//! memory and is its only refresher; the egress processes (through the credentials socket) and
//! the provider tests read the cached token.
//!
//! Each sign-in (a provider's first account in the service's pi `auth.json`, each added account
//! in its own) is an [`account`] whose token is kept fresh ahead of expiry by one background
//! refresher: no Node, no lock and no refresh on the request path, unless the token can't serve
//! the request yet. Settings › Models shows each sign-in's last refresh and failure
//! ([`Health`]).
//!
//! Tokens stay in memory and in the credentials socket's answers only; they are never logged.

mod account;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use controlroom_credentials::AbsPath;
use serde_json::Value;

use self::account::Account;
pub use self::account::Health;
use crate::credential::{OAuthSource, StoredToken};

/// The broker's timings.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Refresh this long before a token expires (at most half its lifetime).
    pub lead: Duration,
    /// How long a request waits for a refresh it needs.
    pub request_wait: Duration,
    /// How long the helper may take, waiting for pi's lock included.
    pub helper_timeout: Duration,
    /// How often the refreshers look at `auth.json` for sign-ins and refreshes made elsewhere.
    pub poll: Duration,
    /// The first retry after a failed refresh; it doubles up to `max_backoff`.
    pub backoff: Duration,
    /// The longest wait between retries.
    pub max_backoff: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            lead: Duration::from_secs(15 * 60),
            request_wait: Duration::from_secs(10),
            helper_timeout: Duration::from_secs(45),
            poll: Duration::from_secs(5),
            backoff: Duration::from_secs(10),
            max_backoff: Duration::from_secs(5 * 60),
        }
    }
}

/// What the broker needs.
pub struct BrokerConfig {
    /// The bundle's OAuth helper (`controlroom-pi-oauth`), when there is one.
    pub helper: Option<AbsPath>,
    /// Its timings.
    pub timing: Timing,
}

/// The token broker (see the module docs). Cheap to clone.
#[derive(Clone)]
pub struct Broker {
    inner: Arc<Inner>,
}

struct Inner {
    config: BrokerConfig,
    accounts: Mutex<BTreeMap<OAuthSource, Arc<Account>>>,
}

impl Broker {
    /// A broker without sign-ins yet.
    pub fn new(config: BrokerConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                accounts: Mutex::new(BTreeMap::new()),
            }),
        }
    }

    /// Keeps `source`'s token fresh from now on (a sign-in found at startup or added later).
    pub fn watch(&self, source: &OAuthSource) {
        self.account(source);
    }

    /// `source`'s refresh state for Settings › Models.
    pub fn health(&self, source: &OAuthSource) -> Health {
        self.account(source).health()
    }

    /// `source`'s access token, valid for at least `valid_for_secs` (refreshed first if needed).
    /// Errors never contain token material.
    pub async fn token(
        &self,
        source: &OAuthSource,
        valid_for_secs: u32,
    ) -> Result<StoredToken, String> {
        self.account(source).token(valid_for_secs).await
    }

    /// The sign-in at `source`, created (and its refresher started, in a runtime) on first use.
    fn account(&self, source: &OAuthSource) -> Arc<Account> {
        let mut accounts = lock(&self.inner.accounts);
        if let Some(account) = accounts.get(source) {
            return account.clone();
        }
        let account = Arc::new(Account::new(
            source.clone(),
            self.inner.config.timing,
            self.inner.config.helper.clone(),
        ));
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(account.clone().keep_fresh());
        }
        accounts.insert(source.clone(), account.clone());
        account
    }
}

/// The sign-ins in the pi `auth.json` of each of `dirs`.
pub fn sign_ins(dirs: impl IntoIterator<Item = AbsPath>) -> Vec<OAuthSource> {
    dirs.into_iter()
        .flat_map(|dir| {
            oauth_providers(&dir)
                .into_iter()
                .map(move |provider| OAuthSource {
                    agent_dir: dir.clone(),
                    provider,
                })
        })
        .collect()
}

/// The providers with an OAuth credential in `dir`'s `auth.json`.
fn oauth_providers(dir: &AbsPath) -> Vec<String> {
    let Ok(bytes) = std::fs::read(dir.join("auth.json").as_path()) else {
        return Vec::new();
    };
    let Ok(Value::Object(auth)) = serde_json::from_slice(&bytes) else {
        return Vec::new();
    };
    auth.into_iter()
        .filter(|(_, e)| e.get("type").and_then(Value::as_str) == Some("oauth"))
        .map(|(provider, _)| provider)
        .collect()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

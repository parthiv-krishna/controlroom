//! The token broker (spec §11.3): the agent daemon holds each OAuth sign-in's access token in
//! memory and is its only refresher; sessions read the cached token.
//!
//! `controlroom-agentd credential <session> <provider>` asks the running agent daemon over
//! [`socket`]. The broker answers from the session's
//! credential manifest:
//!
//! - an OAuth sign-in (the default sign-ins in the agent daemon's pi `auth.json`, and each
//!   account added in Settings › Models with its own) from its [`account`]'s cache, kept fresh
//!   ahead of expiry by one background refresher per sign-in: no Node, no lock and no refresh
//!   on the request path, unless the token can't serve the request yet;
//! - an API key or a pasted token as `controlroom-agentd credential` itself would resolve it
//!   (nothing to refresh; the same path for uniformity).
//!
//! When a session's credential can't be produced, the broker tells the runtime, which pins the
//! problem on the session (`credential_problem`) until the provider's credential is served
//! again; Settings › Models shows each sign-in's last refresh and failure ([`Health`]).
//! `models.test` goes through [`Broker::credential`] with the validity a session asks for, so
//! it can't pass while sessions fail.
//!
//! Tokens stay in memory and on the socket's answers only; they are never logged.

mod account;
pub mod socket;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use controlroom_credentials::credential::{
    CredentialManifest, CredentialSource, OAuthSource, Secret, credential_source, load_manifest,
    resolve_key,
};
use controlroom_credentials::{AbsPath, Name, SessionId, SessionLayout};
use controlroom_protocol::UnixMillis;
use controlroom_protocol::session::CredentialProblem;
use serde_json::Value;

use self::account::Account;
pub use self::account::Health;
use crate::config::credentials as credentials_config;
use crate::dirs::{Dirs, home};
use crate::launch::find_program;
use crate::shell::login_shell;

/// Finds the bundle's OAuth helper (`controlroom-pi-oauth`), when there is one.
pub type HelperLookup = Arc<dyn Fn() -> Option<AbsPath> + Send + Sync>;

/// Told a session's credential problem with a provider (account id), or its end (`None`).
pub type ProblemReport = Arc<
    dyn Fn(controlroom_protocol::ids::SessionId, &str, Option<CredentialProblem>) + Send + Sync,
>;

/// A provider's (account's) display name, e.g. `ChatGPT (Codex)`.
pub type Labels = Arc<dyn Fn(&str) -> String + Send + Sync>;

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
    /// The agent daemon's state dir (the sessions' credential manifests).
    pub state_dir: AbsPath,
    /// The OAuth helper.
    pub helper: HelperLookup,
    /// Its timings.
    pub timing: Timing,
    /// Where sessions' credential problems go (the runtime), if anywhere.
    pub report: Option<ProblemReport>,
    /// Display names for the problems.
    pub labels: Labels,
}

/// Why a credential can't be served. Never contains credential material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// What went wrong.
    pub message: String,
    /// It is a sign-in (else a key or a pasted token).
    pub sign_in: bool,
}

/// The token broker (see the module docs). Cheap to clone.
#[derive(Clone)]
pub struct Broker {
    inner: Arc<Inner>,
}

pub(super) struct Inner {
    config: BrokerConfig,
    accounts: Mutex<BTreeMap<OAuthSource, Arc<Account>>>,
    /// The sessions told about a problem: by session and provider, the sign-in (if any).
    reported: Mutex<BTreeMap<(SessionId, String), Option<OAuthSource>>>,
}

impl Broker {
    /// A broker without sign-ins yet.
    pub fn new(config: BrokerConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                accounts: Mutex::new(BTreeMap::new()),
                reported: Mutex::new(BTreeMap::new()),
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

    /// `provider`'s credential as the session with `manifest` gets it: an OAuth token valid for
    /// at least `valid_for_secs`, or its key.
    pub async fn credential(
        &self,
        manifest: &CredentialManifest,
        provider: &Name,
        valid_for_secs: u32,
    ) -> Result<Secret, Failure> {
        match credential_source(manifest, provider) {
            CredentialSource::OAuth(source) => self
                .account(&source)
                .token(valid_for_secs)
                .await
                .map_err(|message| Failure {
                    message,
                    sign_in: true,
                }),
            CredentialSource::Key => {
                let (manifest, provider) = (manifest.clone(), provider.clone());
                tokio::task::spawn_blocking(move || resolve_key(&manifest, &provider))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))
                    .map_err(|message| Failure {
                        message,
                        sign_in: false,
                    })
            }
        }
    }

    /// `provider`'s credential for `session` (its credential manifest), for
    /// `controlroom-agentd credential`.
    /// A failure is pinned on the session until the provider's credential is served again.
    pub async fn session_credential(
        &self,
        session: &SessionId,
        provider: &Name,
        valid_for_secs: u32,
    ) -> Result<Secret, String> {
        let layout = SessionLayout::new(&self.inner.config.state_dir, session);
        let manifest = load_manifest(&layout).map_err(|e| e.to_string())?;
        let result = self.credential(&manifest, provider, valid_for_secs).await;
        let source = match credential_source(&manifest, provider) {
            CredentialSource::OAuth(source) => Some(source),
            CredentialSource::Key => None,
        };
        self.inner
            .report(session, provider.as_str(), source, result.as_ref().err());
        result.map_err(|f| f.message)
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
            Arc::downgrade(&self.inner),
        ));
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(account.clone().keep_fresh());
        }
        accounts.insert(source.clone(), account.clone());
        account
    }
}

impl Inner {
    /// Tells the runtime about a session's failure, or the end of one it was told about.
    fn report(
        &self,
        session: &SessionId,
        provider: &str,
        source: Option<OAuthSource>,
        failure: Option<&Failure>,
    ) {
        let Some(report) = &self.config.report else {
            return;
        };
        let Ok(id) = session.as_str().parse() else {
            return;
        };
        let key = (session.clone(), provider.to_owned());
        match failure {
            Some(failure) => {
                lock(&self.reported).insert(key, source);
                let problem = CredentialProblem {
                    provider: provider.to_owned(),
                    label: (self.config.labels)(provider),
                    sign_in: failure.sign_in,
                    reason: failure.message.clone(),
                    at: UnixMillis::now(),
                };
                report(id, provider, Some(problem));
            }
            None => {
                if lock(&self.reported).remove(&key).is_some() {
                    report(id, provider, None);
                }
            }
        }
    }

    /// `source` produces tokens again: the problems reported for it end.
    fn recovered(&self, source: &OAuthSource) {
        let Some(report) = &self.config.report else {
            return;
        };
        let ended: Vec<(SessionId, String)> = {
            let mut reported = lock(&self.reported);
            let ended: Vec<_> = reported
                .iter()
                .filter(|(_, s)| s.as_ref() == Some(source))
                .map(|(key, _)| key.clone())
                .collect();
            for key in &ended {
                reported.remove(key);
            }
            ended
        };
        for (session, provider) in ended {
            if let Ok(id) = session.as_str().parse() {
                report(id, &provider, None);
            }
        }
    }
}

/// The OAuth helper of the agent daemon's configuration (`credentials.toml` `oauth_helper`),
/// looked up until found.
pub fn helper_lookup(dirs: Dirs) -> HelperLookup {
    let found: Mutex<Option<AbsPath>> = Mutex::new(None);
    Arc::new(move || {
        let mut found = lock(&found);
        if found.is_none() {
            let credential_settings = credentials_config::load(&dirs)
                .value
                .resolve(home().as_ref(), &dirs.pi_agent_dir())
                .ok()?;
            *found = find_program(&login_shell(), &credential_settings.oauth_helper).ok();
        }
        found.clone()
    })
}

/// The sign-ins the agent daemon has: OAuth credentials in its pi `auth.json` and in each added
/// account's (`<state>/models/accounts/<id>/auth.json`).
pub fn sign_ins(dirs: &Dirs) -> Vec<OAuthSource> {
    let agent_dir = credentials_config::load(dirs)
        .value
        .resolve(home().as_ref(), &dirs.pi_agent_dir())
        .ok()
        .and_then(|s| s.agent_dir.user_agent_dir);
    let accounts = std::fs::read_dir(dirs.models().join("accounts").as_path())
        .into_iter()
        .flatten()
        .filter_map(|entry| AbsPath::from_path(&entry.ok()?.path()).ok());
    let dirs: BTreeSet<AbsPath> = agent_dir.into_iter().chain(accounts).collect();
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

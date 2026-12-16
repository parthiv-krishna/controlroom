//! Server-side credential lookup for `controlroom-agentd credential <session> <provider>`
//! (§11.3).
//!
//! `controlroom-agentd credential` prints a provider's real credential for a session, for the
//! injection into requests on the provider's route ([`crate::route`]). A session's
//! [`CredentialManifest`] (written next to, not inside, the session's agent dir) says where
//! each provider's real credential comes from ([`credential_source`]), so it never enters the
//! agent's files:
//!
//! - API keys and pasted tokens, resolved from the user's real pi config as pi would, else
//!   from the [`KeyStore`] ([`resolve_key`]);
//! - OAuth access tokens in pi's `auth.json` (the user's real one or, for an account added in
//!   Settings › Models, the account's own: [`OAuthAccount`], so refreshes never cross
//!   accounts), refreshed by pi itself through the bundle's helper ([`refresh_oauth_token`]);
//! - [`lock`]: pi's `auth.json` lock and taking over a stale one.
//!
//! The agent daemon's token broker serves these to sessions; [`resolve_credential`] is the
//! direct path `controlroom-agentd credential` falls back to when the broker can't be reached.

mod api_key;
mod key_store;
pub mod lock;
mod oauth;
mod process;

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use api_key::{models_api_key_providers, resolve_api_key, resolve_config_value};
pub use key_store::{KeyStore, StoredKeys, resolve_stored_key};
pub use oauth::{OAuthSource, StoredToken, read_stored_token, refresh_oauth_token};

use crate::layout::SessionLayout;
use crate::names::Name;
use crate::paths::AbsPath;

/// Written by the agent-dir builder; tells the helper where the real config lives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialManifest {
    /// The user's real pi agent dir.
    pub agent_dir: AbsPath,
    /// Providers configured with API keys.
    pub api_key_providers: Vec<String>,
    /// Providers configured with OAuth tokens (in the real `auth.json`).
    #[serde(default)]
    pub oauth_providers: Vec<String>,
    /// The OAuth helper (`controlroom-pi-oauth`), when one is configured.
    #[serde(default)]
    pub oauth_helper: Option<AbsPath>,
    /// API keys added in Settings › Models (the user's own config wins on a clash).
    #[serde(default)]
    pub stored_keys: Option<StoredKeys>,
    /// Accounts added in Settings › Models that are signed in, by their provider id (e.g.
    /// `anthropic-work`): each has its own `auth.json`.
    #[serde(default)]
    pub oauth_accounts: BTreeMap<String, OAuthAccount>,
}

/// An account's own sign-in: pi's `auth.json` in a directory of its own, holding the OAuth
/// credential under the provider pi signed in to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthAccount {
    /// The account's directory (its `auth.json`, refreshed under pi's lock).
    pub agent_dir: AbsPath,
    /// The provider pi signed in to (e.g. `anthropic` for the account `anthropic-work`).
    pub provider: String,
}

/// How much longer than a route caches it a captured OAuth token must stay valid.
pub const TOKEN_VALIDITY_MARGIN_SECS: u32 = 300;

/// How long a captured token must stay valid when a route caches it for `cache_ttl_secs`: what
/// `controlroom-agentd credential --valid-for-secs` asks for.
pub fn capture_validity_secs(cache_ttl_secs: u32) -> u32 {
    cache_ttl_secs + TOKEN_VALIDITY_MARGIN_SECS
}

/// A resolved credential. `Debug` does not print it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a credential.
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The credential. Write it only to the helper's stdout.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// Why no credential was produced. Messages never contain key or token material.
#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    /// The session has no manifest (not built, or no user agent dir).
    #[error("no credential manifest for this session: {0}")]
    NoManifest(String),
    /// The provider has no credential in this session.
    #[error(
        "provider {0} has no API key or sign-in in this session (Settings › Models, or the \
         server's config)"
    )]
    UnknownProvider(String),
    /// The configured value could not be resolved (missing env var, failing command).
    #[error("the API key of provider {0} could not be resolved")]
    Unresolved(String),
    /// An OAuth provider, but no helper to refresh its token.
    #[error(
        "provider {0} uses OAuth, which needs the controlroom-pi bundle's controlroom-pi-oauth \
         (credentials.toml `oauth_helper`)"
    )]
    NoOAuthHelper(String),
    /// The OAuth helper failed.
    #[error("the OAuth token of provider {provider} could not be refreshed: {problem}")]
    OAuth {
        /// The provider.
        provider: String,
        /// The helper's message.
        problem: String,
    },
    /// A config file could not be read or parsed.
    #[error("{path}: {problem}")]
    Config {
        /// The file.
        path: String,
        /// What went wrong.
        problem: String,
    },
}

/// Reads the manifest of `layout`'s session.
pub fn load_manifest(layout: &SessionLayout) -> Result<CredentialManifest, CredentialError> {
    let path = layout.credential_manifest();
    let bytes = std::fs::read(path.as_path())
        .map_err(|e| CredentialError::NoManifest(format!("{path}: {e}")))?;
    serde_json::from_slice(&bytes).map_err(|e| CredentialError::Config {
        path: path.to_string(),
        problem: e.to_string(),
    })
}

/// Where a session's provider credential comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialSource {
    /// An OAuth sign-in, refreshed by pi.
    OAuth(OAuthSource),
    /// An API key or a pasted token, never refreshed ([`resolve_key`]).
    Key,
}

/// Where `provider`'s credential comes from: OAuth if the user's `auth.json` stores OAuth for it
/// (pi prefers a stored credential) or it is a signed-in account, else a key.
pub fn credential_source(manifest: &CredentialManifest, provider: &Name) -> CredentialSource {
    let name = provider.as_str();
    if manifest.oauth_providers.iter().any(|p| p == name) {
        CredentialSource::OAuth(OAuthSource {
            agent_dir: manifest.agent_dir.clone(),
            provider: name.to_owned(),
        })
    } else if let Some(account) = manifest.oauth_accounts.get(name) {
        CredentialSource::OAuth(OAuthSource {
            agent_dir: account.agent_dir.clone(),
            provider: account.provider.clone(),
        })
    } else {
        CredentialSource::Key
    }
}

/// `provider`'s key: from the user's config, else from the key store.
pub fn resolve_key(
    manifest: &CredentialManifest,
    provider: &Name,
) -> Result<Secret, CredentialError> {
    if manifest
        .api_key_providers
        .iter()
        .any(|p| p == provider.as_str())
    {
        resolve_api_key(manifest, provider)
    } else if let Some(stored) = &manifest.stored_keys {
        resolve_stored_key(stored, provider.as_str())
    } else {
        Err(CredentialError::UnknownProvider(provider.to_string()))
    }
}

/// `provider`'s credential without the agent daemon: its key, or an OAuth access token valid
/// for at least `valid_for_secs`, refreshed through the manifest's helper, which gives up after
/// `timeout`.
pub fn resolve_credential(
    manifest: &CredentialManifest,
    provider: &Name,
    valid_for_secs: u32,
    timeout: Duration,
) -> Result<Secret, CredentialError> {
    match credential_source(manifest, provider) {
        CredentialSource::OAuth(source) => {
            let helper = manifest
                .oauth_helper
                .as_ref()
                .ok_or_else(|| CredentialError::NoOAuthHelper(provider.to_string()))?;
            refresh_oauth_token(helper, &source, provider.as_str(), valid_for_secs, timeout)
        }
        CredentialSource::Key => resolve_key(manifest, provider),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::SessionId;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn manifest_round_trip() {
        let t = tempfile::tempdir().unwrap();
        let state = AbsPath::from_path(t.path()).unwrap();
        let layout = SessionLayout::new(
            &state,
            &SessionId::new("01HZY3K4M5N6P7Q8R9S0T1V2W3").unwrap(),
        );
        assert!(matches!(
            load_manifest(&layout),
            Err(CredentialError::NoManifest(_))
        ));
        std::fs::create_dir_all(layout.root().as_path()).unwrap();
        let m = CredentialManifest {
            agent_dir: AbsPath::new("/home/alice/.pi/agent").unwrap(),
            api_key_providers: vec!["gateway".into()],
            oauth_providers: vec!["sub".into()],
            oauth_helper: Some(
                AbsPath::new("/nix/store/aaaa-controlroom-pi/bin/controlroom-pi-oauth").unwrap(),
            ),
            stored_keys: None,
            oauth_accounts: Default::default(),
        };
        std::fs::write(
            layout.credential_manifest().as_path(),
            serde_json::to_vec(&m).unwrap(),
        )
        .unwrap();
        assert_eq!(load_manifest(&layout).unwrap(), m);
    }

    #[test]
    fn oauth_wins_over_an_api_key() {
        let t = tempfile::tempdir().unwrap();
        let m = CredentialManifest {
            agent_dir: AbsPath::from_path(t.path()).unwrap(),
            api_key_providers: vec!["sub".into()],
            oauth_providers: vec!["sub".into()],
            oauth_helper: None,
            stored_keys: None,
            oauth_accounts: Default::default(),
        };
        let sub = Name::new("sub").unwrap();
        assert!(matches!(
            resolve_credential(&m, &sub, 600, SECOND),
            Err(CredentialError::NoOAuthHelper(_))
        ));
    }

    #[test]
    fn the_user_config_wins_over_stored_keys() {
        let t = tempfile::tempdir().unwrap();
        let dir = AbsPath::from_path(t.path()).unwrap();
        std::fs::write(
            t.path().join("models.json"),
            r#"{"providers": {"gateway": {"apiKey": "from-models"}}}"#,
        )
        .unwrap();
        let mut store = KeyStore::default();
        store.insert("gateway", "from-store");
        store.insert("anthropic", "stored-key");
        store.save(&dir.join("keys.json")).unwrap();
        let m = CredentialManifest {
            agent_dir: dir.clone(),
            api_key_providers: vec!["gateway".into()],
            oauth_providers: Vec::new(),
            oauth_helper: None,
            stored_keys: Some(StoredKeys {
                path: dir.join("keys.json"),
                providers: vec!["anthropic".into()],
            }),
            oauth_accounts: Default::default(),
        };
        let get = |p: &str| resolve_credential(&m, &Name::new(p).unwrap(), 600, SECOND);
        assert_eq!(get("gateway").unwrap().expose(), "from-models");
        assert_eq!(get("anthropic").unwrap().expose(), "stored-key");
        assert!(matches!(
            get("openai"),
            Err(CredentialError::UnknownProvider(_))
        ));
    }

    #[test]
    fn older_manifests_have_no_oauth() {
        let m: CredentialManifest = serde_json::from_str(
            r#"{"agent_dir": "/home/alice/.pi/agent", "api_key_providers": ["gateway"]}"#,
        )
        .unwrap();
        assert!(m.oauth_providers.is_empty() && m.oauth_helper.is_none());
    }
}

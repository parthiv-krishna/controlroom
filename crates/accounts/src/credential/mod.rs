//! Where an account's real credential comes from (spec §11.3):
//!
//! - API keys and pasted tokens in the [`KeyStore`];
//! - OAuth access tokens in pi's `auth.json` (the accounts service's own for a provider's first
//!   account, an added account's in its own directory: [`OAuthSource`], so refreshes never cross
//!   accounts), refreshed by pi itself through the bundle's helper ([`refresh_oauth_token`]);
//! - [`lock`]: pi's `auth.json` lock and taking over a stale one.
//!
//! The token broker (`crate::broker`) keeps the OAuth tokens fresh and serves them.

mod key_store;
pub mod lock;
mod oauth;
mod process;

use std::fmt;

pub use key_store::KeyStore;
pub use oauth::{OAuthSource, StoredToken, read_stored_token, refresh_oauth_token};

/// How much longer than a route caches it a served OAuth token must stay valid.
pub const TOKEN_VALIDITY_MARGIN_SECS: u32 = 300;

/// How long a served token must stay valid when a route caches it for `cache_ttl_secs`: what
/// the egress asks for.
pub const fn capture_validity_secs(cache_ttl_secs: u32) -> u32 {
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

    /// The credential. Write it only where it is injected (the credentials socket's answer, a
    /// test request).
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
    /// The OAuth helper failed.
    #[error("the OAuth token of provider {provider} could not be refreshed: {problem}")]
    OAuth {
        /// The provider.
        provider: String,
        /// The helper's message.
        problem: String,
    },
    /// A file could not be read or parsed.
    #[error("{path}: {problem}")]
    Config {
        /// The file.
        path: String,
        /// What went wrong.
        problem: String,
    },
}

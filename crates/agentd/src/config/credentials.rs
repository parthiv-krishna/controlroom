//! `credentials.toml`: what the agents' model credentials depend on (spec §11.3).
//!
//! Every key is optional:
//!
//! ```toml
//! oauth_helper = "controlroom-pi-oauth"  # program found by the login shell, or an absolute
//!                                        # path; refreshes OAuth tokens (controlroom-pi bundle)
//! models_helper = "controlroom-pi-models"  # likewise; lists models, signs in (Settings › Models)
//! pi_agent_dir = "/var/lib/controlroom-agent/agent"  # default: <state>/agent
//! keep = ["npm:@controlroom/pi"]    # pi resources (packages, extensions, ...) kept in sessions
//! copy = ["AGENTS.md"]              # extra files copied from the real agent dir
//! npm = "/var/lib/controlroom-agent/agent/npm"  # target of the session's agent/npm link
//! tmp_seed = "/nix/store/…-jiti"    # copied into a new session's TMPDIR (warm jiti cache)
//!
//! [oauth_claims]
//! some-provider = ["account_id"]    # claims carried by the synthetic session JWT
//!
//! [[routes]]                        # one credential route per model provider
//! provider = "gateway"
//! upstream = "https://llm.example.com"
//! allow = ["POST /v1/chat/completions"]
//! ```
//!
//! A session's agent dir holds stand-ins only; the real credentials stay with the agent daemon
//! and are meant for injection on the providers' routes. **OAuth providers** (in the agent
//! dir's `auth.json`, from `controlroom-agentd login`) have their tokens refreshed through
//! `oauth_helper` with pi's own locked refresh, so the agent daemon is the only refresher.

use std::collections::BTreeMap;

use controlroom_credentials::agent_dir::AgentDirSpec;
use controlroom_credentials::route::{CredentialRoute, Endpoint, Upstream};
use controlroom_credentials::{AbsPath, Name};
use serde::Deserialize;

use super::{Loaded, load_toml};
use crate::dirs::{Dirs, expand_home};

/// The contents of `credentials.toml`, paths unexpanded.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CredentialsConfig {
    /// The OAuth helper (`controlroom-pi-oauth`): a program name resolved by the login shell,
    /// or an absolute (or `~/`) path.
    pub oauth_helper: String,
    /// The models helper (`controlroom-pi-models`), found like the OAuth helper.
    pub models_helper: String,
    /// pi's agent dir (credentials, models, settings).
    pub pi_agent_dir: Option<String>,
    /// Resource sources to keep in session settings.
    pub keep: Vec<String>,
    /// Extra entries copied from the real agent dir.
    pub copy: Vec<String>,
    /// Target of `agent/npm`.
    pub npm: Option<String>,
    /// Seed for the session TMPDIR.
    pub tmp_seed: Option<String>,
    /// Claims of each OAuth provider's synthetic token.
    pub oauth_claims: BTreeMap<String, Vec<String>>,
    /// Credential routes.
    pub routes: Vec<RouteConfig>,
}

impl Default for CredentialsConfig {
    fn default() -> Self {
        Self {
            oauth_helper: "controlroom-pi-oauth".to_owned(),
            models_helper: "controlroom-pi-models".to_owned(),
            pi_agent_dir: None,
            keep: Vec::new(),
            copy: Vec::new(),
            npm: None,
            tmp_seed: None,
            oauth_claims: BTreeMap::new(),
            routes: Vec::new(),
        }
    }
}

/// A credential route for one provider.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteConfig {
    /// The pi provider id.
    pub provider: String,
    /// `https://host[:port]`, or `http://127.0.0.1:<port>` for a local server.
    pub upstream: String,
    /// `METHOD /path-glob` rules that may carry the credential.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Header to inject into (default `Authorization`).
    #[serde(default)]
    pub inject_header: Option<String>,
    /// Header value template (default `Bearer {}`).
    #[serde(default)]
    pub credential_format: Option<String>,
    /// How long a fetched credential may be cached.
    #[serde(default = "default_ttl")]
    pub cache_ttl_secs: u32,
}

/// How long a credential may be cached unless a route says otherwise.
pub const DEFAULT_CACHE_TTL_SECS: u32 = 300;

fn default_ttl() -> u32 {
    DEFAULT_CACHE_TTL_SECS
}

/// [`CredentialsConfig`] with paths expanded and every value validated.
#[derive(Debug, Clone)]
pub struct CredentialSettings {
    /// How to find the OAuth helper.
    pub oauth_helper: String,
    /// How to find the models helper.
    pub models_helper: String,
    /// Inputs of `build_session_dirs`.
    pub agent_dir: AgentDirSpec,
    /// Configured credential routes.
    pub routes: Vec<CredentialRoute>,
}

/// Why `credentials.toml` can't be used.
#[derive(Debug, thiserror::Error)]
#[error("credentials.toml: {0}")]
pub struct SettingsError(String);

impl CredentialsConfig {
    /// Expands and validates the configuration; `default_agent_dir` is `<state>/agent`.
    pub fn resolve(
        &self,
        home: Option<&AbsPath>,
        default_agent_dir: &AbsPath,
    ) -> Result<CredentialSettings, SettingsError> {
        let path = |what: &str, value: &str| {
            expand_home(value, home).map_err(|e| SettingsError(format!("{what}: {e}")))
        };
        let user_agent_dir = match &self.pi_agent_dir {
            Some(dir) => path("pi_agent_dir", dir)?,
            None => default_agent_dir.clone(),
        };
        let optional = |what: &str, value: &Option<String>| {
            value.as_deref().map(|v| path(what, v)).transpose()
        };
        Ok(CredentialSettings {
            oauth_helper: self.oauth_helper.clone(),
            models_helper: self.models_helper.clone(),
            agent_dir: AgentDirSpec {
                user_agent_dir: Some(user_agent_dir),
                keep: self.keep.clone(),
                npm: optional("npm", &self.npm)?,
                copy: self.copy.clone(),
                oauth_claims: self.oauth_claims.clone(),
                tmp_seed: optional("tmp_seed", &self.tmp_seed)?,
                // Found at launch time (see `launch::Host`).
                oauth_helper: None,
                // Merged in from Settings › Models (see `crate::models`).
                managed: Default::default(),
            },
            routes: self
                .routes
                .iter()
                .map(RouteConfig::resolve)
                .collect::<Result<_, _>>()?,
        })
    }
}

impl RouteConfig {
    /// Validates the route.
    pub fn resolve(&self) -> Result<CredentialRoute, SettingsError> {
        let err =
            |e: &dyn std::fmt::Display| SettingsError(format!("route {:?}: {e}", self.provider));
        let allow = self
            .allow
            .iter()
            .map(|rule| match rule.split_once(' ') {
                Some((method, path)) if !method.is_empty() && path.starts_with('/') => {
                    Ok(Endpoint::new(method, path.trim()))
                }
                _ => Err(err(&format!("rule {rule:?} is not `METHOD /path`"))),
            })
            .collect::<Result<_, _>>()?;
        Ok(CredentialRoute {
            provider: Name::new(&self.provider).map_err(|e| err(&e))?,
            upstream: Upstream::new(&self.upstream).map_err(|e| err(&e))?,
            allow,
            inject_header: self.inject_header.clone(),
            credential_format: self.credential_format.clone(),
            cache_ttl_secs: self.cache_ttl_secs,
        })
    }
}

/// Loads `credentials.toml`.
pub fn load(dirs: &Dirs) -> Loaded<CredentialsConfig> {
    load_toml(&dirs.credentials_toml())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent_dir() -> AbsPath {
        AbsPath::new("/var/lib/controlroom-agent/agent").unwrap()
    }

    #[test]
    fn defaults() {
        let config: CredentialsConfig = toml::from_str("").unwrap();
        assert_eq!(config, CredentialsConfig::default());
        let s = config.resolve(None, &agent_dir()).unwrap();
        assert_eq!(s.oauth_helper, "controlroom-pi-oauth");
        assert_eq!(s.agent_dir.user_agent_dir, Some(agent_dir()));
        assert!(s.routes.is_empty());
    }

    #[test]
    fn full_file() {
        let config: CredentialsConfig = toml::from_str(
            r#"
pi_agent_dir = "~/agent"
keep = ["npm:@controlroom/pi"]
copy = ["AGENTS.md"]
npm = "/nix/store/bbbb-bundle"

[oauth_claims]
sub = ["account_id"]

[[routes]]
provider = "gateway"
upstream = "https://llm.example.com"
allow = ["POST /v1/chat/completions"]
"#,
        )
        .unwrap();
        let home = AbsPath::new("/home/alice").unwrap();
        let s = config.resolve(Some(&home), &agent_dir()).unwrap();
        assert_eq!(
            s.agent_dir.user_agent_dir.unwrap().as_str(),
            "/home/alice/agent"
        );
        assert_eq!(s.agent_dir.keep, ["npm:@controlroom/pi"]);
        let route = &s.routes[0];
        assert_eq!(route.provider.as_str(), "gateway");
        assert_eq!(route.allow[0].method, "POST");
        assert_eq!(route.cache_ttl_secs, 300);
    }

    #[test]
    fn invalid_values() {
        let bad = |toml: &str| {
            let config: CredentialsConfig = toml::from_str(toml).unwrap();
            config.resolve(None, &agent_dir()).unwrap_err()
        };
        bad("npm = \"relative\"");
        bad("[[routes]]\nprovider = \"x\"\nupstream = \"http://example.com\"\n");
        bad(
            "[[routes]]\nprovider = \"x\"\nupstream = \"https://example.com\"\nallow = [\"post\"]\n",
        );
        let loopback: CredentialsConfig = toml::from_str(
            "[[routes]]\nprovider = \"mock\"\nupstream = \"http://127.0.0.1:4000\"\n",
        )
        .unwrap();
        assert!(loopback.resolve(None, &agent_dir()).is_ok());
        assert!(toml::from_str::<CredentialsConfig>("unknown_key = 1").is_err());
    }
}

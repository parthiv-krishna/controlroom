//! The agent's model accounts as its pi sees them (`models.configure`), and what its pi offers
//! with them (`models.catalog`).
//!
//! The controller builds the configuration with the accounts service (`models.configuration`)
//! for the accounts the agent declares, and pushes it on every (re)connect and after every
//! Settings › Models change. It holds no secret: each provider's base URL is its route on the
//! agent's egress (`http://<account>.models.internal<pi's base path>`), which injects the real
//! credential, and pi holds a stand-in that only tells pi which code path to take (an
//! `sk-ant-oat` prefix for an Anthropic subscription, an unsigned JWT with the claims pi reads for
//! a ChatGPT sign-in, a placeholder for a key).
//!
//! The agent daemon writes pi's agent dir from it, and relaunches its agents (at their next run)
//! only when the generated agent dir changes: pushing the same configuration again does nothing.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::accounts::{AccountUsage, ModelChoice, ModelDefaults};

/// Params of `models.configure`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct ModelsConfigureParams {
    /// One per account the agent declares that has a credential, by pi provider id.
    pub providers: Vec<ConfiguredProvider>,
    /// The defaults of new sessions (Settings › Models), when they name one of `providers`.
    pub defaults: ModelDefaults,
}

/// One account as pi's provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ConfiguredProvider {
    /// pi's provider id: the account's name (its route is `<id>.models.internal`).
    pub id: String,
    /// The display name, e.g. `ChatGPT (Codex)` or `Anthropic (work)`.
    pub label: String,
    /// A subscription sign-in (else an API key or a pasted token).
    pub sign_in: bool,
    /// pi's API for a provider pi doesn't know (a gateway, an added account); `None` for one of
    /// pi's own providers, whose API pi knows.
    pub api: Option<String>,
    /// Where pi sends the provider's requests: its route on the egress.
    pub base_url: String,
    /// The models of a provider pi doesn't know (`models.json` `models` entries); empty for
    /// one of pi's own.
    #[ts(type = "Array<unknown>")]
    pub models: Vec<Value>,
    /// Headers pi sends, holding stand-ins (a gateway that takes its key in another header than
    /// `Authorization`).
    pub headers: BTreeMap<String, String>,
    /// The credential pi holds: a stand-in, never the real one.
    pub stand_in: String,
}

/// Result of `models.catalog`: what the agent's pi offers with its accounts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct ModelsCatalog {
    /// The models of the configured providers, as pi lists them.
    pub models: Vec<ModelChoice>,
    /// Why `models` may be incomplete (pi couldn't be asked, nothing configured yet).
    pub error: Option<String>,
    /// What the agent's sessions used, by provider (account) id.
    pub usage: BTreeMap<String, AccountUsage>,
}

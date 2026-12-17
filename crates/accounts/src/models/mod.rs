//! Settings › Models in the accounts service (spec §11.3): the model accounts, managed from the
//! UI, and what an account is to the agents that use it.
//!
//! - [`store`]: what is stored (`<state>/models/`: metadata, the 0600 key store, the added
//!   accounts' sign-ins);
//! - [`accounts`]: several named accounts of a provider, each a provider of its own for pi;
//! - [`helper`], [`login`]: pi's own provider list and sign-in, through the bundle's helper;
//! - [`probe`]: provider tests.
//!
//! [`Models`] serves the `models.*` methods, and resolves an account for the agents: its route
//! and token for the egress ([`Models::route`], [`Models::token`], served on the credentials
//! socket), and its pi provider with a stand-in ([`Models::configuration`]). A provider (account)
//! is the preset table's ([`controlroom_credentials::presets`]) or a custom gateway's. Changes
//! need no relaunch of anything: the egress asks again once its cache expires. Every change is
//! logged with the device that made it; keys are never logged or returned.

pub mod accounts;
pub mod helper;
pub mod login;
pub mod probe;
pub mod store;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use controlroom_credentials::credentials_socket::{
    AccountRoute, AccountToken, Problem, ProblemKind,
};
use controlroom_credentials::fsutil::create_private_dir;
use controlroom_credentials::presets::{self, CACHE_TTL_SECS, GATEWAY_API, PRESETS, Preset, Probe};
use controlroom_credentials::route::{Endpoint, RoutePath};
use controlroom_credentials::stand_ins::{PLACEHOLDER, jwt_payload, stand_in, synthetic_access};
use controlroom_credentials::{AbsPath, Name};
use controlroom_protocol::accounts::{
    KeyKind, LoginCancelParams, LoginInputParams, LoginStartParams, LoginState, LoginStep,
    LoginWaitParams, ModelDefaults, ModelProvider, ModelsAccounts, ModelsAddAccountParams,
    ModelsProviderParams, ModelsRenameAccountParams, ModelsSetDefaultsParams,
    ModelsSetGatewayParams, ModelsSetKeyParams, ModelsState, ProviderSource, ProviderTest,
    SignedIn, StoredKey,
};
use controlroom_protocol::agentd::{ConfiguredProvider, ModelsConfigureParams};
use controlroom_protocol::session::DeviceRef;
use controlroom_protocol::{ErrorData, Resource, RpcError, UnixMillis};
use serde_json::{Map, Value, json};

use self::helper::{Catalog, Helper};
use self::login::{LOGIN_TIMEOUT, Logins};
use self::probe::ProbeRequest;
use self::store::{Store, Stored, StoredProvider};
use crate::broker::{Broker, Health};
use crate::credential::{KeyStore, OAuthSource, Secret, capture_validity_secs, read_stored_token};
use crate::dirs::Dirs;

/// pi's thinking levels.
pub const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// How long `models.login_wait` waits for the next step.
const LOGIN_WAIT: Duration = Duration::from_secs(20);

/// How long pi's provider list is reused (it changes only with pi).
const CATALOG_TTL: Duration = Duration::from_secs(600);

/// Longest API key accepted.
const MAX_KEY_LEN: usize = 4096;

/// The host an account's route has on its agent's egress.
pub fn route_host(account: &str) -> String {
    format!("{account}.models.internal")
}

/// The `models.*` service.
pub struct Models {
    dirs: Dirs,
    store: Store,
    /// Serializes changes to the store.
    writes: tokio::sync::Mutex<()>,
    logins: Logins,
    catalog: tokio::sync::Mutex<Option<CachedCatalog>>,
    /// The models helper, when the bundle is there.
    helper: Option<Helper>,
    /// The token broker: sign-ins' refresh state and tokens.
    broker: Broker,
}

struct CachedCatalog {
    at: Instant,
    catalog: Result<Arc<Catalog>, String>,
}

/// Everything a request looks at, read fresh.
struct Context {
    stored: Stored,
    keys: KeyStore,
    /// The service's own pi `auth.json` (the providers' first accounts' sign-ins).
    own_auth: Map<String, Value>,
    /// The added accounts' own `auth.json`, by account id.
    account_auth: BTreeMap<String, Map<String, Value>>,
    /// The token broker's view of each sign-in, by provider (account) id.
    health: BTreeMap<String, Health>,
}

/// Where an account's credential comes from.
enum Credential {
    /// Its key (or pasted token) in the key store.
    Key(Secret),
    /// Its sign-in.
    SignIn(OAuthSource),
}

/// A test request: a `GET` of `path` on the route's origin.
struct TestRequest {
    path: String,
    headers: &'static [(&'static str, &'static str)],
    /// What a 401 means, when it says more than the status.
    unauthorized: Option<&'static str>,
}

/// An account as the agents see it.
struct Resolved {
    route: AccountRoute,
    /// pi's base path below the route's origin.
    base_path: String,
    credential: Credential,
    /// Its test request (keys only; a sign-in is tested by getting its token).
    probe: Option<TestRequest>,
}

impl Context {
    /// `id`'s sign-in entry: in the service's pi `auth.json`, or for an added account in its own.
    fn sign_in_entry(&self, id: &str) -> Option<&Value> {
        let entry = if self.stored.is_account(id) {
            self.account_auth.get(id)?.get(self.stored.base_of(id))?
        } else {
            self.own_auth.get(id)?
        };
        (entry.get("type").and_then(Value::as_str) == Some("oauth")).then_some(entry)
    }

    fn sign_in(&self, id: &str) -> Option<SignedIn> {
        let entry = self.sign_in_entry(id)?;
        let health = self.health.get(id).cloned().unwrap_or_default();
        Some(SignedIn {
            account: signed_in_as(entry),
            refreshed_at: health.refreshed_at,
            problem: health.problem,
        })
    }

    fn signed_in(&self, id: &str) -> bool {
        self.sign_in_entry(id).is_some()
    }

    /// Whether `id` names an account: a preset, a gateway, or an added account.
    fn exists(&self, id: &str) -> bool {
        presets::preset(id).is_some() || self.stored.providers.contains_key(id)
    }
}

impl Models {
    /// The service on `dirs`, with the token `broker` and the bundle's models `helper`.
    pub fn new(dirs: Dirs, broker: Broker, helper: Option<AbsPath>) -> Self {
        Self {
            store: Store::new(dirs.models()),
            dirs,
            writes: tokio::sync::Mutex::new(()),
            logins: Logins::default(),
            catalog: tokio::sync::Mutex::new(None),
            helper: helper.map(Helper::new),
            broker,
        }
    }

    /// The sign-ins to keep fresh from the start: the service's own and every added account's.
    pub fn sign_in_dirs(&self) -> Vec<AbsPath> {
        let accounts = std::fs::read_dir(self.dirs.models().join("accounts").as_path())
            .into_iter()
            .flatten()
            .filter_map(|entry| AbsPath::from_path(&entry.ok()?.path()).ok());
        std::iter::once(self.dirs.pi_agent_dir())
            .chain(accounts)
            .collect()
    }

    /// `models.list`. `models` stays empty: the controller fills in the agent's catalog.
    pub async fn list(&self) -> Result<ModelsState, RpcError> {
        let ctx = self.context()?;
        Ok(ModelsState {
            providers: rows(&ctx),
            models: Vec::new(),
            models_error: None,
            no_catalog: false,
            defaults: ctx.stored.defaults.clone(),
        })
    }

    /// `models.set_key`.
    pub async fn set_key(&self, p: ModelsSetKeyParams) -> Result<ModelsState, RpcError> {
        let key = valid_key(&p.key)?;
        let id = p.provider.as_str();
        let _write = self.writes.lock().await;
        let ctx = self.context()?;
        let base = ctx.stored.base_of(id).to_owned();
        let kind = presets::check_key(&base, key).map_err(invalid)?;
        let is_gateway = ctx
            .stored
            .providers
            .get(&base)
            .is_some_and(|s| s.gateway.is_some());
        let preset = presets::preset(&base);
        if !is_gateway && preset.and_then(|p| p.api_key).is_none() {
            return Err(invalid(format!(
                "{base} doesn't take an API key here; add it as a custom gateway"
            )));
        }
        if ctx.signed_in(id) {
            return Err(invalid(format!(
                "signed in to {id}, which pi prefers over a key; sign out first"
            )));
        }
        let mut keys = ctx.keys;
        keys.insert(id, key);
        self.store.save_keys(&keys).map_err(internal)?;
        let mut stored = ctx.stored;
        let entry = stored.providers.entry(id.to_owned()).or_default();
        entry.key = Some(stored_key(key, kind, &p.by));
        entry.test = None;
        self.store.save(&stored).map_err(internal)?;
        let what = match kind {
            KeyKind::SubscriptionToken => "subscription token set",
            _ => "API key set",
        };
        changed(&p.by, id, what);
        self.list().await
    }

    /// `models.set_gateway`.
    pub async fn set_gateway(&self, p: ModelsSetGatewayParams) -> Result<ModelsState, RpcError> {
        let id = p.provider.as_str();
        valid_gateway_id(id)?;
        let key = p.key.as_deref().map(valid_key).transpose()?;
        let kind = key
            .map(|key| presets::check_key(id, key))
            .transpose()
            .map_err(invalid)?
            .unwrap_or(KeyKind::ApiKey);
        let mut gateway = p.gateway;
        gateway.models = valid_models(&gateway.models)?;
        gateway.base_url = gateway.base_url.trim().to_owned();
        let (route, _) =
            presets::gateway_route(&gateway.base_url, gateway.auth_header).map_err(invalid)?;
        controlroom_credentials::route::Upstream::new(&route.upstream)
            .map_err(|e| invalid(e.to_string()))?;
        let _write = self.writes.lock().await;
        let ctx = self.context()?;
        if ctx.stored.is_account(id) {
            return Err(invalid(format!(
                "{id} is an account of {}; edit that gateway",
                ctx.stored.base_of(id)
            )));
        }
        let mut keys = ctx.keys;
        let mut stored = ctx.stored;
        let entry = stored.providers.entry(id.to_owned()).or_default();
        match key {
            Some(key) => {
                keys.insert(id, key);
                self.store.save_keys(&keys).map_err(internal)?;
                entry.key = Some(stored_key(key, kind, &p.by));
            }
            None if keys.contains(id) => {}
            None => return Err(invalid("a new gateway needs its API key")),
        }
        entry.gateway = Some(gateway);
        entry.test = None;
        self.store.save(&stored).map_err(internal)?;
        changed(&p.by, id, "gateway saved");
        self.list().await
    }

    /// `models.remove`: a stored key, a gateway with its key, or an added account with its key
    /// or sign-in. A provider's first account keeps its name.
    pub async fn remove(&self, p: ModelsProviderParams) -> Result<ModelsState, RpcError> {
        let id = p.provider.as_str();
        let _write = self.writes.lock().await;
        let ctx = self.context()?;
        let mut stored = ctx.stored;
        let mut keys = ctx.keys;
        let account = stored.is_account(id);
        let entry = stored.providers.remove(id).unwrap_or_default();
        if entry.gateway.is_some() && stored.accounts_of(id).next().is_some() {
            return Err(invalid(format!(
                "the gateway {id} has other accounts; remove them first"
            )));
        }
        let had_key = keys.remove(id);
        if !account && !had_key && entry.key.is_none() && entry.gateway.is_none() {
            return Err(not_found(Resource::Provider, id));
        }
        if account {
            self.store.remove_account_dir(id).map_err(internal)?;
            if stored.defaults.provider.as_deref() == Some(id) {
                stored.defaults.provider = None;
                stored.defaults.model = None;
            }
        } else if entry.name.is_some() {
            let name = entry.name;
            stored.providers.insert(
                id.to_owned(),
                StoredProvider {
                    name,
                    ..StoredProvider::default()
                },
            );
        }
        self.store.save_keys(&keys).map_err(internal)?;
        self.store.save(&stored).map_err(internal)?;
        changed(
            &p.by,
            id,
            if account {
                "account removed"
            } else {
                "removed"
            },
        );
        self.list().await
    }

    /// `models.sign_out`.
    pub async fn sign_out(&self, p: ModelsProviderParams) -> Result<ModelsState, RpcError> {
        let id = p.provider.as_str();
        let _write = self.writes.lock().await;
        let ctx = self.context()?;
        if !ctx.signed_in(id) {
            return Err(invalid(format!("not signed in to {id}")));
        }
        let source = self.sign_in_source(&ctx, id);
        self.helper()?
            .logout(&source.agent_dir, &source.provider)
            .await
            .map_err(internal)?;
        changed(&p.by, id, "signed out");
        self.list().await
    }

    /// `models.add_account`: a named account of a preset or gateway, without a credential yet.
    pub async fn add_account(&self, p: ModelsAddAccountParams) -> Result<ModelsState, RpcError> {
        let name = accounts::valid_name(&p.name).map_err(invalid)?;
        let base = p.provider.as_str();
        let _write = self.writes.lock().await;
        let ctx = self.context()?;
        if ctx.stored.is_account(base) {
            return Err(invalid(format!(
                "{base} is an account; add accounts to {}",
                ctx.stored.base_of(base)
            )));
        }
        if !accounts::can_have_accounts(&ctx.stored, base) {
            return Err(invalid(format!(
                "{base} can't have accounts here (presets and gateways can)"
            )));
        }
        refuse_duplicate_name(&ctx.stored, base, None, &name)?;
        let known: Vec<String> = match self.catalog().await {
            Ok(catalog) => catalog.providers.iter().map(|p| p.id.clone()).collect(),
            Err(_) => Vec::new(),
        };
        let id = accounts::new_id(base, &name, |id| {
            presets::preset(id).is_some()
                || ctx.stored.providers.contains_key(id)
                || ctx.keys.contains(id)
                || ctx.own_auth.contains_key(id)
                || known.iter().any(|k| k == id)
        });
        Name::new(&id).map_err(|e| invalid(e.to_string()))?;
        let mut stored = ctx.stored;
        stored.providers.insert(
            id.clone(),
            StoredProvider {
                account_of: Some(base.to_owned()),
                name: Some(name.clone()),
                ..StoredProvider::default()
            },
        );
        self.store.save(&stored).map_err(internal)?;
        changed(&p.by, &id, &format!("account {name} added to {base}"));
        self.list().await
    }

    /// `models.rename_account`.
    pub async fn rename_account(
        &self,
        p: ModelsRenameAccountParams,
    ) -> Result<ModelsState, RpcError> {
        let name = accounts::valid_name(&p.name).map_err(invalid)?;
        let id = p.provider.as_str();
        let _write = self.writes.lock().await;
        let mut stored = self.context()?.stored;
        let base = stored.base_of(id).to_owned();
        if !stored.is_account(id) && !accounts::can_have_accounts(&stored, id) {
            return Err(not_found(Resource::Provider, id));
        }
        refuse_duplicate_name(&stored, &base, Some(id), &name)?;
        stored.providers.entry(id.to_owned()).or_default().name = Some(name.clone());
        self.store.save(&stored).map_err(internal)?;
        changed(&p.by, id, &format!("account renamed to {name}"));
        self.list().await
    }

    /// `models.accounts`.
    pub fn accounts(&self) -> Result<ModelsAccounts, RpcError> {
        let stored = self.store.load().map_err(internal)?;
        Ok(ModelsAccounts {
            accounts: accounts::list(&stored),
        })
    }

    /// `models.set_defaults`.
    pub async fn set_defaults(&self, p: ModelsSetDefaultsParams) -> Result<ModelsState, RpcError> {
        let mut defaults = p.defaults;
        for value in [
            &mut defaults.provider,
            &mut defaults.model,
            &mut defaults.thinking,
        ] {
            *value = value
                .take()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty());
        }
        if defaults.model.is_some() && defaults.provider.is_none() {
            return Err(invalid("a default model needs its provider"));
        }
        if let Some(level) = &defaults.thinking
            && !THINKING_LEVELS.contains(&level.as_str())
        {
            return Err(invalid(format!("unknown thinking level {level:?}")));
        }
        let _write = self.writes.lock().await;
        let mut stored = self.context()?.stored;
        stored.defaults = defaults;
        self.store.save(&stored).map_err(internal)?;
        changed(&p.by, "-", "defaults set");
        self.list().await
    }

    /// `models.test`: one cheap request with the account's credential, through the route and
    /// the token path the egress uses, within the route's rules; a sign-in is tested by getting
    /// its token, valid as long as the egress asks for, so a test can't pass while the agents'
    /// requests fail. A pasted subscription token is tested as it is (it is never refreshed).
    /// The result is kept.
    pub async fn test(&self, p: ModelsProviderParams) -> Result<ModelsState, RpcError> {
        let id = p.provider.clone();
        let ctx = self.context()?;
        let outcome = match self.resolve(&ctx, &id) {
            Err(problem) => Err(problem.message),
            Ok(resolved) => self.probe(&resolved).await,
        };
        let test = ProviderTest {
            ok: outcome.is_ok(),
            message: outcome.unwrap_or_else(|e| e),
            at: UnixMillis::now(),
        };
        tracing::info!(provider = %id, by = %device(&p.by), ok = test.ok, "models: tested: {}", test.message);
        let _write = self.writes.lock().await;
        let mut stored = self.context()?.stored;
        stored.providers.entry(id).or_default().test = Some(test);
        self.store.save(&stored).map_err(internal)?;
        self.list().await
    }

    /// `models.login_start`.
    pub async fn login_start(&self, p: LoginStartParams) -> Result<LoginState, RpcError> {
        let id = p.provider.as_str();
        let ctx = self.context()?;
        if !can_sign_in(&ctx, id) {
            return Err(invalid(format!("pi can't sign in to {id} here")));
        }
        if ctx.keys.contains(id) {
            return Err(invalid(format!(
                "{id} has an API key here, which a sign-in would replace; remove it first"
            )));
        }
        let source = self.sign_in_source(&ctx, id);
        if ctx.stored.is_account(id) {
            self.store.create_account_dir(id).map_err(internal)?;
        } else {
            create_private_dir(&source.agent_dir).map_err(internal)?;
        }
        let mut command = self.helper()?.command("login", &source.agent_dir);
        command.arg("--provider").arg(&source.provider);
        let (provider, by) = (id.to_owned(), device(&p.by));
        let broker = self.broker.clone();
        let state = self
            .logins
            .start(
                id,
                command,
                LOGIN_TIMEOUT,
                Box::new(move |state| {
                    if matches!(state.step, LoginStep::Done { .. }) {
                        broker.watch(&source);
                    }
                    tracing::info!(%provider, %by, "models: sign-in ended: {}", outcome(&state.step));
                }),
            )
            .map_err(internal)?;
        tracing::info!(provider = %id, by = %device(&p.by), "models: sign-in started");
        Ok(state)
    }

    /// `models.login_input`.
    pub async fn login_input(&self, p: LoginInputParams) -> Result<LoginState, RpcError> {
        self.logins.input(p.login_id, p.input).await
    }

    /// `models.login_wait`.
    pub async fn login_wait(&self, p: LoginWaitParams) -> Result<LoginState, RpcError> {
        self.logins.wait(p.login_id, p.after, LOGIN_WAIT).await
    }

    /// `models.login_cancel`.
    pub async fn login_cancel(&self, p: LoginCancelParams) -> Result<LoginState, RpcError> {
        tracing::info!(by = %device(&p.by), "models: sign-in cancelled");
        self.logins.cancel(p.login_id).await
    }

    /// `models.configuration`: what an agent's pi gets for the accounts it declares. An account
    /// without a credential, or unknown here, is left out; so are the defaults' provider and
    /// model when they name none of the agent's.
    pub async fn configuration(
        &self,
        accounts: &[String],
    ) -> Result<ModelsConfigureParams, RpcError> {
        let ctx = self.context()?;
        let mut providers: Vec<ConfiguredProvider> = Vec::new();
        for id in accounts {
            if providers.iter().any(|p| &p.id == id) {
                continue;
            }
            match self.configured(&ctx, id).await {
                Ok(provider) => providers.push(provider),
                // The controller asks every minute: an info line would flood the journal.
                Err(why) => tracing::debug!(account = %id, "not configured for the agent: {why}"),
            }
        }
        let mut defaults = ctx.stored.defaults.clone();
        if defaults
            .provider
            .as_ref()
            .is_some_and(|p| !providers.iter().any(|c| &c.id == p))
        {
            defaults = ModelDefaults {
                thinking: defaults.thinking,
                ..ModelDefaults::default()
            };
        }
        Ok(ModelsConfigureParams {
            providers,
            defaults,
        })
    }

    /// `account`'s route, for the credentials socket.
    pub fn route(&self, account: &str) -> Result<AccountRoute, Problem> {
        let ctx = self.context().map_err(unavailable)?;
        Ok(self.resolve(&ctx, account)?.route)
    }

    /// `account`'s credential, valid for at least `valid_for_secs`, for the credentials socket.
    pub async fn token(&self, account: &str, valid_for_secs: u32) -> Result<AccountToken, Problem> {
        let ctx = self.context().map_err(unavailable)?;
        let resolved = self.resolve(&ctx, account)?;
        self.credential(&resolved.credential, valid_for_secs).await
    }

    // ---------------------------------------------------------------------------------------

    fn context(&self) -> Result<Context, RpcError> {
        let keys = self.store.keys().map_err(internal)?;
        let mut stored = self.store.load().map_err(internal)?;
        stored.classify_keys(&keys);
        let account_auth = stored
            .providers
            .iter()
            .filter(|(_, p)| p.account_of.is_some())
            .map(|(id, _)| (id.clone(), self.store.account_auth(id)))
            .collect();
        let own_auth = std::fs::read(self.dirs.pi_agent_dir().join("auth.json").as_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut ctx = Context {
            stored,
            keys,
            own_auth,
            account_auth,
            health: BTreeMap::new(),
        };
        let signed_in: Vec<String> = ctx
            .own_auth
            .keys()
            .chain(ctx.account_auth.keys())
            .filter(|id| ctx.signed_in(id))
            .cloned()
            .collect();
        ctx.health = signed_in
            .into_iter()
            .map(|id| {
                let health = self.broker.health(&self.sign_in_source(&ctx, &id));
                (id, health)
            })
            .collect();
        Ok(ctx)
    }

    /// Where `id` signs in: the service's pi agent dir for a provider's first account, its own
    /// directory for an added one, under the provider pi signs in to there.
    fn sign_in_source(&self, ctx: &Context, id: &str) -> OAuthSource {
        if ctx.stored.is_account(id) {
            OAuthSource {
                agent_dir: self.store.account_dir(id),
                provider: ctx.stored.base_of(id).to_owned(),
            }
        } else {
            OAuthSource {
                agent_dir: self.dirs.pi_agent_dir(),
                provider: id.to_owned(),
            }
        }
    }

    /// `id` as the agents see it: its route, pi's base path and where its credential comes
    /// from.
    fn resolve(&self, ctx: &Context, id: &str) -> Result<Resolved, Problem> {
        if !ctx.exists(id) {
            return Err(problem(
                ProblemKind::UnknownAccount,
                format!("no account {id}"),
            ));
        }
        let base = ctx.stored.base_of(id);
        if let Some(preset) = presets::preset(base) {
            if ctx.signed_in(id)
                && let Some(sub) = preset.subscription
            {
                return Ok(Resolved {
                    route: sub.route.account_route(),
                    base_path: preset.base_path.to_owned(),
                    credential: Credential::SignIn(self.sign_in_source(ctx, id)),
                    probe: None,
                });
            }
            let key = ctx.keys.get(id).ok_or_else(|| signed_out(id))?;
            let pasted = presets::key_kind(base, key.expose()) == KeyKind::SubscriptionToken;
            let (route, probe, unauthorized) = match (pasted, preset.subscription, preset.api_key) {
                (true, Some(sub), _) => (
                    sub.route,
                    sub.pasted.map(|t| t.probe),
                    Some("token rejected (expired or revoked?)"),
                ),
                (false, _, Some((route, probe))) => (route, Some(probe), None),
                _ => return Err(signed_out(id)),
            };
            return Ok(Resolved {
                route: route.account_route(),
                base_path: preset.base_path.to_owned(),
                credential: Credential::Key(key),
                probe: probe.map(|probe: Probe| TestRequest {
                    path: probe.path.to_owned(),
                    headers: probe.headers,
                    unauthorized,
                }),
            });
        }
        let gateway = ctx
            .stored
            .providers
            .get(base)
            .and_then(|p| p.gateway.as_ref())
            .ok_or_else(|| signed_out(id))?;
        let key = ctx.keys.get(id).ok_or_else(|| signed_out(id))?;
        let (route, base_path) = presets::gateway_route(&gateway.base_url, gateway.auth_header)
            .map_err(|e| problem(ProblemKind::Unavailable, e))?;
        Ok(Resolved {
            route,
            probe: Some(TestRequest {
                path: format!("{base_path}/models"),
                headers: &[],
                unauthorized: None,
            }),
            base_path,
            credential: Credential::Key(key),
        })
    }

    /// The credential, as the credentials socket answers it.
    async fn credential(
        &self,
        credential: &Credential,
        valid_for_secs: u32,
    ) -> Result<AccountToken, Problem> {
        match credential {
            Credential::Key(key) => Ok(AccountToken {
                token: key.expose().to_owned(),
                expires_at: None,
            }),
            Credential::SignIn(source) => match self.broker.token(source, valid_for_secs).await {
                Ok(token) => Ok(AccountToken {
                    token: token.access.expose().to_owned(),
                    expires_at: u64::try_from(token.expires_ms).ok(),
                }),
                Err(message) => {
                    let kind = match read_stored_token(source) {
                        Ok(Some(_)) => ProblemKind::RefreshFailed,
                        _ => ProblemKind::SignedOut,
                    };
                    Err(problem(kind, message))
                }
            },
        }
    }

    /// Tests `resolved`: its token, then (for a key) its test request on its route, if the
    /// route's rules allow it.
    async fn probe(&self, resolved: &Resolved) -> Result<String, String> {
        let valid_for = capture_validity_secs(CACHE_TTL_SECS);
        let token = self
            .credential(&resolved.credential, valid_for)
            .await
            .map_err(|p| match p.kind {
                ProblemKind::RefreshFailed => format!("Sign-in needs attention: {}", p.message),
                _ => p.message,
            })?;
        let Some(test) = &resolved.probe else {
            return Ok(format!(
                "signed in; the token is valid for at least {} min",
                valid_for / 60
            ));
        };
        let route = &resolved.route;
        let path = &test.path;
        let normalized = RoutePath::normalize(path).map_err(|e| e.to_string())?;
        let allowed = route
            .allow
            .iter()
            .filter_map(|rule| Endpoint::parse(rule).ok())
            .any(|rule| rule.matches("GET", &normalized));
        if !allowed {
            return Err(format!("GET {path} is outside the account's route"));
        }
        let request = ProbeRequest {
            url: format!("{}{path}", route.upstream.trim_end_matches('/')),
            header: route.header.clone(),
            format: route.format.clone(),
            extra: test
                .headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            unauthorized: test.unauthorized,
        };
        probe::probe(&request, &token.token).await
    }

    /// `id` as its agents' pi gets it (see [`ConfiguredProvider`]).
    async fn configured(&self, ctx: &Context, id: &str) -> Result<ConfiguredProvider, String> {
        let resolved = self.resolve(ctx, id).map_err(|p| p.message)?;
        let base = ctx.stored.base_of(id);
        let account = ctx.stored.is_account(id);
        let stand_in = match &resolved.credential {
            Credential::Key(key) => stand_in(key.expose()),
            Credential::SignIn(source) => {
                let token = read_stored_token(source)
                    .ok()
                    .flatten()
                    .ok_or_else(|| format!("{id}'s sign-in has no token"))?;
                let claims = presets::preset(base)
                    .and_then(|p| p.subscription)
                    .map(|s| s.claims.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>())
                    .unwrap_or_default();
                synthetic_access(token.access.expose(), &claims)
            }
        };
        let base_url = format!("http://{}{}", route_host(id), resolved.base_path);
        let mut provider = ConfiguredProvider {
            id: id.to_owned(),
            label: label(&ctx.stored, id),
            sign_in: matches!(resolved.credential, Credential::SignIn(_)),
            api: None,
            base_url,
            models: Vec::new(),
            headers: BTreeMap::new(),
            stand_in,
        };
        if let Some(gateway) = ctx
            .stored
            .providers
            .get(base)
            .and_then(|p| p.gateway.as_ref())
        {
            provider.api = Some(GATEWAY_API.to_owned());
            provider.models = gateway.models.iter().map(|m| json!({"id": m})).collect();
            // pi's OpenAI SDK always sends `Authorization`; another header gets a stand-in too,
            // for the egress to replace.
            if resolved.route.header != "authorization" {
                provider
                    .headers
                    .insert(resolved.route.header.clone(), PLACEHOLDER.to_owned());
            }
        } else if account {
            // A provider pi doesn't know: defined with its preset's models, at its own route.
            let catalog = self.catalog().await?;
            let models = catalog
                .definitions
                .get(base)
                .filter(|m| !m.is_empty())
                .ok_or_else(|| format!("pi lists no models of {base}"))?;
            provider.models = models
                .iter()
                .map(|model| {
                    let mut model = model.clone();
                    if let Some(entry) = model.as_object_mut() {
                        entry.remove("baseUrl");
                    }
                    model
                })
                .collect();
        }
        Ok(provider)
    }

    /// pi's provider list and its presets' model definitions, cached.
    async fn catalog(&self) -> Result<Arc<Catalog>, String> {
        let mut cache = self.catalog.lock().await;
        if let Some(cached) = cache.as_ref()
            && cached.at.elapsed() < CATALOG_TTL
        {
            return cached.catalog.clone();
        }
        let catalog = match &self.helper {
            None => Err("no models helper (--models-helper)".to_owned()),
            Some(helper) => {
                let presets: Vec<String> = PRESETS.iter().map(|p| p.id.to_owned()).collect();
                helper
                    .list(&self.store.catalog_dir(), &presets)
                    .await
                    .map(Arc::new)
            }
        };
        *cache = Some(CachedCatalog {
            at: Instant::now(),
            catalog: catalog.clone(),
        });
        catalog
    }

    fn helper(&self) -> Result<&Helper, RpcError> {
        self.helper.as_ref().ok_or_else(|| {
            RpcError::new(
                ErrorData::Unsupported,
                "no models helper: the controlroom-pi bundle's controlroom-pi-models",
            )
        })
    }
}

/// The rows of Settings › Models: presets, then gateways, each followed by the accounts added to
/// it.
fn rows(ctx: &Context) -> Vec<ModelProvider> {
    let mut ids: Vec<String> = PRESETS.iter().map(|p| p.id.to_owned()).collect();
    ids.extend(
        ctx.stored
            .providers
            .iter()
            .filter(|(id, s)| s.gateway.is_some() && !ctx.stored.is_account(id))
            .map(|(id, _)| id.clone()),
    );
    ids.iter()
        .flat_map(|id| std::iter::once(id.as_str()).chain(ctx.stored.accounts_of(id)))
        .map(|id| row(ctx, id))
        .collect()
}

fn row(ctx: &Context, id: &str) -> ModelProvider {
    let account = ctx.stored.is_account(id);
    let base = ctx.stored.base_of(id);
    let preset = presets::preset(base);
    let stored = ctx.stored.providers.get(id).cloned().unwrap_or_default();
    let base_gateway = ctx
        .stored
        .providers
        .get(base)
        .and_then(|p| p.gateway.as_ref());
    let managed = stored.key.is_some() || stored.gateway.is_some() || account;
    let can_have_accounts = accounts::can_have_accounts(&ctx.stored, base);
    ModelProvider {
        id: id.to_owned(),
        label: preset.map_or_else(|| base.to_owned(), |p| p.label.to_owned()),
        source: if managed {
            ProviderSource::Ui
        } else {
            ProviderSource::None
        },
        takes_key: preset.and_then(|p| p.api_key).is_some() || base_gateway.is_some(),
        token_prefix: presets::pasted_token(base).map(|t| t.prefix.to_owned()),
        can_sign_in: can_sign_in(ctx, id),
        key: stored.key,
        signed_in: ctx.sign_in(id),
        gateway: stored.gateway,
        test: stored.test,
        account: can_have_accounts.then(|| ctx.stored.account_name(id)),
        account_of: account.then(|| base.to_owned()),
        can_add_account: !account && can_have_accounts,
        usage: None,
    }
}

/// `id`'s display name: the preset's label or the gateway's id, with the account's name for an
/// added account.
fn label(stored: &Stored, id: &str) -> String {
    let base = stored.base_of(id);
    let label = presets::preset(base).map_or_else(|| base.to_owned(), |p| p.label.to_owned());
    if stored.is_account(id) {
        format!("{label} ({})", stored.account_name(id))
    } else {
        label
    }
}

/// Whether pi can sign in to `id`: a subscription preset, or an account of one.
fn can_sign_in(ctx: &Context, id: &str) -> bool {
    presets::preset(ctx.stored.base_of(id))
        .and_then(|p: &Preset| p.subscription)
        .is_some()
}

/// The account an OAuth credential (an `auth.json` entry) names: an `email` field, or an
/// `email` claim of its access token (top level or one object deep).
fn signed_in_as(entry: &Value) -> Option<String> {
    if let Some(email) = entry.get("email").and_then(Value::as_str) {
        return Some(email.to_owned());
    }
    let claims = entry
        .get("access")
        .and_then(Value::as_str)
        .and_then(jwt_payload)?;
    let email = |v: &Value| v.get("email").and_then(Value::as_str).map(str::to_owned);
    let top = claims
        .get("email")
        .and_then(Value::as_str)
        .map(str::to_owned);
    top.or_else(|| claims.values().find_map(email))
}

/// Refuses `name` for an account of `base` when another of its accounts (than `except`) has
/// it.
fn refuse_duplicate_name(
    stored: &Stored,
    base: &str,
    except: Option<&str>,
    name: &str,
) -> Result<(), RpcError> {
    let taken = std::iter::once(base)
        .chain(stored.accounts_of(base))
        .filter(|id| Some(*id) != except)
        .any(|id| stored.account_name(id) == name);
    if taken {
        return Err(invalid(format!(
            "{base} already has an account named {name}"
        )));
    }
    Ok(())
}

fn stored_key(key: &str, kind: KeyKind, by: &Option<DeviceRef>) -> StoredKey {
    let tail: Vec<char> = key.chars().rev().take(4).collect();
    StoredKey {
        kind,
        last4: tail.into_iter().rev().collect(),
        added_at: UnixMillis::now(),
        added_by: by.clone(),
    }
}

fn valid_key(key: &str) -> Result<&str, RpcError> {
    let key = key.trim();
    if key.is_empty() || key.len() > MAX_KEY_LEN || key.chars().any(char::is_whitespace) {
        return Err(invalid("an API key is one line without spaces"));
    }
    Ok(key)
}

fn valid_gateway_id(id: &str) -> Result<(), RpcError> {
    let ok = (1..=40).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !ok {
        return Err(invalid(
            "a gateway name is 1-40 lowercase letters, digits and dashes",
        ));
    }
    if presets::preset(id).is_some() {
        return Err(invalid(format!("{id} is a preset; pick another name")));
    }
    Ok(())
}

fn valid_models(models: &[String]) -> Result<Vec<String>, RpcError> {
    let mut out: Vec<String> = Vec::new();
    for model in models.iter().map(|m| m.trim()) {
        if model.is_empty() || model.len() > 200 || model.chars().any(char::is_whitespace) {
            return Err(invalid(format!("invalid model id {model:?}")));
        }
        if !out.iter().any(|m| m == model) {
            out.push(model.to_owned());
        }
    }
    if out.is_empty() {
        return Err(invalid("a gateway needs at least one model"));
    }
    Ok(out)
}

/// A sign-in's final step, for the log.
fn outcome(step: &LoginStep) -> String {
    match step {
        LoginStep::Done { account } => match account {
            Some(account) => format!("signed in as {account}"),
            None => "signed in".to_owned(),
        },
        LoginStep::Failed { message } => format!("failed: {message}"),
        LoginStep::Cancelled => "cancelled".to_owned(),
        LoginStep::TimedOut => "timed out".to_owned(),
        _ => "stopped".to_owned(),
    }
}

/// Logs a change.
fn changed(by: &Option<DeviceRef>, provider: &str, what: &str) {
    tracing::info!(%provider, by = %device(by), "models: {what}");
}

/// The device for the log.
fn device(by: &Option<DeviceRef>) -> String {
    by.as_ref().map_or_else(
        || "a local client".to_owned(),
        |d| format!("{} ({})", d.label, d.device_id),
    )
}

fn problem(kind: ProblemKind, message: impl Into<String>) -> Problem {
    Problem {
        kind,
        message: message.into(),
    }
}

fn signed_out(id: &str) -> Problem {
    problem(
        ProblemKind::SignedOut,
        format!("{id} has no key or sign-in (Settings › Models)"),
    )
}

fn unavailable(e: RpcError) -> Problem {
    problem(ProblemKind::Unavailable, e.message)
}

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorData::InvalidParams, message.into())
}

fn internal(e: impl std::fmt::Display) -> RpcError {
    RpcError::new(ErrorData::InternalError, e.to_string())
}

fn not_found(resource: Resource, id: &str) -> RpcError {
    RpcError::new(
        ErrorData::NotFound {
            resource,
            id: id.to_owned(),
        },
        format!("{id} has nothing stored here"),
    )
}

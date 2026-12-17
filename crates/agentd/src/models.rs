//! The agent's model accounts (spec §11.1; R9, R11, R12): `models.configure` writes pi's agent
//! dir, `models.catalog` says what the agent's pi offers with it.
//!
//! - **configure:** the agent dir is built from the agent's own pi configuration (its Nix file,
//!   `/etc/controlroom/pi`) and the configuration the controller pushes
//!   ([`controlroom_credentials::pi_config`]). Only when its digest differs from the last one is
//!   it written: into the agent's `~/.pi/agent`, as the agent's user (`controlroom-agentd
//!   pi-config`, see [`crate::pi_dir`]), and into a copy in the daemon's state for the catalog;
//!   then the runtime replaces the agents launched before at their next run. Pushing the same
//!   configuration again (every reconnect) does nothing, except that the first push since the
//!   daemon started, or one finding `models.json` gone, writes the agent dir again (the agent's
//!   home is its own volume, which may have been reset) without replacing any agent.
//! - **catalog:** the bundle's models helper (`controlroom-pi-models list`) on the copy, run
//!   without the daemon's capabilities: the models of the configured providers, as pi lists
//!   them; with each account's usage. It is listed in the background as soon as the agent dir
//!   is written (never holding up `models.configure`), every `models.catalog` meanwhile waits
//!   for that one listing, and its models are kept until the next change; a failed listing
//!   isn't kept, so the next `models.catalog` lists again.
//! - **accounts:** the configured providers' names and kinds, for the runtime's credential
//!   problems ([`Accounts`]).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use controlroom_credentials::AbsPath;
use controlroom_credentials::fsutil::write_private;
use controlroom_credentials::pi_config::{PiBase, PiFiles, pi_files};
use controlroom_protocol::accounts::{AccountUsage, ModelChoice};
use controlroom_protocol::agentd::{ModelsCatalog, ModelsConfigureParams};
use controlroom_protocol::{ErrorData, RpcError, UnixMillis};
use controlroom_runtime::Runtime;
use controlroom_runtime::ports::KnownAccount;
use futures::FutureExt as _;
use futures::future::{self, BoxFuture, Shared};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::agent_user::AgentUser;
use crate::dirs::Dirs;

/// How long the models helper and the agent-dir writer may take.
const HELPER_TIMEOUT: Duration = Duration::from_secs(60);

/// Longest helper error message passed on.
const MAX_ERROR_LEN: usize = 500;

/// The configured accounts, by pi provider id. Cheap to clone.
#[derive(Clone, Default)]
pub struct Accounts(Arc<RwLock<BTreeMap<String, KnownAccount>>>);

impl Accounts {
    /// The account `name`, if it is configured.
    pub fn get(&self, name: &str) -> Option<KnownAccount> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned()
    }

    fn set(&self, configured: &ModelsConfigureParams) {
        let accounts = configured
            .providers
            .iter()
            .map(|p| {
                (
                    p.id.clone(),
                    KnownAccount {
                        label: p.label.clone(),
                        sign_in: p.sign_in,
                    },
                )
            })
            .collect();
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = accounts;
    }
}

/// pi's agent dir as last written (`<state>/pi.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Written {
    hash: String,
    configured: ModelsConfigureParams,
}

/// What the models service needs.
pub struct ModelsConfig {
    /// The daemon's directories.
    pub dirs: Dirs,
    /// pi's user.
    pub agent: AgentUser,
    /// `setpriv`, which switches to it.
    pub setpriv: String,
    /// This `controlroom-agentd` (its `pi-config` writes the agent dir).
    pub exe: PathBuf,
    /// The agent's own pi configuration (`/etc/controlroom/pi`).
    pub pi_base: AbsPath,
    /// The bundle's models helper.
    pub models_helper: String,
}

/// `models.configure` and `models.catalog`.
pub struct Models {
    config: Arc<ModelsConfig>,
    runtime: Runtime,
    accounts: Accounts,
    /// The last write, and the catalog of it once listed.
    state: Arc<tokio::sync::Mutex<State>>,
}

/// A listing of the models under way, which every `models.catalog` asking meanwhile shares.
type Listing = Shared<BoxFuture<'static, Result<Vec<ModelChoice>, String>>>;

#[derive(Default)]
struct State {
    written: Option<Written>,
    /// Whether pi's agent dir was written since the daemon started.
    agent_dir_written: bool,
    /// The models of the last write, once the helper listed them (a failure isn't kept: the
    /// next `models.catalog` lists again).
    catalog: Option<Vec<ModelChoice>>,
    /// The listing under way, and the hash of the write it lists.
    listing: Option<(String, Listing)>,
}

impl Models {
    /// The service, picking up the last write from the state dir.
    pub fn new(config: ModelsConfig, runtime: Runtime, accounts: Accounts) -> Self {
        let written: Option<Written> = std::fs::read(config.dirs.pi_config().as_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if let Some(written) = &written {
            accounts.set(&written.configured);
        }
        Self {
            config: Arc::new(config),
            runtime,
            accounts,
            state: Arc::new(tokio::sync::Mutex::new(State {
                written,
                ..State::default()
            })),
        }
    }

    /// `models.configure`.
    pub async fn configure(&self, configured: ModelsConfigureParams) -> Result<(), RpcError> {
        let base = PiBase::load(&self.config.pi_base).map_err(internal)?;
        let files = pi_files(&base, &configured);
        let hash = files.hash();
        let mut state = self.state.lock().await;
        self.accounts.set(&configured);
        let unchanged = state.written.as_ref().is_some_and(|w| w.hash == hash);
        if unchanged && state.agent_dir_written && self.agent_dir_present() {
            return Ok(());
        }
        self.write_agent_dir(&files).await.map_err(internal)?;
        state.agent_dir_written = true;
        if unchanged {
            // The same files again: agents launched before have them already.
            tracing::info!("pi's agent dir written again");
            self.warm(&mut state);
            return Ok(());
        }
        let catalog = self.config.dirs.catalog();
        let copy = files.clone();
        tokio::task::spawn_blocking(move || copy.write(&catalog))
            .await
            .map_err(internal)?
            .map_err(internal)?;
        let written = Written { hash, configured };
        let bytes = serde_json::to_vec_pretty(&written).map_err(internal)?;
        write_private(self.config.dirs.pi_config(), &bytes).map_err(internal)?;
        tracing::info!(
            providers = written.configured.providers.len(),
            "pi's agent dir changed; agents launched before are replaced at their next run"
        );
        state.written = Some(written);
        state.catalog = None;
        state.listing = None;
        self.warm(&mut state);
        self.runtime.agent_dir_changed()
    }

    /// `models.catalog`.
    pub async fn catalog(&self) -> ModelsCatalog {
        let listing = {
            let mut state = self.state.lock().await;
            match (&state.written, &state.catalog) {
                (None, _) => {
                    future::ready(Err("no model accounts configured yet".to_owned())).boxed()
                }
                (Some(_), Some(models)) => future::ready(Ok(models.clone())).boxed(),
                (Some(written), None) => {
                    let hash = written.hash.clone();
                    self.listing(&mut state, hash).boxed()
                }
            }
        };
        let models = listing.await;
        let (models, error) = match models {
            Ok(models) => (models, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        ModelsCatalog {
            models,
            error,
            usage: usage(&self.runtime, UnixMillis::now()),
        }
    }

    /// Whether pi's agent dir still has its files. One the daemon can't look into (the agent's
    /// home is private) counts as present.
    fn agent_dir_present(&self) -> bool {
        let models = self.config.agent.pi_agent_dir().join("models.json");
        !matches!(models.as_path().try_exists(), Ok(false))
    }

    /// Writes `files` into pi's agent dir, as the agent's user.
    async fn write_agent_dir(&self, files: &PiFiles) -> Result<(), String> {
        let config = &self.config;
        let argv = config.agent.command(
            &config.setpriv,
            vec![
                config.exe.display().to_string(),
                "pi-config".to_owned(),
                "--dir".to_owned(),
                config.agent.pi_agent_dir().to_string(),
            ],
        );
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|e| format!("writing pi's agent dir: {e}"))?;
        let mut stdin = child.stdin.take().expect("piped");
        let input = serde_json::to_vec(files).map_err(|e| e.to_string())?;
        let run = async {
            stdin.write_all(&input).await?;
            drop(stdin);
            child.wait_with_output().await
        };
        let out = tokio::time::timeout(HELPER_TIMEOUT, run)
            .await
            .map_err(|_| "writing pi's agent dir timed out".to_owned())?
            .map_err(|e| format!("writing pi's agent dir: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(failure("writing pi's agent dir", &out))
        }
    }

    /// The listing of the catalog of the write `hash` (the last one): the one under way, or a
    /// new one. It runs as a task of its own, outside the state's lock (`models.configure`
    /// never waits for it), and keeps its models if that write is still the last one then.
    fn listing(&self, state: &mut State, hash: String) -> Listing {
        if let Some((of, listing)) = &state.listing
            && *of == hash
        {
            return listing.clone();
        }
        let (config, shared) = (self.config.clone(), self.state.clone());
        let of = hash.clone();
        let task = tokio::spawn(async move {
            let listed = config.list().await;
            let mut state = shared.lock().await;
            if state.written.as_ref().is_some_and(|w| w.hash == of) {
                state.listing = None;
                match &listed {
                    Ok(models) => state.catalog = Some(models.clone()),
                    Err(e) => tracing::warn!("listing the models: {e}"),
                }
            }
            listed
        });
        let listing = async move {
            task.await
                .unwrap_or_else(|e| Err(format!("listing the models: {e}")))
        }
        .boxed()
        .shared();
        state.listing = Some((hash, listing.clone()));
        listing
    }

    /// Lists the catalog ahead, unless it is known or being listed: the models helper starts
    /// slowly (node), and the first `models.catalog` shouldn't wait for all of it.
    fn warm(&self, state: &mut State) {
        if let Some(written) = &state.written
            && state.catalog.is_none()
        {
            let hash = written.hash.clone();
            drop(self.listing(state, hash));
        }
    }
}

impl ModelsConfig {
    /// pi's models with the copy's providers.
    async fn list(&self) -> Result<Vec<ModelChoice>, String> {
        #[derive(Deserialize)]
        struct Listed {
            models: Vec<ModelChoice>,
        }
        let dir = self.dirs.catalog();
        let argv = self.agent.own_command(
            &self.setpriv,
            vec![
                self.models_helper.clone(),
                "list".to_owned(),
                "--agent-dir".to_owned(),
                dir.to_string(),
            ],
        );
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .env("PI_CODING_AGENT_DIR", dir.as_str())
            .env("PI_OFFLINE", "1")
            .env("PI_TELEMETRY", "0")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let out = tokio::time::timeout(HELPER_TIMEOUT, command.output())
            .await
            .map_err(|_| "the models helper timed out".to_owned())?
            .map_err(|e| format!("the models helper: {e}"))?;
        if !out.status.success() {
            return Err(failure("the models helper", &out));
        }
        serde_json::from_slice::<Listed>(&out.stdout)
            .map(|listed| listed.models)
            .map_err(|e| format!("the models helper's list: {e}"))
    }
}

/// A failed command's stderr (or its status) as one message.
fn failure(what: &str, out: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let message: String = stderr.trim().chars().take(MAX_ERROR_LEN).collect();
    if message.is_empty() {
        format!("{what} exited with {}", out.status)
    } else {
        message
    }
}

/// Each account's usage by the agent's sessions over the last day, week and all time.
fn usage(runtime: &Runtime, now: UnixMillis) -> BTreeMap<String, AccountUsage> {
    const DAY_MS: i64 = 24 * 3_600_000;
    let since = [
        UnixMillis(now.0 - DAY_MS),
        UnixMillis(now.0 - 7 * DAY_MS),
        UnixMillis(i64::MIN),
    ];
    runtime
        .provider_usage(&since)
        .into_iter()
        .filter_map(|(provider, sums)| match sums.as_slice() {
            [day, week, total] => Some((
                provider,
                AccountUsage {
                    day: *day,
                    week: *week,
                    total: *total,
                },
            )),
            _ => None,
        })
        .collect()
}

fn internal(e: impl std::fmt::Display) -> RpcError {
    RpcError::new(ErrorData::InternalError, e.to_string())
}

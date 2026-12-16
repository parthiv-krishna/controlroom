//! Where `controlroom-accounts` keeps its files (its state dir, 0700):
//!
//! ```text
//! <state>/agent/auth.json      pi's sign-ins of the providers' first accounts (pi's agent dir)
//! <state>/models/              Settings › Models (see `crate::models::store`)
//! ```

use std::path::PathBuf;

use controlroom_credentials::AbsPath;

/// The accounts service's directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    state: AbsPath,
}

/// Where the state dir is when neither `--state-dir` nor `$STATE_DIRECTORY` says.
pub const DEFAULT_STATE_DIR: &str = "/var/lib/controlroom-accounts";

impl Dirs {
    /// The directories under `state`.
    pub fn new(state: AbsPath) -> Self {
        Self { state }
    }

    /// `--state-dir`, else `$STATE_DIRECTORY` (systemd), else [`DEFAULT_STATE_DIR`].
    pub fn resolve(flag: Option<&PathBuf>) -> anyhow::Result<Self> {
        let path = match flag {
            Some(path) => std::path::absolute(path)?,
            None => std::env::var_os("STATE_DIRECTORY")
                .filter(|v| !v.is_empty())
                .map_or_else(|| PathBuf::from(DEFAULT_STATE_DIR), PathBuf::from),
        };
        Ok(Self::new(AbsPath::from_path(&path)?))
    }

    /// The state dir.
    pub fn state(&self) -> &AbsPath {
        &self.state
    }

    /// `<state>/agent`: pi's agent dir for the sign-ins of the providers' first accounts.
    pub fn pi_agent_dir(&self) -> AbsPath {
        self.state.join("agent")
    }

    /// `<state>/models`: what Settings › Models manages.
    pub fn models(&self) -> AbsPath {
        self.state.join("models")
    }
}

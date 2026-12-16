//! Where `controlroom-agentd` keeps its files (spec §6, §11.1). In an agent's VM the state dir
//! is `/var/lib/controlroom` (its own volume, 0700, the daemon's user `controlroom`) and the
//! runtime dir `/run/controlroom`.
//!
//! ```text
//! <state>/                                   the state dir ($STATE_DIRECTORY under systemd)
//!     agent.sqlite                           sessions, queue, timeline, ...
//!     pi.json                                pi's agent dir as last written (models.configure)
//!     catalog/                               a copy of it, for pi's model list
//!     run/agentd.lock                        the instance lock
//!     run/<id>.sock                          supervisor sockets
//!     sessions/<id>/                         transcript, supervisor files, launch.env, agent.token
//! <socket>                                   the local agent daemon API ($RUNTIME_DIRECTORY/agentd.sock)
//! <socket dir>/agent/<id>.sock               agent sockets (@controlroom/pi), reachable by the
//!                                            agent's user
//! <socket dir>/exports/<id>/                 history exports (start fresh), readable by it
//! <config>/agents.toml                       configuration ($CONFIGURATION_DIRECTORY)
//! ```
//!
//! Each location comes from, in order: its flag (`--state-dir`, `--config-dir`, `--socket`),
//! the systemd variable of the service, the installed locations file
//! [`INSTALLED`] (`/etc/controlroom-agentd/agentd.toml`, written by the guest's NixOS module, so
//! the CLI run as the service user finds the daemon's files), and only then `$HOME`
//! (`~/.local/state/controlroom-agent`, `~/.config/controlroom-agent`, the socket at
//! `<state>/run/agentd.sock`; development and tests). An unreadable or invalid locations file,
//! or one that contradicts the systemd variables, is an error: a CLI never silently works on
//! other files than the daemon's. Socket paths stay short (`run/<id>.sock`) because of the
//! 107-byte `sun_path` limit.

use std::path::Path;

use controlroom_credentials::AbsPath;
use serde::Deserialize;

/// The installed locations file. `CONTROLROOM_AGENTD_DIRS` names another one (tests).
pub const INSTALLED: &str = "/etc/controlroom-agentd/agentd.toml";

/// The variable naming another installed locations file.
pub const INSTALLED_VAR: &str = "CONTROLROOM_AGENTD_DIRS";

/// The agent daemon's directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    state: AbsPath,
    config: AbsPath,
    socket: AbsPath,
}

/// Why the directories can't be determined.
#[derive(Debug, thiserror::Error)]
pub enum DirsError {
    /// Neither the systemd variables nor `$HOME` are set.
    #[error("set HOME or pass --state-dir")]
    NoHome,
    /// An override can't be made absolute.
    #[error("{0}: {1}")]
    Override(&'static str, std::io::Error),
    /// A path is not absolute UTF-8.
    #[error(transparent)]
    Path(#[from] controlroom_credentials::paths::PathError),
    /// The installed locations file can't be used.
    #[error("{path}: {problem}")]
    Installed {
        /// The file.
        path: String,
        /// What is wrong with it.
        problem: String,
    },
    /// The systemd variables and the installed locations file disagree.
    #[error("{var}={from_env}, but {file} says {from_file}; fix the file or the service")]
    Contradiction {
        /// The variable.
        var: &'static str,
        /// Its value.
        from_env: String,
        /// The installed locations file.
        file: String,
        /// Its value.
        from_file: String,
    },
}

/// Explicit locations (command-line flags); `None` picks the default.
#[derive(Debug, Clone, Copy, Default)]
pub struct Overrides<'a> {
    /// `--state-dir`.
    pub state: Option<&'a Path>,
    /// `--config-dir`.
    pub config: Option<&'a Path>,
    /// `--socket`.
    pub socket: Option<&'a Path>,
}

/// The installed locations file's contents.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Installed {
    /// The state dir.
    pub state_dir: String,
    /// The configuration dir.
    pub config_dir: String,
    /// The agent daemon API socket.
    pub socket: String,
}

/// What [`Dirs::resolve`] reads from the environment.
#[derive(Debug, Clone, Default)]
pub struct Env {
    /// `$STATE_DIRECTORY`.
    pub state: Option<String>,
    /// `$CONFIGURATION_DIRECTORY`.
    pub config: Option<String>,
    /// `$RUNTIME_DIRECTORY`.
    pub runtime: Option<String>,
    /// `$HOME`.
    pub home: Option<String>,
    /// The installed locations file, read: its path and contents (`None` when absent).
    pub installed: Option<(String, Result<String, String>)>,
}

impl Env {
    /// This process's environment and installed locations file.
    pub fn current() -> Self {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let path = var(INSTALLED_VAR).unwrap_or_else(|| INSTALLED.to_owned());
        let installed = match std::fs::read_to_string(&path) {
            Ok(text) => Some((path, Ok(text))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => Some((path, Err(e.to_string()))),
        };
        Self {
            state: var("STATE_DIRECTORY"),
            config: var("CONFIGURATION_DIRECTORY"),
            runtime: var("RUNTIME_DIRECTORY"),
            home: var("HOME"),
            installed,
        }
    }
}

impl Dirs {
    /// The directories for this process (see the module docs).
    pub fn from_env(overrides: Overrides<'_>) -> Result<Self, DirsError> {
        Self::resolve(overrides, &Env::current())
    }

    /// The directories for `overrides` in `env` (see the module docs).
    pub fn resolve(overrides: Overrides<'_>, env: &Env) -> Result<Self, DirsError> {
        let absolute = |what: &'static str, path: &Path| -> Result<AbsPath, DirsError> {
            let path = std::path::absolute(path).map_err(|e| DirsError::Override(what, e))?;
            Ok(AbsPath::from_path(&path)?)
        };
        let from_home = |rest: &str| -> Result<AbsPath, DirsError> {
            let home = env.home.as_deref().ok_or(DirsError::NoHome)?;
            Ok(AbsPath::new(home)?.join(rest))
        };
        let installed = match &env.installed {
            None => None,
            Some((path, text)) => Some((path.as_str(), parse_installed(path, text)?)),
        };
        let systemd =
            |var: &'static str, value: &Option<String>, suffix: &str, file: Option<&str>| {
                let Some(value) = value else { return Ok(None) };
                let dir = AbsPath::new(first(value))?;
                let path = if suffix.is_empty() {
                    dir
                } else {
                    dir.join(suffix)
                };
                if let (Some((name, _)), Some(from_file)) = (installed.as_ref(), file)
                    && path.as_str() != from_file
                {
                    return Err(DirsError::Contradiction {
                        var,
                        from_env: path.to_string(),
                        file: (*name).to_owned(),
                        from_file: from_file.to_owned(),
                    });
                }
                Ok(Some(path))
            };
        let from_file = |pick: fn(&Installed) -> &str| -> Result<Option<AbsPath>, DirsError> {
            installed
                .as_ref()
                .map(|(_, i)| AbsPath::new(pick(i)).map_err(DirsError::from))
                .transpose()
        };
        let file = |pick: fn(&Installed) -> &str| installed.as_ref().map(|(_, i)| pick(i));

        let state_env = systemd("STATE_DIRECTORY", &env.state, "", file(|i| &i.state_dir))?;
        let state = match (overrides.state, state_env) {
            (Some(dir), _) => absolute("--state-dir", dir)?,
            (None, Some(dir)) => dir,
            (None, None) => match from_file(|i| &i.state_dir)? {
                Some(dir) => dir,
                None => from_home(".local/state/controlroom-agent")?,
            },
        };
        let config_env = systemd(
            "CONFIGURATION_DIRECTORY",
            &env.config,
            "",
            file(|i| &i.config_dir),
        )?;
        let config = match (overrides.config, config_env) {
            (Some(dir), _) => absolute("--config-dir", dir)?,
            (None, Some(dir)) => dir,
            (None, None) if overrides.state.is_some() => state.join("config"),
            (None, None) => match from_file(|i| &i.config_dir)? {
                Some(dir) => dir,
                None => from_home(".config/controlroom-agent")?,
            },
        };
        let socket_env = systemd(
            "RUNTIME_DIRECTORY",
            &env.runtime,
            "agentd.sock",
            file(|i| &i.socket),
        )?;
        let socket = match (overrides.socket, socket_env) {
            (Some(path), _) => absolute("--socket", path)?,
            (None, Some(path)) => path,
            (None, None) if overrides.state.is_some() => state.join("run/agentd.sock"),
            (None, None) => match from_file(|i| &i.socket)? {
                Some(path) => path,
                None => state.join("run/agentd.sock"),
            },
        };
        Ok(Self {
            state,
            config,
            socket,
        })
    }

    /// A layout with everything under `state` (tests).
    pub fn under(state: AbsPath) -> Self {
        Self {
            config: state.join("config"),
            socket: state.join("run/agentd.sock"),
            state,
        }
    }

    /// The state dir.
    pub fn state(&self) -> &AbsPath {
        &self.state
    }

    /// The configuration dir.
    pub fn config(&self) -> &AbsPath {
        &self.config
    }

    /// The agent daemon API socket.
    pub fn socket(&self) -> &AbsPath {
        &self.socket
    }

    /// `<config>/agents.toml`.
    pub fn agents_toml(&self) -> AbsPath {
        self.config.join("agents.toml")
    }

    /// `<state>/pi.json`: pi's agent dir as last written.
    pub fn pi_config(&self) -> AbsPath {
        self.state.join("pi.json")
    }

    /// `<state>/catalog`: a copy of pi's agent dir its model list is asked from.
    pub fn catalog(&self) -> AbsPath {
        self.state.join("catalog")
    }

    /// `<state>/agent.sqlite`.
    pub fn database(&self) -> AbsPath {
        self.state.join("agent.sqlite")
    }

    /// `<state>/run`: sockets and the instance lock.
    pub fn run(&self) -> AbsPath {
        self.state.join("run")
    }

    /// `<state>/run/agentd.lock`, held by the running agent daemon.
    pub fn lock(&self) -> AbsPath {
        self.run().join("agentd.lock")
    }

    /// `<state>/run/<id>.sock`: a supervisor socket.
    pub fn supervisor_socket(&self, id: &str) -> AbsPath {
        self.run().join(&format!("{id}.sock"))
    }

    /// `<socket dir>/agent`: the agent sockets, next to the API socket (in the runtime dir,
    /// which the agent's user can reach; the state dir is the daemon's alone).
    pub fn agent_sockets(&self) -> AbsPath {
        self.socket
            .parent()
            .unwrap_or_else(|| self.run())
            .join("agent")
    }

    /// `<socket dir>/exports`: history exports, for the agent to read (next to the agent
    /// sockets, where the agent's user can reach them).
    pub fn exports(&self) -> AbsPath {
        self.agent_sockets()
            .parent()
            .unwrap_or_else(|| self.run())
            .join("exports")
    }

    /// `<socket dir>/agent/<id>.sock`: the session's agent socket.
    pub fn agent_socket(&self, id: &str) -> AbsPath {
        self.agent_sockets().join(&format!("{id}.sock"))
    }

    /// `<state>/sessions/<id>`: the session's transcript, supervisor files and launch.
    pub fn session(&self, id: &str) -> AbsPath {
        self.state.join("sessions").join(id)
    }

    /// `<state>/sessions/<id>/agent.token`: the agent token of the session's current launch.
    pub fn agent_token(&self, id: &str) -> AbsPath {
        self.session(id).join("agent.token")
    }
}

/// Parses the installed locations file; every path must be absolute.
fn parse_installed(path: &str, text: &Result<String, String>) -> Result<Installed, DirsError> {
    let problem = |problem: String| DirsError::Installed {
        path: path.to_owned(),
        problem,
    };
    let text = text.as_ref().map_err(|e| problem(e.clone()))?;
    let installed: Installed = toml::from_str(text).map_err(|e| problem(e.message().to_owned()))?;
    for value in [
        &installed.state_dir,
        &installed.config_dir,
        &installed.socket,
    ] {
        AbsPath::new(value).map_err(|e| problem(e.to_string()))?;
    }
    Ok(installed)
}

/// systemd joins several directories with `:`; the first one is ours.
fn first(dirs: &str) -> &str {
    dirs.split(':').next().unwrap_or(dirs)
}

/// Writes `bytes` to `path` with mode 0600, replacing the file atomically (a temporary file
/// next to it, fsynced, then renamed).
pub fn write_private_file(path: &AbsPath, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let name = path
        .as_path()
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let tmp = path.as_path().with_file_name(format!(".{name}.tmp"));
    let _ = std::fs::remove_file(&tmp);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path.as_path())
}

/// Creates `dir` and its missing parents with mode 0700.
pub fn create_private_dir(dir: &AbsPath) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir.as_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> AbsPath {
        AbsPath::new(s).unwrap()
    }

    #[test]
    fn layout() {
        let d = Dirs::under(p("/var/lib/controlroom"));
        assert_eq!(d.database().as_str(), "/var/lib/controlroom/agent.sqlite");
        assert_eq!(d.pi_config().as_str(), "/var/lib/controlroom/pi.json");
        assert_eq!(
            d.agents_toml().as_str(),
            "/var/lib/controlroom/config/agents.toml"
        );
        let id = "01HZY3K4M5N6P7Q8R9S0T1V2W3";
        assert!(d.supervisor_socket(id).as_str().len() < controlroom_supervisor::SUN_PATH_MAX);
        assert_eq!(
            d.agent_socket(id).as_str(),
            format!("/var/lib/controlroom/run/agent/{id}.sock")
        );
        assert_eq!(
            d.agent_token(id).as_str(),
            format!("/var/lib/controlroom/sessions/{id}/agent.token")
        );
        assert_eq!(first("/a:/b"), "/a");
    }

    fn env(installed: Option<&str>) -> Env {
        Env {
            home: Some("/var/lib/controlroom".into()),
            installed: installed
                .map(|t| ("/etc/controlroom-agentd/agentd.toml".into(), Ok(t.into()))),
            ..Env::default()
        }
    }

    const INSTALLED_TOML: &str = "state_dir = \"/var/lib/controlroom\"\nconfig_dir = \"/etc/controlroom-agentd\"\nsocket = \"/run/controlroom/agentd.sock\"\n";

    #[test]
    fn the_cli_finds_the_installed_locations() {
        // `sudo -u controlroom controlroom-agentd ctl`: no systemd variables, HOME is the
        // service user's, and the installed file names the daemon's directories.
        let d = Dirs::resolve(Overrides::default(), &env(Some(INSTALLED_TOML))).unwrap();
        assert_eq!(d.state().as_str(), "/var/lib/controlroom");
        assert_eq!(d.config().as_str(), "/etc/controlroom-agentd");
        assert_eq!(d.socket().as_str(), "/run/controlroom/agentd.sock");
        let id = "01HZY3K4M5N6P7Q8R9S0T1V2W3";
        assert_eq!(
            d.agent_socket(id).as_str(),
            format!("/run/controlroom/agent/{id}.sock")
        );

        // Without it, HOME (development).
        let d = Dirs::resolve(Overrides::default(), &env(None)).unwrap();
        assert_eq!(
            d.state().as_str(),
            "/var/lib/controlroom/.local/state/controlroom-agent"
        );

        // Flags still win.
        let state = Path::new("/srv/agentd");
        let d = Dirs::resolve(
            Overrides {
                state: Some(state),
                ..Overrides::default()
            },
            &env(Some(INSTALLED_TOML)),
        )
        .unwrap();
        assert_eq!(d.config().as_str(), "/srv/agentd/config");
        assert_eq!(d.socket().as_str(), "/srv/agentd/run/agentd.sock");
    }

    #[test]
    fn a_wrong_location_is_rejected() {
        let bad = |text: &str| Dirs::resolve(Overrides::default(), &env(Some(text))).unwrap_err();
        assert!(matches!(bad("state_dir = 1"), DirsError::Installed { .. }));
        assert!(matches!(
            bad(&INSTALLED_TOML.replace("/var/lib", "var/lib")),
            DirsError::Installed { .. }
        ));
        let unreadable = Env {
            installed: Some(("/etc/x.toml".into(), Err("permission denied".into()))),
            ..env(None)
        };
        assert!(Dirs::resolve(Overrides::default(), &unreadable).is_err());

        // The service and the file must agree.
        let service = Env {
            state: Some("/var/lib/controlroom".into()),
            config: Some("/etc/controlroom-agentd".into()),
            runtime: Some("/run/controlroom".into()),
            ..env(Some(INSTALLED_TOML))
        };
        assert!(Dirs::resolve(Overrides::default(), &service).is_ok());
        let moved = Env {
            state: Some("/var/lib/elsewhere".into()),
            ..service
        };
        let err = Dirs::resolve(Overrides::default(), &moved).unwrap_err();
        assert!(err.to_string().contains("STATE_DIRECTORY"), "{err}");
    }
}

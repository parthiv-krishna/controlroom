//! Agent launch glue: from "start pi for this session" to a running, detached supervisor
//! (spec §6.1, §11). The runtime's agents port calls [`prepare`].
//!
//! pi runs on the server, in the session's working directory (`sessions/<id>/work`), with its
//! builtin tools. **Temporary:** it runs directly as the agent daemon's user, unconfined, until
//! each agent runs in a VM of its own. [`prepare`]:
//!
//! 1. builds the session dirs from the agent daemon's pi agent dir (`agent/` with stand-in
//!    credentials, `home/`, `tmp/`) and finds the API-key and OAuth providers; the model
//!    defaults of the launch go on top of the server's;
//! 2. builds `$SHELL -lc 'exec <command> <args>'` and an env file pointing pi at its session
//!    dirs (`HOME`, `TMPDIR`, `PI_CODING_AGENT_DIR`);
//! 3. returns the supervisor [`LaunchRequest`]: the session dir holds the transcript, the
//!    socket is `<state>/run/<id>.sock`.
//!
//! So pi never uses the agent daemon's own agent dir: its agent dir holds stand-ins, and the
//! real credentials stay with the agent daemon (see `controlroom_credentials::credential`).
//!
//! The env file also carries what @controlroom/pi needs to reach its session
//! (`CONTROLROOM_SESSION_ID`, `CONTROLROOM_AGENT_SOCKET`, and a fresh `CONTROLROOM_AGENT_TOKEN`
//! that the agent socket's listener checks against `<session>/agent.token`).
//!
//! Signals: the supervisor runs in its own session and ignores SIGHUP, and the agent is the
//! leader of its own process group, so no HUP ever reaches pi (which exits on HUP).

use std::collections::BTreeMap;

use controlroom_credentials::agent_dir::{AgentDirError, BuiltAgentDir, build_session_dirs};
use controlroom_credentials::{AbsPath, SessionId, SessionLayout};
use controlroom_protocol::agentd::ModelDefaults;
use controlroom_protocol::session::DriverKind;
use controlroom_supervisor::{Exec, LaunchRequest, Paths, SpawnSpec};
use controlroom_transcript::{ProcessKind, StdinMode};

use crate::config::agents::AgentEntry;
use crate::config::credentials::CredentialSettings;
use crate::dirs::{Dirs, create_private_dir, write_private_file};
use crate::models::merge::apply_defaults;
use crate::shell::shell_quote;
use crate::token::AgentToken;

/// Server-level inputs of every launch.
#[derive(Debug, Clone)]
pub struct Host {
    /// The agent daemon's directories.
    pub dirs: Dirs,
    /// The login shell agents run in.
    pub shell: AbsPath,
    /// `credentials.toml`, resolved.
    pub credentials: CredentialSettings,
    /// The OAuth helper (`credentials.toml` `oauth_helper`), when found. Without it, OAuth
    /// providers' tokens can't be refreshed.
    pub oauth_helper: Option<AbsPath>,
}

/// One agent start.
#[derive(Debug, Clone)]
pub struct AgentLaunch {
    /// The controlroom session.
    pub session: SessionId,
    /// The `agents.toml` key, recorded in the transcript's meta labels.
    pub agent_name: String,
    /// The agent entry.
    pub agent: AgentEntry,
    /// The driver's arguments for this start (`Driver::launch_args`).
    pub args: Vec<String>,
    /// Model defaults on top of the server's and Settings › Models'.
    pub model_defaults: ModelDefaults,
}

/// A launch ready to start.
#[derive(Debug, Clone)]
pub struct PreparedLaunch {
    /// What the supervisor runs.
    pub request: LaunchRequest,
    /// What the agent dir build found.
    pub built: BuiltAgentDir,
}

/// Why a launch could not be prepared.
#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    /// Building the session dirs failed.
    #[error("session dirs: {0}")]
    AgentDir(#[from] AgentDirError),
    /// Generating the agent token failed.
    #[error("agent token: {0}")]
    Token(String),
    /// Writing the env file or creating a directory failed.
    #[error("writing {path}: {source}")]
    Io {
        /// The file.
        path: String,
        /// The error.
        #[source]
        source: std::io::Error,
    },
}

/// Prepares everything on disk for `launch`; see the module docs.
pub fn prepare(host: &Host, launch: &AgentLaunch) -> Result<PreparedLaunch, LaunchError> {
    let command = agent_command(&launch.agent, &launch.args);
    let layout = SessionLayout::new(host.dirs.state(), &launch.session);
    let workdir = host.dirs.workdir(launch.session.as_str());
    create_private_dir(&workdir).map_err(|source| LaunchError::Io {
        path: workdir.to_string(),
        source,
    })?;
    let mut env = agent_env(&host.dirs, &launch.session)?;
    let mut agent_dir = host.credentials.agent_dir.clone();
    agent_dir.oauth_helper = host.oauth_helper.clone();
    apply_defaults(&mut agent_dir.managed.settings, &launch.model_defaults);
    let built = build_session_dirs(&layout, &agent_dir)?;
    env.extend([
        ("HOME".to_owned(), layout.home().to_string()),
        ("TMPDIR".to_owned(), layout.tmp().to_string()),
        ("PI_CODING_AGENT_DIR".to_owned(), layout.agent().to_string()),
    ]);
    let env_file = layout.root().join("launch.env");
    write_env_file(&env_file, &env)?;
    let run = host.dirs.run();
    create_private_dir(&run).map_err(|source| LaunchError::Io {
        path: run.to_string(),
        source,
    })?;
    let labels = BTreeMap::from([
        ("agent".to_owned(), launch.agent_name.clone()),
        (
            "driver".to_owned(),
            driver_label(launch.agent.driver).to_owned(),
        ),
    ]);
    Ok(PreparedLaunch {
        request: LaunchRequest {
            paths: supervisor_paths(&host.dirs, &launch.session),
            id: launch.session.as_str().to_owned(),
            spec: SpawnSpec {
                kind: ProcessKind::Agent,
                exec: Exec::Argv(vec![host.shell.to_string(), "-lc".to_owned(), command]),
                cwd: workdir.as_path().to_owned(),
                env_file: Some(env_file.as_path().to_owned()),
                stdin: StdinMode::Pipe,
                timeout_ms: None,
                max_line_bytes: None,
                labels,
                plain_log: None,
            },
        },
        built,
    })
}

/// Where the supervisor of session `id`'s agent keeps its files: the session dir (transcript,
/// supervisor files) and the short socket path `<state>/run/<id>.sock`.
pub fn supervisor_paths(dirs: &Dirs, id: &SessionId) -> Paths {
    Paths {
        dir: SessionLayout::new(dirs.state(), id)
            .root()
            .as_path()
            .to_owned(),
        socket: dirs.supervisor_socket(id.as_str()).as_path().to_owned(),
    }
}

/// `exec <command> <args…>`: the login shell replaces itself with pi.
fn agent_command(agent: &AgentEntry, args: &[String]) -> String {
    let mut command = format!("exec {}", agent.command.trim());
    for arg in args {
        command.push(' ');
        command.push_str(&shell_quote(arg));
    }
    command
}

fn driver_label(driver: DriverKind) -> &'static str {
    match driver {
        DriverKind::Pi => "pi",
        DriverKind::Fake => "fake",
        DriverKind::Unknown => "unknown",
    }
}

/// The variables @controlroom/pi finds its session by: the agent socket and a fresh token,
/// stored for the socket's listener (`<session>/agent.token`) before the agent starts.
fn agent_env(dirs: &Dirs, session: &SessionId) -> Result<Vec<(String, String)>, LaunchError> {
    let token = AgentToken::generate().map_err(|e| LaunchError::Token(e.to_string()))?;
    let path = dirs.agent_token(session.as_str());
    let io = |source| LaunchError::Io {
        path: path.to_string(),
        source,
    };
    let root = SessionLayout::new(dirs.state(), session).root().clone();
    create_private_dir(&root).map_err(io)?;
    write_private_file(&path, token.as_str().as_bytes()).map_err(io)?;
    Ok(vec![
        (
            "CONTROLROOM_SESSION_ID".to_owned(),
            session.as_str().to_owned(),
        ),
        (
            "CONTROLROOM_AGENT_SOCKET".to_owned(),
            dirs.agent_socket(session.as_str()).to_string(),
        ),
        (
            "CONTROLROOM_AGENT_TOKEN".to_owned(),
            token.as_str().to_owned(),
        ),
    ])
}

/// The agent token of the session's current launch, if it has one.
pub fn load_agent_token(dirs: &Dirs, session: &str) -> Option<AgentToken> {
    let text = std::fs::read_to_string(dirs.agent_token(session).as_path()).ok()?;
    AgentToken::parse(text.trim())
}

/// Writes `KEY=VALUE` lines with mode 0600, replacing the file atomically.
fn write_env_file(path: &AbsPath, vars: &[(String, String)]) -> Result<(), LaunchError> {
    let text: String = vars
        .iter()
        .map(|(key, value)| format!("{key}={value}\n"))
        .collect();
    write_private_file(path, text.as_bytes()).map_err(|source| LaunchError::Io {
        path: path.to_string(),
        source,
    })
}

/// Finds a program from a setting (`oauth_helper`, an agent command): an absolute path as is, a
/// program name through the login shell; then canonicalized (store paths, not symlinks).
pub fn find_program(shell: &AbsPath, setting: &str) -> Result<AbsPath, String> {
    let path = if setting.starts_with('/') {
        setting.to_owned()
    } else {
        crate::shell::resolve_program(shell, setting)
            .map_err(|e| e.describe(shell.as_str()))?
            .ok_or_else(|| format!("`{setting}` not found by the login shell ({shell} -lc)"))?
    };
    let real = std::fs::canonicalize(&path).map_err(|e| format!("{path}: {e}"))?;
    AbsPath::from_path(&real).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;

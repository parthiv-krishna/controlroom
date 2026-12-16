//! Agent launch glue: from "start pi for this session" to a detached supervisor's spawn spec
//! (spec §6.1, §11.1). The runtime's agents port calls [`prepare`].
//!
//! pi runs as the agent's user ([`AgentUser`]), with its builtin tools, in the session's working
//! directory, which the launch creates if it is missing; its agent dir is the user's
//! `~/.pi/agent` (written from `models.configure`, see `crate::models`). The supervisor runs as
//! the daemon and keeps the transcript in the daemon's state; it runs
//!
//! ```text
//! [setpriv … --] <shell> -lc 'mkdir -p -- <dir> && cd -- <dir> && exec <command> <args> [--model p/m] [--thinking t]'
//! ```
//!
//! from `/`, with an env file naming the user's home and pi's agent dir, and what
//! @controlroom/pi needs to reach its session (`CONTROLROOM_SESSION_ID`,
//! `CONTROLROOM_AGENT_SOCKET`, and a fresh `CONTROLROOM_AGENT_TOKEN` that the agent socket's
//! listener checks against `<session>/agent.token`). A replaced agent's model and thinking level
//! go on pi's command line.
//!
//! Signals: the supervisor runs in its own session and ignores SIGHUP, and the agent is the
//! leader of its own process group, so no HUP ever reaches pi (which exits on HUP).

use std::collections::BTreeMap;

use controlroom_credentials::{AbsPath, SessionId};
use controlroom_protocol::session::DriverKind;
use controlroom_runtime::ports::AgentLaunch;
use controlroom_supervisor::{Paths, SpawnSpec};
use controlroom_transcript::ProcessKind;

use crate::agent_user::AgentUser;
use crate::config::agents::AgentEntry;
use crate::dirs::{Dirs, create_private_dir, write_private_file};
use crate::shell::shell_quote;
use crate::token::AgentToken;

/// What every launch shares.
#[derive(Debug, Clone)]
pub struct Launcher {
    /// The agent daemon's directories.
    pub dirs: Dirs,
    /// pi's user.
    pub agent: AgentUser,
    /// `setpriv`, which switches to the agent's user.
    pub setpriv: String,
}

/// Why a launch could not be prepared.
#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    /// The working directory can't be resolved.
    #[error("the working directory {0} is neither absolute nor under ~/")]
    Workdir(String),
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

/// Prepares the session's launch files and returns what its supervisor runs (`agent_name` is
/// the `agents.toml` entry, recorded in the transcript's meta labels).
pub fn prepare(
    launcher: &Launcher,
    session: &SessionId,
    agent_name: &str,
    agent: &AgentEntry,
    launch: &AgentLaunch,
) -> Result<SpawnSpec, LaunchError> {
    let user = &launcher.agent;
    let workdir = user
        .expand(&launch.workdir)
        .ok_or_else(|| LaunchError::Workdir(launch.workdir.as_str().to_owned()))?;
    let mut env = agent_env(&launcher.dirs, session)?;
    env.extend([
        ("HOME".to_owned(), user.home.to_string()),
        ("USER".to_owned(), user.name.clone()),
        ("LOGNAME".to_owned(), user.name.clone()),
        ("SHELL".to_owned(), user.shell.to_string()),
        (
            "PI_CODING_AGENT_DIR".to_owned(),
            user.pi_agent_dir().to_string(),
        ),
    ]);
    let env_file = launcher.dirs.session(session.as_str()).join("launch.env");
    write_env_file(&env_file, &env)?;
    let run = launcher.dirs.run();
    create_private_dir(&run).map_err(|source| LaunchError::Io {
        path: run.to_string(),
        source,
    })?;
    let mut args = launch.args.clone();
    let defaults = &launch.model_defaults;
    if let (Some(provider), Some(model)) = (&defaults.provider, &defaults.model) {
        args.extend(["--model".to_owned(), format!("{provider}/{model}")]);
    }
    if let Some(thinking) = &defaults.thinking {
        args.extend(["--thinking".to_owned(), thinking.clone()]);
    }
    let dir = shell_quote(workdir.as_str());
    let script = format!(
        "mkdir -p -- {dir} && cd -- {dir} && {}",
        agent_command(agent, &args)
    );
    let argv = user.command(
        &launcher.setpriv,
        vec![user.shell.to_string(), "-lc".to_owned(), script],
    );
    let labels = BTreeMap::from([
        ("agent".to_owned(), agent_name.to_owned()),
        ("driver".to_owned(), driver_label(agent.driver).to_owned()),
    ]);
    Ok(SpawnSpec {
        kind: ProcessKind::Agent,
        argv,
        cwd: "/".into(),
        env_file: Some(env_file.as_path().to_owned()),
        max_line_bytes: None,
        labels,
    })
}

/// Where the supervisor of session `id`'s agent keeps its files: the session dir (transcript,
/// supervisor files) and the short socket path `<state>/run/<id>.sock`.
pub fn supervisor_paths(dirs: &Dirs, id: &SessionId) -> Paths {
    Paths {
        dir: dirs.session(id.as_str()).as_path().to_owned(),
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
    create_private_dir(&dirs.session(session.as_str())).map_err(io)?;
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

#[cfg(test)]
mod tests;

//! The agent's terminals (spec §22): login shells as the agent's user, each under a detached
//! supervisor of kind `pty`, so a terminal survives the controller's disconnects and this
//! daemon's restarts, and dies with the VM.
//!
//! A terminal's directory (`<state>/terminals/<id>`) holds its description (`terminal.json`),
//! its launch environment and its supervisor's files; its socket is `<state>/run/<id>.sock`.
//! The supervisor keeps the shell's recent output in memory for replay (256 KiB), so nothing a
//! terminal printed reaches the disk. A terminal whose supervisor is gone (its shell exited,
//! or the VM restarted) is forgotten and its directory removed: when the daemon starts, and
//! whenever the terminals are listed or one is looked up.
//!
//! The shell runs as `[setpriv … --] env -C <dir> <shell> -l`: a login shell in `<dir>`, with
//! `HOME`, `USER`, `LOGNAME`, `SHELL` and `TERM` from the launch environment. At most
//! [`MAX_TERMINALS`] run at once. [`stream`] serves a terminal's bytes on a connection of its
//! own.

pub mod stream;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use controlroom_credentials::fsutil::{create_private_dir, write_private};
use controlroom_protocol::agentd::{TERMINAL_NAME_MAX, Terminal, TerminalList, TerminalOpenParams};
use controlroom_protocol::ids::{RemotePath, TerminalId, UnixMillis};
use controlroom_protocol::{ErrorData, Resource, RpcError};
use controlroom_supervisor::{
    Client, ClientError, ErrorBody, ErrorCode, LaunchRequest, Paths, SpawnSpec,
};
use controlroom_transcript::{Body, ProcessKind};
use tokio::sync::Mutex;
use tokio::time::Duration;

use crate::agent_user::AgentUser;
use crate::dirs::Dirs;

/// Terminals running at once.
pub const MAX_TERMINALS: usize = 32;

/// How long closing a terminal waits for it to end: the supervisor's grace before SIGKILL,
/// and some.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

/// Records of a terminal's supervisor queued for one reader: output chunks of at most 64 KiB
/// (a pty read, usually far less), so at most 4 MiB wait ahead of a stream's connection.
pub(crate) const RECORD_QUEUE: usize = 64;

/// The terminal a user gets without naming a directory.
const HOME: &str = "~";

/// What every terminal launch shares.
#[derive(Debug, Clone)]
pub struct TerminalLauncher {
    /// The agent daemon's directories.
    pub dirs: Dirs,
    /// The shell's user.
    pub agent: AgentUser,
    /// `setpriv`, which switches to the agent's user.
    pub setpriv: String,
    /// The `controlroom-agentd` that runs supervisors.
    pub exe: PathBuf,
}

/// The open terminals.
pub struct Terminals {
    launcher: TerminalLauncher,
    /// By id; also serializes opening (names stay unique, the cap holds).
    open: Mutex<BTreeMap<TerminalId, Terminal>>,
}

impl Terminals {
    /// The terminals that outlived the previous daemon; the directories of those that didn't
    /// are removed.
    pub async fn recover(launcher: TerminalLauncher) -> Self {
        let mut open = BTreeMap::new();
        let root = launcher.dirs.terminals();
        if let Ok(entries) = std::fs::read_dir(root.as_path()) {
            for entry in entries.flatten() {
                let dir = entry.path();
                match describe(&dir) {
                    Some(terminal) if alive(&socket_of(&launcher.dirs, terminal.id)).await => {
                        open.insert(terminal.id, terminal);
                    }
                    _ => remove(&dir).await,
                }
            }
        }
        if !open.is_empty() {
            tracing::info!("{} terminals still running", open.len());
        }
        Self {
            launcher,
            open: Mutex::new(open),
        }
    }

    /// Opens a terminal.
    pub async fn open(&self, params: TerminalOpenParams) -> Result<Terminal, RpcError> {
        let cwd = params.cwd.unwrap_or_else(|| RemotePath::new(HOME));
        let workdir = self.launcher.agent.expand(&cwd).ok_or_else(|| {
            invalid_params(format!(
                "the directory {cwd} is neither absolute nor under ~/"
            ))
        })?;
        let name = match params.name.map(|n| n.trim().to_owned()) {
            Some(name) if name.chars().count() > TERMINAL_NAME_MAX => {
                return Err(invalid_params(format!(
                    "a terminal's name has at most {TERMINAL_NAME_MAX} characters"
                )));
            }
            Some(name) if name.chars().any(char::is_control) => {
                return Err(invalid_params(
                    "a terminal's name has no control characters",
                ));
            }
            Some(name) if !name.is_empty() => name,
            _ => default_name(&cwd),
        };
        let mut open = self.prune().await;
        if open.len() >= MAX_TERMINALS {
            return Err(RpcError::new(
                ErrorData::Busy,
                format!("at most {MAX_TERMINALS} terminals run at once; close one first"),
            ));
        }
        let terminal = Terminal {
            id: TerminalId::generate(),
            name: unique(name, open.values().map(|t| t.name.as_str())),
            cwd,
            created_at: UnixMillis::now(),
        };
        let dir = self.launcher.dirs.terminal(&terminal.id.to_string());
        if let Err(e) = self.launch(&terminal, workdir.as_str()).await {
            remove(dir.as_path()).await;
            return Err(e);
        }
        tracing::info!(id = %terminal.id, name = %terminal.name, cwd = %terminal.cwd, "terminal opened");
        open.insert(terminal.id, terminal.clone());
        Ok(terminal)
    }

    async fn launch(&self, terminal: &Terminal, workdir: &str) -> Result<(), RpcError> {
        let launcher = &self.launcher;
        let id = terminal.id.to_string();
        let dir = launcher.dirs.terminal(&id);
        let user = &launcher.agent;
        let env_file = dir.join("terminal.env");
        let description = serde_json::to_vec(terminal).map_err(internal)?;
        let env: String = [
            ("HOME", user.home.as_str()),
            ("USER", &user.name),
            ("LOGNAME", &user.name),
            ("SHELL", user.shell.as_str()),
            ("TERM", "xterm-256color"),
        ]
        .iter()
        .map(|(key, value)| format!("{key}={value}\n"))
        .collect();
        create_private_dir(&dir)
            .and_then(|()| write_private(dir.join("terminal.json"), &description))
            .and_then(|()| write_private(&env_file, env.as_bytes()))
            .map_err(internal)?;
        let argv = user.command(
            &launcher.setpriv,
            vec![
                "env".to_owned(),
                "-C".to_owned(),
                workdir.to_owned(),
                user.shell.to_string(),
                "-l".to_owned(),
            ],
        );
        let request = LaunchRequest {
            paths: Paths {
                dir: dir.as_path().to_owned(),
                socket: socket_of(&launcher.dirs, terminal.id),
            },
            id,
            spec: SpawnSpec {
                kind: ProcessKind::Pty,
                argv,
                cwd: "/".into(),
                env_file: Some(env_file.as_path().to_owned()),
                max_line_bytes: None,
                labels: BTreeMap::new(),
            },
        };
        controlroom_supervisor::launch(&launcher.exe, &request)
            .await
            .map(|_| ())
            .map_err(|e| internal(format!("starting the terminal: {e}")))
    }

    /// The open terminals, oldest first.
    pub async fn list(&self) -> TerminalList {
        let mut terminals: Vec<Terminal> = self.prune().await.values().cloned().collect();
        terminals.sort_by_key(|t| (t.created_at, t.id));
        TerminalList { terminals }
    }

    /// Closes a terminal: SIGHUP to its shell's process group, SIGKILL after a grace; answers
    /// once it ended and is forgotten. An unknown one is `not_found`; one that can't be ended
    /// now (another close holds its supervisor, or it didn't end within [`CLOSE_TIMEOUT`]) is
    /// `busy` or `internal_error`, and stays open.
    pub async fn close(&self, id: TerminalId) -> Result<(), RpcError> {
        let socket = self.socket(id).await?;
        if let Err(e) = end(id, &socket).await
            && alive(&socket).await
        {
            tracing::warn!(%id, "closing the terminal: {}", e.message);
            return Err(e);
        }
        self.open.lock().await.remove(&id);
        remove(self.launcher.dirs.terminal(&id.to_string()).as_path()).await;
        tracing::info!(%id, "terminal closed");
        Ok(())
    }

    /// The supervisor socket of a running terminal, or `not_found`.
    pub async fn socket(&self, id: TerminalId) -> Result<PathBuf, RpcError> {
        if self.prune().await.contains_key(&id) {
            Ok(socket_of(&self.launcher.dirs, id))
        } else {
            Err(RpcError::new(
                ErrorData::NotFound {
                    resource: Resource::Terminal,
                    id: id.to_string(),
                },
                format!("no terminal {id}"),
            ))
        }
    }

    /// The open terminals, after forgetting those whose supervisor is gone.
    async fn prune(&self) -> tokio::sync::MutexGuard<'_, BTreeMap<TerminalId, Terminal>> {
        let mut open = self.open.lock().await;
        let mut gone = Vec::new();
        for id in open.keys() {
            if !alive(&socket_of(&self.launcher.dirs, *id)).await {
                gone.push(*id);
            }
        }
        for id in gone {
            open.remove(&id);
            tracing::info!(%id, "terminal ended");
            remove(self.launcher.dirs.terminal(&id.to_string()).as_path()).await;
        }
        open
    }
}

/// `<state>/run/<id>.sock`.
fn socket_of(dirs: &Dirs, id: TerminalId) -> PathBuf {
    dirs.supervisor_socket(&id.to_string()).as_path().to_owned()
}

/// Ends terminal `id` through its supervisor at `socket`: terminates it and waits for its exit
/// record.
async fn end(id: TerminalId, socket: &Path) -> Result<(), RpcError> {
    let failed = |e: ClientError| internal(format!("closing terminal {id}: {e}"));
    let client = Client::connect(socket, true).await.map_err(|e| match e {
        ClientError::Remote(ErrorBody {
            code: ErrorCode::WriterBusy,
            ..
        }) => RpcError::new(ErrorData::Busy, format!("terminal {id} is being closed")),
        e => failed(e),
    })?;
    let mut records = client
        .read_with_queue(0, RECORD_QUEUE)
        .await
        .map_err(failed)?;
    client.terminate(None).await.map_err(failed)?;
    let ended = async {
        while let Some(record) = records.next().await {
            if matches!(record.body, Body::Exit(_)) {
                return true;
            }
        }
        false
    };
    match tokio::time::timeout(CLOSE_TIMEOUT, ended).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(internal(format!(
            "closing terminal {id}: its supervisor went away"
        ))),
        Err(_) => Err(internal(format!(
            "terminal {id} didn't end within {}s",
            CLOSE_TIMEOUT.as_secs()
        ))),
    }
}

/// Whether a supervisor answers on `socket`.
async fn alive(socket: &Path) -> bool {
    Client::connect(socket, false).await.is_ok()
}

/// A terminal's description in its directory.
fn describe(dir: &Path) -> Option<Terminal> {
    let bytes = std::fs::read(dir.join("terminal.json")).ok()?;
    let terminal: Terminal = serde_json::from_slice(&bytes).ok()?;
    (dir.file_name()? == terminal.id.to_string().as_str()).then_some(terminal)
}

async fn remove(dir: &Path) {
    let dir = dir.to_owned();
    let removed = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(&dir)).await;
    if let Ok(Err(e)) = removed
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("removing a terminal's directory: {e}");
    }
}

/// A terminal's name from its directory: its last component, `~` for the home directory.
fn default_name(cwd: &RemotePath) -> String {
    let path = cwd.as_str().trim_end_matches('/');
    match path.rsplit('/').next() {
        Some("") | None => "/".to_owned(),
        Some(last) => last.chars().take(TERMINAL_NAME_MAX).collect(),
    }
}

/// `name`, or `name-2`, `name-3`, … when another terminal has it.
fn unique<'a>(name: String, taken: impl Iterator<Item = &'a str> + Clone) -> String {
    let free = |candidate: &str| !taken.clone().any(|t| t == candidate);
    if free(&name) {
        return name;
    }
    (2..)
        .map(|n| format!("{name}-{n}"))
        .find(|candidate| free(candidate))
        .unwrap_or(name)
}

fn invalid_params(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorData::InvalidParams, message)
}

fn internal(e: impl std::fmt::Display) -> RpcError {
    RpcError::new(ErrorData::InternalError, e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_from_the_directory_and_stay_unique() {
        let name = |cwd: &str| default_name(&RemotePath::new(cwd));
        assert_eq!(name("~"), "~");
        assert_eq!(name("~/work/fix-login-01ab"), "fix-login-01ab");
        assert_eq!(name("/srv/repo/"), "repo");
        assert_eq!(name("/"), "/");
        let taken = ["repo", "repo-2", "x"];
        assert_eq!(unique("repo".into(), taken.iter().copied()), "repo-3");
        assert_eq!(unique("x-2".into(), taken.iter().copied()), "x-2");
        assert_eq!(unique("new".into(), taken.iter().copied()), "new");
    }
}

//! The runtime's [`Agents`] port: the `pi` entry of `agents.toml`, driver selection
//! (`pi` → [`PiDriver`]), and the launch glue ([`crate::launch`]) that turns a start into a
//! supervisor spawn spec.

use std::sync::{Arc, Mutex, PoisonError};

use controlroom_credentials::AbsPath;
use controlroom_drivers::{Driver, FakeDriver, PiDriver};
use controlroom_protocol::session::DriverKind;
use controlroom_protocol::{ErrorData, Resource, RpcError};
use controlroom_runtime::ports::{AgentLaunch, Agents};
use controlroom_supervisor::SpawnSpec;

use super::agent::AgentSockets;
use crate::config::agents::{self as agents_config, AgentEntry, SESSION_AGENT};
use crate::config::credentials as credentials_config;
use crate::dirs::{Dirs, home};
use crate::launch::{self, Host, find_program};
use crate::shell::login_shell;

/// The server's agent.
pub struct ServerAgents {
    dirs: Dirs,
    /// The OAuth helper, once found (looked up again while missing).
    oauth_helper: Mutex<Option<AbsPath>>,
    /// The agent sockets; a launch binds its session's first.
    sockets: Arc<AgentSockets>,
}

impl ServerAgents {
    /// Agents of `dirs`, with the extension's socket served by `sockets`.
    pub fn new(dirs: Dirs, sockets: Arc<AgentSockets>) -> Self {
        Self {
            dirs,
            oauth_helper: Mutex::new(None),
            sockets,
        }
    }

    /// The session agent's entry, re-read from `agents.toml` so edits apply to the next start.
    fn entry(&self) -> Result<AgentEntry, RpcError> {
        let loaded = agents_config::load(&self.dirs);
        if let Some(e) = &loaded.error {
            tracing::warn!("{e}");
        }
        loaded.value.0.get(SESSION_AGENT).cloned().ok_or_else(|| {
            RpcError::new(
                ErrorData::NotFound {
                    resource: Resource::Agent,
                    id: SESSION_AGENT.to_owned(),
                },
                "no pi agent in agents.toml",
            )
        })
    }

    fn host(&self) -> Result<Host, RpcError> {
        let loaded = credentials_config::load(&self.dirs);
        if let Some(e) = &loaded.error {
            tracing::warn!("{e}");
        }
        let mut credentials = loaded
            .value
            .resolve(home().as_ref(), &self.dirs.pi_agent_dir())
            .map_err(|e| launch_failed(e.to_string()))?;
        // Settings › Models, re-read so changes apply to the next start.
        crate::models::merge::apply(&self.dirs, &mut credentials);
        let shell = login_shell();
        let oauth_helper = cached(&self.oauth_helper, &shell, &credentials.oauth_helper).ok();
        Ok(Host {
            dirs: self.dirs.clone(),
            shell,
            credentials,
            oauth_helper,
        })
    }
}

/// A program found once and remembered.
fn cached(
    slot: &Mutex<Option<AbsPath>>,
    shell: &AbsPath,
    setting: &str,
) -> Result<AbsPath, String> {
    let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(path) = slot.as_ref() {
        return Ok(path.clone());
    }
    let path = find_program(shell, setting)?;
    *slot = Some(path.clone());
    Ok(path)
}

/// A launch that can't be prepared: the agent can't start.
fn launch_failed(detail: String) -> RpcError {
    RpcError::new(
        ErrorData::AgentUnavailable {
            agent: SESSION_AGENT.to_owned(),
            detail: detail.clone(),
        },
        detail,
    )
}

impl Agents for ServerAgents {
    fn kind(&self) -> Result<DriverKind, RpcError> {
        Ok(self.entry()?.driver)
    }

    fn driver(&self, kind: DriverKind) -> Box<dyn Driver> {
        match kind {
            DriverKind::Fake => Box::new(FakeDriver::new(Default::default())),
            DriverKind::Pi | DriverKind::Unknown => Box::new(PiDriver::new()),
        }
    }

    fn spawn_spec(&self, start: &AgentLaunch) -> Result<SpawnSpec, RpcError> {
        let agent = self.entry()?;
        let host = self.host()?;
        let session = controlroom_credentials::SessionId::new(&start.session.to_string())
            .map_err(|e| launch_failed(e.to_string()))?;
        if let Err(e) = self.sockets.ensure(start.session) {
            // The agent still runs; its extension keeps retrying the socket.
            tracing::warn!("session {}: binding its agent socket: {e}", start.session);
        }
        let launch = launch::AgentLaunch {
            session,
            agent_name: SESSION_AGENT.to_owned(),
            agent,
            args: start.args.clone(),
            model_defaults: start.model_defaults.clone(),
        };
        let prepared = launch::prepare(&host, &launch).map_err(|e| launch_failed(e.to_string()))?;
        Ok(prepared.request.spec)
    }
}

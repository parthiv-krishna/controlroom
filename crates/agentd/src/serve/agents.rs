//! The runtime's [`Agents`] port: the `pi` entry of `agents.toml`, driver selection
//! (`pi` → [`PiDriver`]), the launch glue ([`crate::launch`]) that turns a start into a
//! supervisor spawn spec, and the configured model accounts ([`crate::models::Accounts`]).

use std::sync::Arc;

use controlroom_drivers::{Driver, FakeDriver, PiDriver};
use controlroom_protocol::session::DriverKind;
use controlroom_protocol::{ErrorData, Resource, RpcError};
use controlroom_runtime::ports::{AgentLaunch, Agents, KnownAccount};
use controlroom_supervisor::SpawnSpec;

use super::agent::AgentSockets;
use crate::config::agents::{self as agents_config, AgentEntry, SESSION_AGENT};
use crate::launch::{self, Launcher};
use crate::models::Accounts;

/// The agent's pi.
pub struct ServerAgents {
    launcher: Launcher,
    /// The agent sockets; a launch binds its session's first.
    sockets: Arc<AgentSockets>,
    accounts: Accounts,
}

impl ServerAgents {
    /// Agents launched by `launcher`, with the extension's socket served by `sockets`.
    pub fn new(launcher: Launcher, sockets: Arc<AgentSockets>, accounts: Accounts) -> Self {
        Self {
            launcher,
            sockets,
            accounts,
        }
    }

    /// The session agent's entry, re-read from `agents.toml` so edits apply to the next start.
    fn entry(&self) -> Result<AgentEntry, RpcError> {
        let loaded = agents_config::load(&self.launcher.dirs);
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
        let session = controlroom_credentials::SessionId::new(&start.session.to_string())
            .map_err(|e| launch_failed(e.to_string()))?;
        if let Err(e) = self.sockets.ensure(start.session) {
            // The agent still runs; its extension keeps retrying the socket.
            tracing::warn!("session {}: binding its agent socket: {e}", start.session);
        }
        launch::prepare(&self.launcher, &session, SESSION_AGENT, &agent, start)
            .map_err(|e| launch_failed(e.to_string()))
    }

    fn account(&self, name: &str) -> Option<KnownAccount> {
        self.accounts.get(name)
    }
}

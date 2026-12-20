//! What a user may reach (spec §3.1): an agent they may use (`crate::fleet::Viewer`), its
//! sessions, its schedules and its terminals. An agent, session or schedule they may not use is
//! refused with the same error as one that doesn't exist, so nobody can probe for them. The UI
//! API resolves every call to what it acts on and checks it here first (`crate::rpc::access`).

use controlroom_protocol::RpcError;
use controlroom_protocol::error::Resource;
use controlroom_protocol::ids::{AgentId, ScheduleId, SessionId};
use controlroom_protocol::ui::Schedule;

use super::Hub;
use crate::agentd::client::DaemonClient;
use crate::errors::not_found;
use crate::fleet::{no_agent, unknown_session};

impl Hub {
    /// Whether the user may use `agent`.
    pub(crate) fn may_use(&self, agent: &AgentId) -> bool {
        self.lock().usable.contains(agent)
    }

    /// Whether the user is an admin now (their latest sign-in's groups; an older login of theirs
    /// may say otherwise).
    pub(crate) fn is_admin(&self) -> bool {
        self.lock().admin
    }

    /// `Ok` if the user may use `agent`; else the error for an agent that isn't declared.
    pub(crate) fn agent(&self, agent: &AgentId) -> Result<(), RpcError> {
        if self.may_use(agent) {
            Ok(())
        } else {
            Err(no_agent(agent))
        }
    }

    /// The agent of `session`, if the user may use it; else `unknown_session`, as for a session
    /// no agent has.
    pub(crate) fn session_agent(&self, session: SessionId) -> Result<AgentId, RpcError> {
        self.fleet
            .session_agent(session)
            .ok()
            .filter(|agent| self.may_use(agent))
            .ok_or_else(|| unknown_session(session))
    }

    /// The connection to `agent`'s daemon for a call the user addresses to it, waking it if it
    /// sleeps (`crate::fleet::Fleet::agent_ready`); refused like [`Self::agent`], also when the
    /// user lost the agent while the call waited for it.
    pub(crate) async fn agent_ready(&self, agent: &AgentId) -> Result<DaemonClient, RpcError> {
        self.agent(agent)?;
        let ready = self.fleet.agent_ready(agent).await;
        self.agent(agent)?;
        ready
    }

    /// The connection to the daemon of the agent `session` runs on, for a call the user makes
    /// about it, waking the agent if it sleeps; refused like [`Self::session_agent`], also when
    /// the user lost the agent while the call waited for it.
    pub(crate) async fn session_ready(
        &self,
        session: SessionId,
    ) -> Result<(AgentId, DaemonClient), RpcError> {
        let agent = self.session_agent(session)?;
        let ready = self.fleet.agent_ready(&agent).await;
        if !self.may_use(&agent) {
            return Err(unknown_session(session));
        }
        Ok((agent, ready?))
    }

    /// A schedule of an agent the user may use; else `not_found`, as for one that doesn't
    /// exist.
    pub(crate) fn schedule(&self, id: ScheduleId) -> Result<Schedule, RpcError> {
        self.fleet
            .schedule(id)?
            .filter(|s| self.may_use(&s.agent))
            .ok_or_else(|| not_found(Resource::Schedule, id))
    }
}

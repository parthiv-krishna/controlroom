//! `session.restart`: relaunch the session's agent and resume its conversation. Some changes
//! only take effect at launch (the accounts and defaults of Settings › Models, `agents.toml`),
//! and agents outlive restarts of the agent daemon, so this is how a running agent gets them.
//!
//! A live agent restarts through the same relaunch as a restarting start fresh: its running run
//! stops (the UI confirms first) and nothing new is written to the old process. A stopped agent starts. Refused (`busy`) while the agent is starting or
//! already restarting, and for closed sessions (`invalid_state`). It ends a `model_unreachable`
//! problem: the user takes over from the automatic restarts (see `heal`).

use controlroom_protocol::RpcError;
use controlroom_protocol::agentd::SessionRestartParams;
use controlroom_protocol::ids::SessionId;
use controlroom_protocol::session::{SessionState, StartedBy};

use super::session::STOP_GRACE;
use super::start_mode_of;
use crate::core::{Core, Task};
use crate::errors::{busy, invalid_state};

impl Core {
    /// `session.restart` (see the module docs).
    pub(crate) fn restart(&mut self, params: &SessionRestartParams) -> Result<(), RpcError> {
        let id = params.id;
        let session = self.session(id)?;
        if session.data.closed() {
            return Err(invalid_state(SessionState::Closed, "session.restart"));
        }
        let live = session.has_process();
        if live && !(session.agent_live() && !session.live.relaunch) {
            return Err(busy("the agent is starting; try again"));
        }
        let by = start_mode_of(session)?;
        self.heal_reset(id)?;
        if live {
            self.restart_agent(id, by)
        } else {
            self.request_start(id, by)
        }
    }

    /// Stops the live agent and starts it again (`by`, normally a resume) once it is gone.
    pub(crate) fn restart_agent(&mut self, id: SessionId, by: StartedBy) -> Result<(), RpcError> {
        let session = self.session_mut(id)?;
        session.data.pending_start = Some(by);
        session.live.relaunch = true;
        if let Some(attachment) = &session.live.attachment {
            let conn = attachment.conn.clone();
            self.task(Task::Terminate(conn, STOP_GRACE));
        }
        Ok(())
    }
}

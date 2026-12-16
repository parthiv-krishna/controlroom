//! The UI's terminals (`terminal.*`): the agent daemon's, for one agent. The controller records
//! which agent reported each terminal and refuses a terminal through any other agent; the bytes
//! flow on `/api/stream/terminal/<agent>/<id>` ([`crate::terminal`]).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agentd::TerminalOpenParams;
use crate::ids::{AgentId, TerminalId};

/// Params of the UI `terminal.open`: the agent daemon's, on one agent (logged with the device).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UiTerminalOpenParams {
    /// The agent.
    pub agent: AgentId,
    /// The agent daemon's params.
    #[serde(flatten)]
    pub open: TerminalOpenParams,
}

/// Params of the UI `terminal.close`: one terminal of an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UiTerminalRef {
    /// The agent.
    pub agent: AgentId,
    /// The terminal.
    pub id: TerminalId,
}

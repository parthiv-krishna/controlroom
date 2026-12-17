//! `terminal.*`: an agent's terminals, on its own daemon. The controller records which agent
//! reported each terminal (the hub's owner index), refuses a terminal through another agent,
//! and logs every opening and closing with the device. A stopped, failed or sleeping agent has
//! no terminals: they died with its VM. Opening one wakes a sleeping agent; listing or closing
//! them doesn't.

use controlroom_protocol::agentd::methods::{TerminalClose, TerminalListMethod, TerminalOpen};
use controlroom_protocol::agentd::{Terminal, TerminalList, TerminalRef};
use controlroom_protocol::ids::AgentId;
use controlroom_protocol::ui::{UiTerminalOpenParams, UiTerminalRef};
use controlroom_protocol::{Ack, ErrorData, NoParams, Resource, RpcError};

use super::Conn;
use super::passthrough::{agentd_error, device};
use crate::errors::internal;
use crate::hub::Rest;
use crate::limits::{bound_terminal, bound_terminals};

/// `terminal.open`.
pub(super) async fn open(conn: &Conn, p: UiTerminalOpenParams) -> Result<Terminal, RpcError> {
    let hub = &conn.hub;
    let mut terminal = hub
        .agent_ready(&p.agent)
        .await?
        .call::<TerminalOpen>(&p.open)
        .await
        .map_err(|e| agentd_error(&p.agent, e))?;
    bound_terminal(&mut terminal);
    if !hub.terminal_opened(&p.agent, &terminal) {
        return Err(internal(format!(
            "agent {} answered with terminal {}, another agent's",
            p.agent, terminal.id
        )));
    }
    tracing::info!(agent = %p.agent, terminal = %terminal.id, name = %terminal.name, device = %device(conn), "terminal opened");
    Ok(terminal)
}

/// `terminal.list`: none while the agent is stopped, failed, asleep or waking.
pub(super) async fn list(conn: &Conn, agent: &AgentId) -> Result<TerminalList, RpcError> {
    let hub = &conn.hub;
    let asleep = matches!(hub.rest(agent), Some(Rest::Asleep | Rest::Waking { .. }));
    let client = match hub.agent_client(agent) {
        Ok(client) => client,
        Err(e)
            if asleep
                || matches!(
                    e.data,
                    Some(ErrorData::AgentStopped { .. } | ErrorData::AgentFailed { .. })
                ) =>
        {
            hub.agent_terminals_gone(agent);
            return Ok(TerminalList::default());
        }
        Err(e) => return Err(e),
    };
    let mut list = client
        .call::<TerminalListMethod>(&NoParams {})
        .await
        .map_err(|e| agentd_error(agent, e))?;
    bound_terminals(&mut list.terminals);
    Ok(TerminalList {
        terminals: hub.terminals_listed(agent, list.terminals),
    })
}

/// `terminal.close`: on the agent that owns the terminal only. A sleeping or waking agent's
/// terminals died with its VM: closing one is done at once.
pub(super) async fn close(conn: &Conn, p: UiTerminalRef) -> Result<Ack, RpcError> {
    let hub = &conn.hub;
    if hub
        .terminal_owner(p.id)
        .is_some_and(|owner| owner != p.agent)
    {
        tracing::warn!(agent = %p.agent, terminal = %p.id, "refused closing another agent's terminal");
        return Err(RpcError::new(
            ErrorData::NotFound {
                resource: Resource::Terminal,
                id: p.id.to_string(),
            },
            format!("agent {} has no terminal {}", p.agent, p.id),
        ));
    }
    if matches!(hub.rest(&p.agent), Some(Rest::Asleep | Rest::Waking { .. })) {
        hub.terminal_ended(p.id);
        return Ok(Ack {});
    }
    hub.agent_ready(&p.agent)
        .await?
        .call::<TerminalClose>(&TerminalRef { id: p.id })
        .await
        .map_err(|e| agentd_error(&p.agent, e))?;
    hub.terminal_ended(p.id);
    tracing::info!(agent = %p.agent, terminal = %p.id, device = %device(conn), "terminal closed");
    Ok(Ack {})
}

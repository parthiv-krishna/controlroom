//! The event buses. Subsystems that react to session changes subscribe and keep their own
//! state, instead of growing the hub or the fleet: a user's hub has one for what the user may
//! see (the notifier: attention and push, with the user's read marks), the fleet one for every
//! agent (the scheduler, terminal streams waiting for an agent).
//!
//! Events are sent under the lock of their hub or of the fleet, so every subscriber sees them in
//! feed order. A bus is bounded: a subscriber that falls behind is told how many events it
//! missed.

use controlroom_protocol::ids::{AgentId, SessionId};
use controlroom_protocol::session::SessionSummary;

/// How many events a slow subscriber may fall behind.
pub(crate) const BUS_CAPACITY: usize = 1024;

/// Something changed.
#[derive(Debug, Clone)]
pub(crate) enum BusEvent {
    /// A session of `agent` appeared or its summary changed.
    Session {
        agent: AgentId,
        previous: Option<Box<SessionSummary>>,
        current: Box<SessionSummary>,
    },
    /// A session was deleted.
    SessionRemoved { session_id: SessionId },
    /// The link to an agent's daemon came up (`true`) or went down (the fleet's bus).
    Agent { connected: bool },
    /// A UI client's focus changed, or a visible client disconnected: the user may have left
    /// (held pushes are re-evaluated; a hub's bus).
    PresenceChanged,
}

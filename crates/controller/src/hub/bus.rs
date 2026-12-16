//! The hub's event bus. Subsystems that react to session changes subscribe here and keep their
//! own state, instead of growing the hub: the notifier (attention and push) and the scheduler.
//!
//! Events are sent under the hub lock, so every subscriber sees them in feed order. The bus is
//! bounded: a subscriber that falls behind is told how many events it missed.

use controlroom_protocol::ids::SessionId;
use controlroom_protocol::session::SessionSummary;

/// How many events a slow subscriber may fall behind.
pub(crate) const BUS_CAPACITY: usize = 1024;

/// Something changed in the hub.
#[derive(Debug, Clone)]
pub(crate) enum BusEvent {
    /// A session (the agent daemon's) appeared or its summary changed.
    Session {
        previous: Option<Box<SessionSummary>>,
        current: Box<SessionSummary>,
    },
    /// A session was deleted.
    SessionRemoved { session_id: SessionId },
    /// The link to the agent daemon came up (`true`) or went down.
    Agentd { connected: bool },
    /// A UI client's focus changed, or a visible client disconnected: the user may have left
    /// (held pushes are re-evaluated).
    PresenceChanged,
}

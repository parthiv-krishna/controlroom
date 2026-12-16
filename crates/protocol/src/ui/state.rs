//! The aggregated state feed (`state.subscribe`): the agent daemon's sessions and the
//! controller's own data, behind one epoch+rev cursor.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ids::{
    ContactGrantId, DeviceId, Epoch, Rev, ScheduleId, SessionId, SubscriptionId, TaskId,
};
use crate::session::SessionSummary;
use crate::ui::{ContactGrant, Device, Schedule, Task};

/// A position in the state feed. A new `epoch` (the controller restarted) invalidates every
/// `rev`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct StateCursor {
    /// The feed's lifetime.
    pub epoch: Epoch,
    /// The revision within it.
    pub rev: Rev,
}

/// Params of `state.subscribe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct StateSubscribeParams {
    /// The last cursor the client applied, or `null` for a fresh start.
    pub since: Option<StateCursor>,
}

/// Everything the state feed describes. Contact requests are the `contact` requests in the
/// sessions' `requests`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct StateSnapshot {
    /// Every session.
    pub sessions: Vec<SessionSummary>,
    /// Every task.
    pub tasks: Vec<Task>,
    /// Every contact grant.
    pub contact_grants: Vec<ContactGrant>,
    /// Every schedule.
    pub schedules: Vec<Schedule>,
    /// Every device of the user.
    pub devices: Vec<Device>,
    /// The agent sessions run on.
    pub agent: AgentLink,
}

/// The agent the controller runs sessions on (the manifest's), and whether it is reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentLink {
    /// The agent's name; `null` when no agent is declared, so no session can run.
    pub name: Option<String>,
    /// The controller is connected to the agent's daemon. While it isn't (the agent is
    /// stopped or starting), session commands fail with `timeout`.
    pub reachable: bool,
}

/// Result of `state.subscribe`. With a `snapshot` (fresh start, another epoch, or a cursor too
/// old), the snapshot replaces the client's state and `state.events` follow from `cursor`.
/// Without one, `state.events` follow with every change after `since`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct StateSubscribeResult {
    /// Identifies this subscription.
    pub subscription_id: SubscriptionId,
    /// The current cursor.
    pub cursor: StateCursor,
    /// The full state at `cursor`, when needed.
    pub snapshot: Option<StateSnapshot>,
}

/// One change in the state feed, tagged by `kind`. Upserts carry the whole object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StateEvent {
    /// A session appeared or changed.
    SessionUpserted {
        /// The session.
        session: Box<SessionSummary>,
    },
    /// A session was deleted.
    SessionRemoved {
        /// The session.
        session_id: SessionId,
    },
    /// A task was created or changed.
    TaskUpserted {
        /// The task.
        task: Task,
    },
    /// A task was deleted.
    TaskRemoved {
        /// The task.
        task_id: TaskId,
    },
    /// A contact grant was created.
    ContactGrantUpserted {
        /// The contact grant.
        contact_grant: ContactGrant,
    },
    /// A contact grant was revoked or used up.
    ContactGrantRemoved {
        /// The contact grant.
        contact_grant_id: ContactGrantId,
    },
    /// A schedule was created or changed (including its runs).
    ScheduleUpserted {
        /// The schedule.
        schedule: Schedule,
    },
    /// A schedule was deleted.
    ScheduleRemoved {
        /// The schedule.
        schedule_id: ScheduleId,
    },
    /// A device was registered or changed.
    DeviceUpserted {
        /// The device.
        device: Device,
    },
    /// A device was removed. If it is this browser, it has been signed out.
    DeviceRemoved {
        /// The device.
        device_id: DeviceId,
    },
    /// The agent link changed (the agent's daemon connected or went away).
    AgentChanged {
        /// The link now.
        agent: AgentLink,
    },
    /// An event this build doesn't know; ignore it (the rev still counts).
    #[serde(other)]
    Unknown,
}

/// A [`StateEvent`] with its revision; on the wire the event's fields sit next to `rev`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct StateChange {
    /// The revision within the current epoch.
    pub rev: Rev,
    /// What changed.
    #[serde(flatten)]
    pub event: StateEvent,
}

/// Params of the `state.events` notification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct StateEventsParams {
    /// The subscription.
    pub subscription_id: SubscriptionId,
    /// Changes in `rev` order.
    pub changes: Vec<StateChange>,
}

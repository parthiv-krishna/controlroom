//! The aggregated state feed (`state.subscribe`): the agent daemon's sessions and the
//! controller's own data, behind one epoch+rev cursor.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ids::{
    AgentId, ContactGrantId, DeviceId, Epoch, Rev, ScheduleId, SessionId, SubscriptionId, TaskId,
};
use crate::ui::{Agent, ContactGrant, Device, Schedule, Task, UiSessionSummary};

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
    /// Every session of every agent.
    pub sessions: Vec<UiSessionSummary>,
    /// Every task.
    pub tasks: Vec<Task>,
    /// Every contact grant.
    pub contact_grants: Vec<ContactGrant>,
    /// Every schedule.
    pub schedules: Vec<Schedule>,
    /// Every device of the user.
    pub devices: Vec<Device>,
    /// Every declared agent, by name; none: no session can run.
    pub agents: Vec<Agent>,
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
        session: Box<UiSessionSummary>,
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
    /// An agent was declared or its state changed.
    AgentChanged {
        /// The agent now.
        agent: Agent,
    },
    /// An agent is no longer declared; its sessions were removed before.
    AgentRemoved {
        /// The agent.
        name: AgentId,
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

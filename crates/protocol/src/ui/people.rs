//! Devices, push notifications and contact grants.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::ids::{AgentId, ContactGrantId, DeviceId, SessionId, UnixMillis};
use crate::session::DeviceRef;

/// A browser the user signed in from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct Device {
    /// The device.
    pub device_id: DeviceId,
    /// User-chosen label (default: a guess such as "Firefox on Linux").
    pub label: String,
    /// When it was registered.
    pub created_at: UnixMillis,
    /// When it last connected.
    pub last_seen: UnixMillis,
    /// Whether it has a push subscription.
    pub push: bool,
}

/// Params of `devices.register`, sent after `hello`. Idempotent: an existing device keeps its
/// server-side label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DevicesRegisterParams {
    /// The device.
    pub device_id: DeviceId,
    /// The label to use if the device is new.
    pub label: String,
}

/// Params of `devices.rename`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DevicesRenameParams {
    /// The device.
    pub device_id: DeviceId,
    /// The new label.
    pub label: String,
}

/// Params of `devices.remove`: revokes the device's login sessions, closes its WebSockets and
/// drops its push subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DeviceRefParams {
    /// The device.
    pub device_id: DeviceId,
}

/// Which events push to devices, and when.
///
/// Every push waits `delay_s`, then goes out only if its attention is still pending. While
/// `hold_while_active` is on and any of the owner's devices is active (a visible, focused
/// client with user input within `idle_s`), pushes go to no device; they are sent once nobody
/// is active anymore, if still pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct NotificationPreferences {
    /// Blocking approvals, failures and interruptions.
    pub attention: bool,
    /// Non-blocking questions (in-app only by default).
    pub questions: bool,
    /// Finished runs with unread output.
    pub turn_end: bool,
    /// Which of the agent's notices push (default: warnings and errors). Info notices never do.
    #[serde(default)]
    pub agent_notices: NoticePush,
    /// Hold pushes while the user is active on any device (default on).
    pub hold_while_active: bool,
    /// How long a push waits before it is sent (seconds; default 30, at most an hour).
    pub delay_s: u32,
    /// How long after the last input a device stops being active (seconds; default 120,
    /// from a minute to an hour).
    pub idle_s: u32,
}

/// Which of the agent's notices (`notify_user`) push.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum NoticePush {
    /// Warnings and errors (the default).
    #[default]
    WarningAndError,
    /// Errors only.
    Error,
    /// None (they still show in-app).
    Off,
    /// A choice this build doesn't know; treated as the default.
    #[serde(other)]
    Unknown,
}

/// Params of `notifications.set_preferences`. Absent fields are left unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct NotificationsSetPreferencesParams {
    /// Push on attention.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<bool>,
    /// Push on questions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub questions: Option<bool>,
    /// Push on finished runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_end: Option<bool>,
    /// Which agent notices push.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_notices: Option<NoticePush>,
    /// Hold pushes while the user is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_while_active: Option<bool>,
    /// The push delay (seconds, at most an hour).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_s: Option<u32>,
    /// The idle window (seconds, from a minute to an hour).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_s: Option<u32>,
}

/// Params of `notifications.subscribe`: attach a Web Push subscription to a device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct NotificationsSubscribeParams {
    /// The device.
    pub device_id: DeviceId,
    /// The browser's `PushSubscription.toJSON()`.
    #[ts(type = "unknown")]
    pub subscription: Value,
}

/// How long a contact grant lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ContactScope {
    /// One operation.
    Once,
    /// The pair of sessions, until revoked.
    Pair,
    /// A scope this build doesn't know.
    #[serde(other)]
    Unknown,
}

/// A user-approved permission for two sessions of one agent to contact each other outside the
/// default policy (same task, parent and child). Contact never crosses agents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ContactGrant {
    /// The contact grant.
    pub id: ContactGrantId,
    /// The agent both sessions run on.
    pub agent: AgentId,
    /// The requesting session.
    pub from: SessionId,
    /// The contacted session.
    pub to: SessionId,
    /// How long it lasts.
    pub scope: ContactScope,
    /// When it was granted.
    pub granted_at: UnixMillis,
    /// The granting device.
    pub by: Option<DeviceRef>,
}

/// Params of `contact_grants.revoke`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ContactGrantsRevokeParams {
    /// The contact grant.
    pub contact_grant_id: ContactGrantId,
}

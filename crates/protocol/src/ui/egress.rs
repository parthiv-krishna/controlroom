//! An agent's egress log (`agent.egress_log`): the requests its egress proxy took, newest first,
//! read by the controller from the egress's rotated JSON-lines files.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ids::{AgentId, UnixMillis};

/// Which lines `agent.egress_log` returns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EgressLogFilter {
    /// Every line.
    #[default]
    All,
    /// Only the requests the egress refused (and the counts of those it didn't log).
    Denied,
}

/// Params of `agent.egress_log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EgressLogParams {
    /// The agent.
    pub agent: AgentId,
    /// Only lines older than this (the previous page's `next_before`); `null` for the newest.
    #[serde(default)]
    pub before: Option<UnixMillis>,
    /// At most this many lines (1 to 200); a page may hold a few more, as it never splits one
    /// millisecond.
    pub limit: u32,
    /// Which lines.
    #[serde(default)]
    pub filter: EgressLogFilter,
}

/// How a request left the agent's VM (or didn't).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EgressKind {
    /// A route (a file route or an account's).
    Route,
    /// A CONNECT tunnel.
    Connect,
    /// Plain HTTP to a host that isn't a route (always refused).
    Http,
    /// The count of denied requests the egress didn't log (rate-limited).
    Suppressed,
    /// A kind this build doesn't know.
    #[serde(other)]
    Unknown,
}

/// The egress's decision on a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EgressDecision {
    /// Let through (its upstream may still have failed: see `status`).
    Allowed,
    /// Refused.
    Denied,
    /// A decision this build doesn't know.
    #[serde(other)]
    Unknown,
}

/// One line of an agent's egress log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EgressLogEntry {
    /// When the request ended.
    pub ts: UnixMillis,
    /// How it left.
    pub kind: EgressKind,
    /// The request method (`CONNECT` for tunnels).
    pub method: Option<String>,
    /// The destination host as the guest named it.
    pub host: Option<String>,
    /// The destination port.
    pub port: Option<u16>,
    /// The route's name (an account's is `account:<name>`).
    pub route: Option<String>,
    /// The normalized path, without the query, on routes.
    pub path: Option<String>,
    /// The status returned to the guest (200 for an established tunnel).
    pub status: Option<u16>,
    /// Allowed or denied.
    pub decision: EgressDecision,
    /// Why it was denied or failed.
    pub reason: Option<String>,
    /// For `suppressed`: how many denied requests weren't logged.
    pub suppressed: Option<u64>,
}

/// Result of `agent.egress_log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EgressLogPage {
    /// The lines, newest first.
    pub entries: Vec<EgressLogEntry>,
    /// Pass as `before` for the next (older) page; `null` when there is none.
    pub next_before: Option<UnixMillis>,
}

//! Wire types for controlroom's JSON-RPC APIs, and the source of the generated TypeScript in
//! `web/src/lib/protocol/` (UI API) and `extensions/pi/src/protocol/` (agent API). See `docs/protocol.md` for the overview.
//!
//! pi runs in an agent's VM, under its agent daemon (`controlroom-agentd`). The APIs:
//!
//! - [`agentd`]: controller ↔ `controlroom-agentd` (sessions, settings, the agent's models);
//! - [`accounts`]: controller ↔ `controlroom-accounts` (Settings › Models);
//! - [`agent`]: the agent's extension (`@controlroom/pi`) ↔ the agent daemon, per session;
//! - [`ui`]: browser ↔ controller;
//! - [`terminal`]: the terminal streams (browser ↔ controller ↔ agent daemon).
//!
//! [`manifest`] is the agent manifest the host module writes (agents, their sockets and
//! accounts).
//!
//! Areas:
//! - [`ids`]: ULID and string ids, `RemotePath`, `UnixMillis`, `Seq`, `Rev`;
//! - [`jsonrpc`]: envelopes, tolerant parsing, the [`Method`] / [`NotificationMethod`] traits;
//! - [`error`]: typed error kinds;
//! - [`version`]: protocol versions and `hello` capabilities;
//! - [`session`]: the agent-neutral session model (summary, detail, requests, todos);
//! - [`timeline`]: timeline items and ops;
//! - [`typescript`]: TypeScript generation.
//!
//! **Conventions:**
//! - Field and enum names are `snake_case`; tagged unions use a `kind` tag (`op` for timeline
//!   ops, `outcome` for results, `method` for calls).
//! - Every enum a peer receives has an `unknown` fallback, so a newer peer's additions decode
//!   instead of failing the message. Params-only enums have none: an unknown value there is an
//!   `invalid_params` error for that call.
//! - Unknown fields are ignored.
//! - Optional *params* fields may be omitted; optional *result* fields are present as `null`.
//! - No agent-specific payloads: drivers translate agent formats into these types.

#![warn(missing_docs)]

#[macro_use]
mod macros;

pub mod accounts;
pub mod agent;
pub mod agentd;
pub mod error;
pub mod ids;
pub mod jsonrpc;
pub mod manifest;
pub mod session;
pub mod terminal;
pub mod timeline;
pub mod typescript;
pub mod ui;
pub mod version;

pub use error::{ErrorData, Resource, RpcError};
pub use ids::{RemotePath, Rev, Seq, UnixMillis};
pub use jsonrpc::{
    Ack, Message, MessageError, Method, NoParams, NotificationMethod, RpcId, RpcNotification,
    RpcOutcome, RpcRequest, RpcResponse,
};
pub use version::{
    AGENT_PROTOCOL_VERSION, AGENTD_PROTOCOL_VERSION, Capability, ProtocolVersion,
    UI_PROTOCOL_VERSION,
};

//! The controller: client store, hub and event bus, the agent manager and the links to the
//! agents' daemons, UI API, attention and push. The web shell (`crates/web`) wraps it in HTTP.
//!
//! # Shell-facing API
//!
//! **Start and stop.** [`Controller::start`] with a [`ControllerConfig`]: the SQLite store
//! path, the server version, the [`AuthPolicy`] (mode plus OIDC allow-list), optional Web Push
//! ([`PushConfig::web_push`] with the VAPID key credential file), the agent manifest, `systemctl`,
//! the accounts service's socket and [`Tuning`]. It must run inside a Tokio runtime.
//! [`Controller::shutdown`] closes every connection.
//!
//! **Authentication.** The shell verifies the login (OIDC callback, or the dev token on
//! loopback) and passes an [`Identity`] to [`Controller::resolve`], which applies the
//! allow-list and the roles and returns a [`Principal`]: the user (its owner, [`OwnerId`], is the
//! subject), an admin or not. [`Controller::create_login`] stores a login session tagged with the
//! auth mode, subject and groups (the groups also decide which agents the user may use, as of
//! their latest sign-in) and returns the cookie token and CSRF token
//! ([`NewLogin`]); only the token's hash is stored. On **every HTTP request**, call
//! [`Controller::authenticate`] with the cookie token: it slides the expiry and re-checks the
//! mode, allow-list and roles ([`Authenticated`]). [`Controller::logout`],
//! [`Controller::revoke_device`] and [`Controller::revoke_owner`] revoke login sessions **and
//! close the affected open connections**.
//!
//! **UI connections.** For each WebSocket, [`Controller::open_client`] returns a [`UiClient`]:
//! pass every text frame from the browser to [`UiClient::send`] (it waits while the
//! connection is at its concurrency cap, so read the socket in the same task), and write
//! every frame from [`UiClient::recv`] to the socket ([`UiClient::split`] gives two halves
//! for separate tasks). `recv` returning `None` means the controller closed the connection;
//! [`UiClient::close_reason`] says why ([`CloseReason::Unauthenticated`]: sign in again;
//! [`CloseReason::Overflow`]: the tab fell behind and should reconnect;
//! [`CloseReason::Shutdown`]). Dropping the client (or both halves) ends its subscriptions and
//! focus. Every request re-checks the login session and allow-list, and frames are one
//! JSON-RPC message each (no batches, no newlines).
//!
//! **Terminal streams.** For each terminal WebSocket, [`Controller::open_terminal`] (async: it
//! may ask the agent for its terminals) returns a [`TerminalStream`] once the named agent owns
//! the terminal; feed binary frames to [`TerminalInput::send`], resizes to
//! [`TerminalInput::resize`], and write every [`TerminalFrame`] from [`TerminalOutput::recv`]
//! (`Output` as binary, `Event` as text). `recv` returning `None` ends it;
//! [`TerminalOutput::close_reason`] says why, like a UI connection's.
//!
//! **Push.** The browser subscribes through the UI API (`notifications.subscribe`);
//! [`Controller::subscribe_push`] does the same for an HTTP endpoint if the shell prefers one.
//! [`Controller::vapid_public_key`] is the browser's `applicationServerKey`.
//!
//! **Maintenance.** Call [`Controller::purge_expired_logins`] now and then.
//!
//! # Modules
//!
//! - [`store`]: the owner-scoped SQLite client store, with column-targeted writes;
//! - `fleet`: every declared agent, shared by the users' hubs (the agents, their links, their
//!   sessions, terminals and schedules, and who may use which agent);
//! - `hub`: one user's live state (their state feed of the agents they may use, session fan-out,
//!   UI clients, read marks) and its event bus;
//! - `agents`: the agent manager (the manifest, the agents' VM units, lifecycle, upgrades);
//! - `agentd`: the links to the agents' daemons and their JSON-RPC client;
//! - `egress_log`: reading an agent's egress log for its Agent page;
//! - `terminals`: the terminal streams into the agents' VMs;
//! - `limits`: what one agent may cost the controller (bounds and rates);
//! - `rpc`: the UI API (connection handling, ordering contract, handlers by namespace,
//!   table-driven pass-through);
//! - `attention` and `notify`: server-owned attention and Web Push delivery;
//! - `schedules`: the scheduler that wakes sessions on cron or interval specs ([`Clock`] in
//!   [`Tuning`] is its time source).

mod accounts;
mod agentd;
mod agents;
mod attention;
mod auth;
mod config;
mod controller;
mod egress_log;
mod errors;
mod fleet;
mod hub;
mod limits;
mod notify;
mod rpc;
mod schedules;
pub mod store;
mod terminals;
#[cfg(all(unix, feature = "test-support"))]
pub mod test_support;

pub use auth::{
    AuthError, AuthPolicy, Authenticated, DEV_SUBJECT, Identity, NewLogin, Principal, token_hash,
};
pub use config::{Backoff, ControllerConfig, Tuning};
pub use controller::{Controller, StartError};
pub use hub::CloseReason;
pub use limits::Rate;
pub use notify::{PushConfig, PushOutcome, PushSender, VapidKey, VapidKeyError, WebPushSender};
pub use rpc::{Closed, UiClient, UiReceiver, UiSender};
pub use schedules::{Clock, ManualClock};
pub use store::OwnerId;
pub use terminals::{TerminalClosed, TerminalFrame, TerminalInput, TerminalOutput, TerminalStream};

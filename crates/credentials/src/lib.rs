//! Model credentials for controlroom sessions (spec §11): the session's pi agent dir with
//! stand-in credentials, where the real ones come from, and the routes they may be sent on.
//!
//! - [`agent_dir`]: the per-session pi agent dir with stand-in credentials (§11.3, §11.4);
//! - [`credential`]: the server-side key lookup behind `controlroom-agentd credential` (§11.3);
//! - [`route`]: a provider's credential route (upstream, allowed endpoints, header), its
//!   `METHOD /path-glob` rules and the normalized request paths they match;
//! - [`credentials_socket`]: the messages an agent's egress exchanges with the accounts
//!   service;
//! - [`layout`], [`names`], [`paths`]: the session directories, validated names and absolute
//!   paths.

pub mod agent_dir;
pub mod credential;
pub mod credentials_socket;
mod fsutil;
pub mod layout;
pub mod names;
pub mod paths;
pub mod route;

pub use layout::SessionLayout;
pub use names::{Domain, Name, SessionId};
pub use paths::AbsPath;

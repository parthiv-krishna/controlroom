//! Model credentials as an agent sees them (spec §11): the stand-ins its pi holds, the agent dir
//! they go into, the routes the real credentials take, and the preset table the accounts service
//! and the agents share (R10).
//!
//! - [`stand_ins`]: what stands in for a real credential in the agent;
//! - [`pi_config`]: pi's agent dir in the agent's VM, from the agent's own pi configuration and
//!   its accounts (`models.configure`);
//! - [`presets`]: per provider (and for custom gateways), the route, pi's base path and the test;
//! - [`route`]: `METHOD /path-glob` rules and the normalized request paths they match, and
//!   upstream origins;
//! - [`credentials_socket`]: the messages an agent's egress exchanges with the accounts
//!   service;
//! - [`names`], [`paths`]: validated names and absolute paths;
//! - [`fsutil`]: private files and directories.

pub mod credentials_socket;
pub mod fsutil;
pub mod names;
pub mod paths;
pub mod pi_config;
pub mod presets;
pub mod route;
pub mod stand_ins;

pub use fsutil::PathIoError;
pub use names::{Domain, Name, SessionId};
pub use paths::AbsPath;

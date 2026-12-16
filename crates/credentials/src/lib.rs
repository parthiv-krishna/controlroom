//! Model credentials for controlroom sessions (spec §11): the session's pi agent dir with
//! stand-in credentials, where the real ones come from, and the routes they may be sent on.
//!
//! - [`agent_dir`]: the per-session pi agent dir with stand-in credentials (§11.1, §11.3);
//! - [`credential`]: the server-side key lookup behind `controlroom-agentd credential` (§11.3);
//! - [`route`]: a provider's credential route (upstream, allowed endpoints, header);
//! - [`layout`], [`names`], [`paths`]: the session directories, validated names and absolute
//!   paths.

pub mod agent_dir;
pub mod credential;
mod fsutil;
pub mod layout;
pub mod names;
pub mod paths;
pub mod route;

pub use layout::SessionLayout;
pub use names::{Domain, Name, SessionId};
pub use paths::AbsPath;

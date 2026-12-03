//! controlroom-agentd: the agent daemon on the server (design §1), as a library behind the
//! `controlroom-agentd` binary's subcommands. It runs the session runtime behind a local unix
//! socket (the agent daemon API, served to the controller), launches pi under nono locally
//! through detached supervisors, serves each session's agent socket (@controlroom/pi with
//! remote tools), and reaches hosts only through the controller's host bridge.
//!
//! - [`dirs`], [`config`], [`version`], [`shell`]: paths, configuration and helpers;
//! - [`environment`]: the inherited variables removed at startup (`NONO_*`, provider keys);
//! - [`instance`], [`serve`]: the single instance and the APIs it serves;
//! - [`launch`]: pi launch glue (session dirs, nono profile, supervisor spawn spec);
//! - [`login`], [`credential`], [`broker`]: model credentials (OAuth sign-in, nono's credential
//!   helper, the token broker that keeps sign-ins fresh and serves it);
//! - [`doctor`], [`ctl`]: environment checks and the debug client;
//! - [`supervise`]: the supervisor entry point.

pub mod broker;
pub mod config;
pub mod credential;
pub mod ctl;
pub mod dirs;
pub mod doctor;
pub mod environment;
pub mod instance;
pub mod launch;
pub mod login;
pub mod models;
pub mod serve;
pub mod shell;
pub mod supervise;
pub mod version;

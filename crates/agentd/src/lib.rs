//! controlroom-agentd: the agent daemon on the server (design §1), as a library behind the
//! `controlroom-agentd` binary's subcommands. It runs the session runtime behind a local unix
//! socket (the agent daemon API, served to the controller), launches pi locally through
//! detached supervisors, and serves each session's agent socket (@controlroom/pi).
//!
//! - [`dirs`], [`config`], [`version`], [`shell`], [`token`]: paths, configuration and helpers;
//! - [`environment`]: the inherited provider keys removed at startup;
//! - [`instance`], [`serve`]: the single instance and the APIs it serves;
//! - [`launch`]: pi launch glue (session dirs, supervisor spawn spec);
//! - [`login`], [`credential`], [`broker`]: model credentials (OAuth sign-in, the credential
//!   command, the token broker that keeps sign-ins fresh and serves them);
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
pub mod token;
pub mod version;

//! controlroom-agentd: the agent daemon in an agent's VM (spec §3, §6, §11.1), as a library
//! behind the `controlroom-agentd` binary's subcommands. It runs the session runtime behind the
//! agent daemon API (vsock port 1024 for the controller, a local unix socket for debugging),
//! launches pi as the agent's user through detached supervisors, serves each session's agent
//! socket (@controlroom/pi), and writes pi's agent dir from the controller's `models.configure`.
//!
//! - [`dirs`], [`config`], [`version`], [`shell`], [`token`]: paths, configuration and helpers;
//! - [`agent_user`]: the user pi runs as;
//! - [`instance`], [`serve`]: the single instance and the APIs it serves;
//! - [`launch`]: pi launch glue (the supervisor's spawn spec);
//! - [`models`], [`pi_dir`]: pi's agent dir and the models it offers;
//! - [`doctor`], [`ctl`]: environment checks and the debug client;
//! - [`supervise`]: the supervisor entry point.

pub mod agent_user;
pub mod config;
pub mod ctl;
pub mod dirs;
pub mod doctor;
pub mod instance;
pub mod launch;
pub mod models;
pub mod pi_dir;
pub mod serve;
pub mod shell;
pub mod supervise;
pub mod token;
pub mod version;

//! controlroom-accounts: the accounts service on the host (spec §3, §11.3; R4, R10, R12). It
//! holds the model accounts (keys, gateways, OAuth sign-ins), keeps sign-ins fresh, and serves
//! them two ways: the models API for the controller (Settings › Models, and what an agent's pi
//! gets) and the credentials socket for the egress processes (an account's route and token, to
//! the agents that declare it). No agent ever sees a real credential.
//!
//! - [`dirs`], [`fsutil`], [`users`]: files and host names;
//! - [`credential`], [`broker`]: where credentials come from, and the token broker;
//! - [`models`]: Settings › Models and the accounts as the agents see them;
//! - [`api`], [`credentials_socket`], [`serve`]: the two sockets and the service;
//! - [`login`]: `controlroom-accounts login`, a sign-in from a terminal.

pub mod api;
pub mod broker;
pub mod credential;
pub mod credentials_socket;
pub mod dirs;
pub mod fsutil;
pub mod login;
pub mod models;
pub mod serve;
#[cfg(test)]
pub(crate) mod test_support;
pub mod users;

/// Logs to stderr (the unit's journal), filtered by `CONTROLROOM_ACCOUNTS_LOG`.
pub fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_env("CONTROLROOM_ACCOUNTS_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .try_init();
}

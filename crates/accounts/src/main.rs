//! controlroom-accounts: serve, login.

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use controlroom_accounts::{login, serve};

/// The controlroom accounts service: model accounts, their sign-ins and credentials.
#[derive(Parser)]
#[command(name = "controlroom-accounts", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the accounts service.
    Serve(serve::Args),
    /// Sign in to a subscription from a terminal (as the service's user).
    Login(login::Args),
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Serve(args) => serve::run(args),
        Command::Login(args) => login::run(args),
    }
}

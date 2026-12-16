//! controlroom-agentd: serve, ctl, doctor, supervise, pi-config.

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use controlroom_agentd::{ctl, doctor, pi_dir, serve, supervise};

/// The controlroom agent daemon: runs the pi sessions of one agent.
#[derive(Parser)]
#[command(name = "controlroom-agentd", version = controlroom_agentd::version::VERSION)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the agent daemon.
    Serve(serve::Args),
    /// Debug client: talk to the agent daemon, render a session's timeline.
    Ctl(ctl::Args),
    /// Check the agent: its pi command, its configuration.
    Doctor(doctor::Args),
    /// Run one detached supervisor (an agent and its transcript).
    Supervise(supervise::Args),
    /// Write pi's agent dir from the JSON on stdin (the daemon runs it as the agent's user).
    #[command(hide = true)]
    PiConfig(pi_dir::Args),
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Serve(args) => serve::run(args),
        Command::Ctl(args) => ctl::run(args),
        Command::Doctor(args) => doctor::run(args),
        Command::Supervise(args) => supervise::run(args),
        Command::PiConfig(args) => pi_dir::run(args),
    }
}

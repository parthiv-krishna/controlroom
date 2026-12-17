//! `controlroom-vmnotify --listen <socket> --forward "$NOTIFY_SOCKET"`: passes the guest's
//! `READY=1` on to the VM unit's service manager and drops every other notification (see
//! `controlroom_vsock::notify`).

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;
use controlroom_vsock::notify;

/// Filters an agent VM's service notifications.
#[derive(Debug, Parser)]
#[command(name = "controlroom-vmnotify", version)]
struct Args {
    /// The socket to receive the forwarded notifications on.
    #[arg(long)]
    listen: PathBuf,
    /// The unit's `NOTIFY_SOCKET`.
    #[arg(long)]
    forward: String,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let manager = notify::notify_socket(&args.forward)
        .with_context(|| format!("the notify socket {:?}", args.forward))?;
    let socket =
        notify::bind(&args.listen).with_context(|| format!("binding {}", args.listen.display()))?;
    notify::filter(&socket, &manager).context("receiving notifications")
}

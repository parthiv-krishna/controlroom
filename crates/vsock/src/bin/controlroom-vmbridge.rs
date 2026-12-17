//! `controlroom-vmbridge --listen 127.0.0.1:80 --listen 127.0.0.1:3128`: the guest's bridge to
//! its agent's egress proxy (see `controlroom_vsock::bridge`).

use std::net::SocketAddr;

use anyhow::{Context, Result};
use clap::Parser;
use controlroom_vsock::{EGRESS_PORT, HOST_CID, bridge};
use tokio::net::TcpListener;
use tokio_vsock::{VsockAddr, VsockStream};

/// Bridges local TCP listeners to the host's egress proxy over vsock.
#[derive(Debug, Parser)]
#[command(name = "controlroom-vmbridge", version)]
struct Args {
    /// An address to listen on (repeatable).
    #[arg(long, required = true)]
    listen: Vec<SocketAddr>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let mut listeners = Vec::new();
    for addr in &args.listen {
        listeners.push(
            TcpListener::bind(addr)
                .await
                .with_context(|| format!("binding {addr}"))?,
        );
    }
    bridge::bridge(listeners, || {
        VsockStream::connect(VsockAddr::new(HOST_CID, EGRESS_PORT))
    })
    .await
    .context("bridging to the egress proxy")
}

//! `controlroom-egress --config <agent>.json`: one agent's egress proxy (see
//! `controlroom_egress`). SIGHUP reads the file routes' secrets again.

use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use controlroom_egress::Egress;
use controlroom_egress::config::Config;
use tokio::signal::unix::{SignalKind, signal};

/// One agent VM's egress proxy.
#[derive(Debug, Parser)]
#[command(name = "controlroom-egress", version)]
struct Args {
    /// The agent's proxy config (JSON).
    #[arg(long)]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let config = Config::load(&args.config)?;
    let egress = Egress::new(&config)?;
    let mut hangups = signal(SignalKind::hangup())?;
    tokio::spawn({
        let egress = egress.clone();
        async move {
            while hangups.recv().await.is_some() {
                egress.reload_secrets();
            }
        }
    });
    let listener = Egress::bind(&config.listen)?;
    eprintln!(
        "controlroom-egress {} for {} listening on {}",
        env!("CARGO_PKG_VERSION"),
        config.agent,
        config.listen.display()
    );
    egress.serve(listener).await
}

//! `controlroom-agentd serve`: the agent daemon (spec §3, §6).
//!
//! Startup order: claim the instance (lock, bind the local socket; [`crate::instance`]), open
//! the runtime (`agent.sqlite`), bind the agent sockets of open sessions, then accept
//! connections (the local socket, and vsock when `--vsock-port` is given: the controller's way
//! in) while [`Runtime::recover`] re-folds transcripts and reattaches supervisors concurrently;
//! commands wait for it.
//!
//! Running: one task per connection ([`conn`]), `tick()` once a second. SIGTERM or SIGINT stop
//! accepting, drop every supervisor connection and exit 0; agents keep running under their
//! supervisors (systemd's `KillMode=process`). SIGHUP is ignored. Disconnecting the controller
//! does nothing.
//!
//! - [`host`], [`agents`]: the runtime's ports;
//! - [`agent`]: the per-session agent sockets @controlroom/pi talks to;
//! - [`conn`], [`controller`], [`dispatch`], [`feeds`]: the agent daemon API;
//! - [`terminals`]: the agent's terminals and their streams.

mod agent;
mod agents;
mod conn;
mod controller;
mod dispatch;
mod feeds;
mod host;
mod terminals;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use controlroom_credentials::AbsPath;
use controlroom_protocol::Capability;
use controlroom_runtime::ports::SystemClock;
use controlroom_runtime::{Runtime, RuntimeConfig};
use tokio::signal::unix::{SignalKind, signal};
use tokio_vsock::{VMADDR_CID_ANY, VsockAddr, VsockListener};

use crate::agent_user::AgentUser;
use crate::dirs::{Dirs, Overrides};
use crate::instance;
use crate::launch::Launcher;
use crate::models::{Accounts, Models, ModelsConfig};

/// The host's passwd file (the agent's user).
const PASSWD: &str = "/etc/passwd";

/// Where the agent daemon keeps its files: the options of `serve` and of every subcommand
/// that finds a running daemon's files.
#[derive(Debug, clap::Args)]
pub struct Location {
    /// State directory [default: $STATE_DIRECTORY, else ~/.local/state/controlroom-agent].
    #[arg(long)]
    state_dir: Option<PathBuf>,
    /// Configuration directory [default: $CONFIGURATION_DIRECTORY, else <state>/config with
    /// --state-dir, else ~/.config/controlroom-agent].
    #[arg(long)]
    config_dir: Option<PathBuf>,
    /// The local agent daemon API socket [default: $RUNTIME_DIRECTORY/agentd.sock, else
    /// <state>/run/agentd.sock].
    #[arg(long)]
    socket: Option<PathBuf>,
}

/// Arguments of `controlroom-agentd serve`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(flatten)]
    location: Location,
    /// Also serve the agent daemon API on this vsock port (the controller's, in an agent's VM).
    #[arg(long)]
    vsock_port: Option<u32>,
    /// Run pi as this user, through setpriv [default: the daemon's own user].
    #[arg(long)]
    agent_user: Option<String>,
    /// setpriv: a path, or a program on PATH.
    #[arg(long, default_value = "setpriv")]
    setpriv: String,
    /// The agent's own pi configuration: settings.json, AGENTS.md, skills/.
    #[arg(long, default_value = "/etc/controlroom/pi")]
    pi_config: PathBuf,
    /// The controlroom-pi bundle's models helper: a path, or a program on PATH.
    #[arg(long, default_value = "controlroom-pi-models")]
    models_helper: String,
}

impl Location {
    /// The directories these arguments name.
    pub fn dirs(&self) -> Result<Dirs, crate::dirs::DirsError> {
        Dirs::from_env(Overrides {
            state: self.state_dir.as_deref(),
            config: self.config_dir.as_deref(),
            socket: self.socket.as_deref(),
        })
    }
}

/// Daemon-wide state shared by connections.
pub struct Shared {
    /// The session runtime.
    pub runtime: Runtime,
    /// The daemon's directories.
    pub dirs: Dirs,
    /// The connected controller.
    pub controllers: controller::Controllers,
    /// pi's agent dir and the models it offers.
    pub models: Models,
    /// Optional features this daemon serves (`hello.capabilities`).
    pub capabilities: Vec<Capability>,
    /// The agent's terminals.
    pub terminals: terminals::Terminals,
}

/// Runs the subcommand.
pub fn run(args: Args) -> ExitCode {
    let result = args
        .location
        .dirs()
        .map_err(anyhow::Error::from)
        .and_then(|dirs| serve(dirs, &args));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("controlroom-agentd serve: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn serve(dirs: Dirs, args: &Args) -> anyhow::Result<()> {
    init_logging();
    let agent = match &args.agent_user {
        Some(name) => AgentUser::named(std::path::Path::new(PASSWD), name)?,
        None => AgentUser::own()?,
    };
    let instance = instance::claim(&dirs)?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")?
        .block_on(serve_async(dirs, args, agent, instance))
}

async fn serve_async(
    dirs: Dirs,
    args: &Args,
    agent: AgentUser,
    instance: instance::Instance,
) -> anyhow::Result<()> {
    let exe = std::env::current_exe().context("resolving the controlroom-agentd path")?;
    let sockets = agent::AgentSockets::new(dirs.clone(), tokio::runtime::Handle::current());
    let accounts = Accounts::default();
    let launcher = Launcher {
        dirs: dirs.clone(),
        agent: agent.clone(),
        setpriv: args.setpriv.clone(),
    };
    let terminals = terminals::Terminals::recover(terminals::TerminalLauncher {
        dirs: dirs.clone(),
        agent: agent.clone(),
        setpriv: args.setpriv.clone(),
        exe: exe.clone(),
    })
    .await;
    let runtime = Runtime::open(RuntimeConfig {
        db_path: dirs.database().as_path().to_owned(),
        host: Arc::new(host::ServerHost::new(
            dirs.clone(),
            exe.clone(),
            sockets.clone(),
        )),
        agents: Arc::new(agents::ServerAgents::new(
            launcher,
            sockets.clone(),
            accounts.clone(),
        )),
        clock: Arc::new(SystemClock),
    })?;
    // Agents that outlived the previous daemon reconnect to their sockets.
    let open = runtime
        .subscribe_sessions(None)
        .map_err(|e| anyhow::anyhow!("listing sessions: {e}"))?
        .snapshot
        .map(|s| s.sessions)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.closed_at.is_none())
        .map(|s| s.id);
    sockets.serve(runtime.clone(), open);
    instance.listener.set_nonblocking(true)?;
    let local = tokio::net::UnixListener::from_std(instance.listener)?;
    let vsock = args
        .vsock_port
        .map(|port| VsockListener::bind(VsockAddr::new(VMADDR_CID_ANY, port)))
        .transpose()
        .context("binding the vsock port")?;
    tracing::info!(
        "controlroom-agentd {} serving on {}{}",
        crate::version::VERSION,
        dirs.socket(),
        args.vsock_port
            .map(|port| format!(" and vsock port {port}"))
            .unwrap_or_default()
    );

    tokio::spawn({
        let runtime = runtime.clone();
        async move {
            runtime.recover().await;
            tracing::info!("recovery finished");
        }
    });
    let ticker = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            let mut every = tokio::time::interval(Duration::from_secs(1));
            loop {
                every.tick().await;
                runtime.tick();
            }
        }
    });

    let models = Models::new(
        ModelsConfig {
            dirs: dirs.clone(),
            agent,
            setpriv: args.setpriv.clone(),
            exe,
            pi_base: AbsPath::from_path(&std::path::absolute(&args.pi_config)?)?,
            models_helper: args.models_helper.clone(),
        },
        runtime.clone(),
        accounts,
    );
    let shared = Arc::new(Shared {
        runtime: runtime.clone(),
        dirs: dirs.clone(),
        controllers: controller::Controllers::default(),
        models,
        capabilities: vec![Capability::TODOS],
        terminals,
    });
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let mut next_connection = 0u64;
    loop {
        tokio::select! {
            accepted = local.accept() => match accepted {
                Ok((stream, _)) => {
                    next_connection += 1;
                    tokio::spawn(conn::serve(shared.clone(), next_connection, stream));
                }
                Err(e) => tracing::warn!("accept: {e}"),
            },
            accepted = accept_vsock(vsock.as_ref()) => match accepted {
                Ok(stream) => {
                    next_connection += 1;
                    tokio::spawn(conn::serve(shared.clone(), next_connection, stream));
                }
                Err(e) => tracing::warn!("vsock accept: {e}"),
            },
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
            _ = hangup.recv() => tracing::info!("ignoring SIGHUP"),
        }
    }
    tracing::info!("shutting down; agents keep running");
    ticker.abort();
    runtime.shutdown().await;
    Ok(())
}

/// The next vsock connection; never, without a vsock listener.
async fn accept_vsock(
    listener: Option<&VsockListener>,
) -> std::io::Result<tokio_vsock::VsockStream> {
    match listener {
        Some(listener) => listener.accept().await.map(|(stream, _)| stream),
        None => std::future::pending().await,
    }
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_env("CONTROLROOM_AGENTD_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .try_init();
}

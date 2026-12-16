//! `controlroom-accounts serve`: the accounts service (spec §3, §11.3). It binds its two
//! sockets, the models API ([`crate::api`]) for the controller and the credentials socket
//! ([`crate::credentials_socket`]) for the egress processes, 0660 in the service's group and in
//! the egress users' group, starts
//! the token broker on every sign-in it has, and serves until SIGTERM or SIGINT.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, bail};
use controlroom_credentials::AbsPath;
use controlroom_credentials::fsutil::create_private_dir;
use tokio::net::UnixListener;
use tokio::signal::unix::{SignalKind, signal};

use crate::broker::{self, Broker, BrokerConfig, Timing};
use crate::credentials_socket::CredentialsSocket;
use crate::dirs::Dirs;
use crate::models::Models;
use crate::users::group_id;

/// The host's group file.
const GROUP_FILE: &str = "/etc/group";

/// The host's passwd file.
const PASSWD_FILE: &str = "/etc/passwd";

/// Arguments of `controlroom-accounts serve`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// State directory [default: $STATE_DIRECTORY, else /var/lib/controlroom-accounts].
    #[arg(long)]
    state_dir: Option<PathBuf>,
    /// The models API socket (for the controller; in the service's own group, which the
    /// controller's user joins).
    #[arg(long)]
    models_socket: PathBuf,
    /// The credentials socket (for the egress processes).
    #[arg(long)]
    credentials_socket: PathBuf,
    /// The credentials socket's group (the egress users').
    #[arg(long)]
    credentials_socket_group: Option<String>,
    /// The agent manifest.
    #[arg(long, default_value = "/etc/controlroom/agents.json")]
    manifest: PathBuf,
    /// The bundle's models helper: a path, or a program on PATH.
    #[arg(long, default_value = "controlroom-pi-models")]
    models_helper: String,
    /// The bundle's OAuth helper: a path, or a program on PATH.
    #[arg(long, default_value = "controlroom-pi-oauth")]
    oauth_helper: String,
}

/// Runs the subcommand.
pub fn run(args: Args) -> ExitCode {
    crate::init_logging();
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")
        .and_then(|runtime| runtime.block_on(serve(args)));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("controlroom-accounts serve: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(args: Args) -> anyhow::Result<()> {
    let dirs = Dirs::resolve(args.state_dir.as_ref())?;
    for dir in [dirs.state().clone(), dirs.pi_agent_dir(), dirs.models()] {
        create_private_dir(&dir)?;
    }
    let broker = Broker::new(BrokerConfig {
        helper: find_program(&args.oauth_helper),
        timing: Timing::default(),
    });
    let models = Arc::new(Models::new(
        dirs.clone(),
        broker.clone(),
        find_program(&args.models_helper),
    ));
    for source in broker::sign_ins(models.sign_in_dirs()) {
        broker.watch(&source);
    }
    let models_listener = bind(&args.models_socket, None)?;
    let credentials_listener = bind(
        &args.credentials_socket,
        args.credentials_socket_group.as_deref(),
    )?;
    tokio::spawn(crate::api::serve(models.clone(), models_listener));
    let credentials = CredentialsSocket::new(models, args.manifest, PathBuf::from(PASSWD_FILE));
    tokio::spawn(credentials.serve(credentials_listener));
    tracing::info!(
        "controlroom-accounts {} serving on {} and {}",
        env!("CARGO_PKG_VERSION"),
        args.models_socket.display(),
        args.credentials_socket.display()
    );
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
    tracing::info!("shutting down");
    Ok(())
}

/// Binds a socket at `path` (replacing a stale one), 0660, in `group` when given.
fn bind(path: &Path, group: Option<&str>) -> anyhow::Result<UnixListener> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(e).with_context(|| format!("removing the stale socket {}", path.display()));
        }
        _ => {}
    }
    let listener =
        UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
    if let Some(group) = group {
        let Some(gid) = group_id(Path::new(GROUP_FILE), group) else {
            bail!("no group {group}");
        };
        rustix::fs::chown(path, None, Some(rustix::fs::Gid::from_raw(gid)))
            .with_context(|| format!("giving {} to the group {group}", path.display()))?;
    }
    Ok(listener)
}

/// A helper program: an absolute path as is, else the first match on `PATH`.
fn find_program(setting: &str) -> Option<AbsPath> {
    let found = if setting.starts_with('/') {
        Some(PathBuf::from(setting))
    } else {
        std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join(setting))
                .find(|candidate| candidate.is_file())
        })
    };
    let found = found.and_then(|path| AbsPath::from_path(&path).ok());
    if found.is_none() {
        tracing::warn!("{setting} not found: sign-ins and pi's provider list are unavailable");
    }
    found
}

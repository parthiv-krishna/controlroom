//! The real `controlroom-accounts serve` in a scratch directory, without the pi bundle (no
//! sign-ins, no pi model definitions): keys and gateways, and the configuration of the agent's
//! accounts the controller pushes to it.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

use controlroom_controller::test_support::{built_binary, wait_until};

use crate::procs;

/// The built `controlroom-accounts` (`$CONTROLROOM_ACCOUNTS_BIN` overrides it).
pub fn binary() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        built_binary(
            "controlroom-accounts",
            "controlroom-accounts",
            "CONTROLROOM_ACCOUNTS_BIN",
        )
    })
}

/// The accounts service and its scratch directory.
pub struct Accounts {
    dir: tempfile::TempDir,
    child: Option<Child>,
}

impl Accounts {
    /// Starts the service, reading agents from `manifest`, and waits for its models socket.
    pub async fn start(manifest: &Path) -> Self {
        let dir = tempfile::Builder::new().prefix("cra").tempdir().unwrap();
        let log = std::fs::File::create(dir.path().join("accounts.log")).unwrap();
        let child = Command::new(binary())
            .arg("serve")
            .arg("--state-dir")
            .arg(dir.path().join("state"))
            .arg("--models-socket")
            .arg(dir.path().join("models.sock"))
            .arg("--credentials-socket")
            .arg(dir.path().join("credentials.sock"))
            .arg("--manifest")
            .arg(manifest)
            .args([
                "--models-helper",
                "/nonexistent",
                "--oauth-helper",
                "/nonexistent",
            ])
            .env("CONTROLROOM_ACCOUNTS_LOG", "debug")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        let accounts = Self {
            dir,
            child: Some(child),
        };
        let socket = accounts.socket();
        wait_until("the accounts service's socket", || {
            std::os::unix::net::UnixStream::connect(&socket).is_ok()
        })
        .await;
        accounts
    }

    /// The models API socket.
    pub fn socket(&self) -> PathBuf {
        self.dir.path().join("models.sock")
    }
}

impl Drop for Accounts {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        procs::kill_all(&self.dir.path().to_string_lossy());
        if std::thread::panicking() {
            let log =
                std::fs::read_to_string(self.dir.path().join("accounts.log")).unwrap_or_default();
            eprintln!("--- accounts.log ---\n{log}");
        }
    }
}

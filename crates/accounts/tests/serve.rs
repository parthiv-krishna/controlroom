//! `controlroom-accounts serve` as a process: it binds its models socket and credentials socket
//! (0660 each: their groups decide who reaches them) and answers the models API, one JSON-RPC
//! request per line. The service is killed at the end, pass or fail.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long the service may take to bind its sockets.
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// Kills the child when dropped.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn connect(socket: &Path, service: &mut KillOnDrop) -> UnixStream {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Ok(stream) = UnixStream::connect(socket) {
            return stream;
        }
        if let Some(status) = service.0.try_wait().expect("the service's status") {
            panic!("the service exited with {status}");
        }
        assert!(
            Instant::now() < deadline,
            "the service didn't bind {}",
            socket.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn serve_binds_both_sockets_and_answers_the_models_api() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let manifest = root.join("agents.json");
    std::fs::write(&manifest, r#"{"version": 1, "agents": []}"#).expect("write the manifest");
    let (models, credentials) = (root.join("models.sock"), root.join("credentials.sock"));
    let mut service = KillOnDrop(
        Command::new(env!("CARGO_BIN_EXE_controlroom-accounts"))
            .arg("serve")
            .arg("--state-dir")
            .arg(root.join("state"))
            .arg("--models-socket")
            .arg(&models)
            .arg("--credentials-socket")
            .arg(&credentials)
            .arg("--manifest")
            .arg(&manifest)
            .args([
                "--models-helper",
                "/nonexistent",
                "--oauth-helper",
                "/nonexistent",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .expect("start controlroom-accounts"),
    );

    let mut stream = connect(&models, &mut service);
    for socket in [&models, &credentials] {
        let mode = std::fs::metadata(socket)
            .expect("socket")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o660, "{}", socket.display());
    }
    let state = std::fs::metadata(root.join("state")).expect("state dir");
    assert_eq!(state.permissions().mode() & 0o777, 0o700);

    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "models.list", "params": {}});
    writeln!(stream, "{request}").expect("send models.list");
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .expect("read the answer");
    let answer: Value = serde_json::from_str(&line).expect("a JSON answer");
    assert_eq!(answer["id"], 1, "{answer}");
    let providers = answer["result"]["providers"].as_array().expect("providers");
    assert!(providers.iter().any(|p| p["id"] == "anthropic"), "{answer}");
}

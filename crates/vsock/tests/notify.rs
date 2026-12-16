//! `controlroom-vmnotify` between a stand-in for microvm.nix's forwarder and a stand-in for the
//! service manager's notify socket.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixDatagram;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// Kills the filter even when the test fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn only_the_first_ready_reaches_the_service_manager() {
    let dir = tempfile::tempdir().unwrap();
    let manager_path = dir.path().join("notify");
    let manager = UnixDatagram::bind(&manager_path).unwrap();
    let listen = dir.path().join("notify-filter.sock");
    let _filter = Running(
        Command::new(env!("CARGO_BIN_EXE_controlroom-vmnotify"))
            .arg("--listen")
            .arg(&listen)
            .arg("--forward")
            .arg(&manager_path)
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !listen.exists() {
        assert!(Instant::now() < deadline, "the filter didn't bind");
        std::thread::sleep(Duration::from_millis(10));
    }
    let mode = std::fs::metadata(&listen).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let guest = UnixDatagram::unbound().unwrap();
    for message in [
        "STATUS=spoofed by the guest",
        "MAINPID=1",
        "STOPPING=1",
        "WATCHDOG=trigger",
        "EXTEND_TIMEOUT_USEC=999999999",
        "READY=10",
        "X_SYSTEMD_UNIT_ACTIVE=basic.target\nREADY=1\nSTATUS=Startup finished.",
        "READY=1",
        "STOPPING=1",
    ] {
        guest.send_to(message.as_bytes(), &listen).unwrap();
    }

    // Datagrams keep their order: had anything before the READY line passed, it would come
    // first.
    manager
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut buf = [0; 4096];
    let n = manager.recv(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"READY=1");
    // Nothing after it.
    manager
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    let after = manager.recv(&mut buf);
    assert!(
        after.is_err(),
        "{:?}",
        after.map(|n| String::from_utf8_lossy(&buf[..n]).into_owned())
    );
}

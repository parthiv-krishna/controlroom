//! The guest's service notifications, filtered.
//!
//! microvm.nix lets the guest's systemd report that it booted: a socat on the host listens on
//! `<vsock socket>_8888` ([`NOTIFY_PORT`]) and sends whatever the guest writes there, as
//! datagrams, to the VM unit's `NOTIFY_SOCKET`, which accepts messages from every process of
//! the unit. Unfiltered, a guest could set the unit's status, report it stopping, name another
//! of its processes as the main one, or keep the host's service manager busy with a stream of
//! messages. The filter takes the place of `NOTIFY_SOCKET` for that socat: it passes on
//! `READY=1` once and drops everything else.

use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::Path;

/// The guest's notification port (host CID 2), as microvm.nix sets it.
pub const NOTIFY_PORT: u32 = 8888;

/// The one message passed on.
const READY: &[u8] = b"READY=1";

/// Longer datagrams are cut here (a notification is a few short lines).
const MAX_DATAGRAM: usize = 4096;

/// Binds the filter's socket at `path` (replacing a stale one), owner-only.
pub fn bind(path: &Path) -> io::Result<UnixDatagram> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let socket = UnixDatagram::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(socket)
}

/// The service manager's socket, as `NOTIFY_SOCKET` names it (a path, or `@` and an abstract
/// name).
pub fn notify_socket(name: &str) -> io::Result<SocketAddr> {
    match name.strip_prefix('@') {
        Some(abstract_name) => SocketAddr::from_abstract_name(abstract_name.as_bytes()),
        None => SocketAddr::from_pathname(name),
    }
}

/// Receives the guest's notifications on `socket` and sends `READY=1` to `manager` the first
/// time one carries it. Runs until receiving fails; it keeps receiving after `READY=1`, so the
/// forwarder's sends keep succeeding and go nowhere.
pub fn filter(socket: &UnixDatagram, manager: &SocketAddr) -> io::Result<()> {
    let mut buf = [0; MAX_DATAGRAM];
    let mut ready = false;
    loop {
        let n = match socket.recv(&mut buf) {
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        if !ready && carries_ready(&buf[..n]) {
            UnixDatagram::unbound()?.send_to_addr(READY, manager)?;
            ready = true;
        }
    }
}

/// Whether a notification has the line `READY=1`.
fn carries_ready(message: &[u8]) -> bool {
    message.split(|&b| b == b'\n').any(|line| line == READY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_is_a_whole_line() {
        assert!(carries_ready(b"READY=1"));
        assert!(carries_ready(b"STATUS=up\nREADY=1\n"));
        assert!(!carries_ready(b"READY=10"));
        assert!(!carries_ready(b"X_READY=1"));
        assert!(!carries_ready(b"STOPPING=1"));
    }
}

//! The hybrid vsock handshake against a stand-in for cloud-hypervisor's socket, and the bridge
//! against a local upstream.

use std::path::{Path, PathBuf};

use controlroom_vsock::{AGENTD_PORT, bridge, hybrid};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};

/// A stand-in for cloud-hypervisor's hybrid vsock socket: answers `CONNECT <open>` with
/// `OK 1073741824` and echoes the stream; closes on any other port.
fn hypervisor(dir: &Path, open: u32) -> PathBuf {
    let path = dir.join("vsock.sock");
    let listener = UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                if line != format!("CONNECT {open}\n") {
                    return;
                }
                let mut stream = stream.into_inner();
                stream.write_all(b"OK 1073741824\nhello").await.unwrap();
                let (mut r, mut w) = stream.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    path
}

#[tokio::test]
async fn connect_does_the_handshake_and_keeps_the_guests_first_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let socket = hypervisor(dir.path(), AGENTD_PORT);
    let mut stream = hybrid::connect(&socket, AGENTD_PORT).await.unwrap();
    let mut hello = [0; 5];
    stream.read_exact(&mut hello).await.unwrap();
    assert_eq!(&hello, b"hello");
    stream.write_all(b"ping").await.unwrap();
    let mut pong = [0; 4];
    stream.read_exact(&mut pong).await.unwrap();
    assert_eq!(&pong, b"ping");
}

#[tokio::test]
async fn connect_reports_a_refused_port() {
    let dir = tempfile::tempdir().unwrap();
    let socket = hypervisor(dir.path(), AGENTD_PORT);
    let err = hybrid::connect(&socket, 22).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::ConnectionRefused);
    assert!(err.to_string().contains("port 22"), "{err}");
}

#[tokio::test]
async fn the_bridge_pipes_each_connection_to_the_host() {
    let dir = tempfile::tempdir().unwrap();
    // The host's egress, as the guest's vsock stream would reach it.
    let egress = dir.path().join("egress.sock");
    let host = UnixListener::bind(&egress).unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = host.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = stream.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = listener.local_addr().unwrap();
    tokio::spawn(bridge::bridge(vec![listener], move || {
        UnixStream::connect(egress.clone())
    }));
    for message in [&b"first"[..], b"second"] {
        let mut stream = TcpStream::connect(local).await.unwrap();
        stream.write_all(message).await.unwrap();
        let mut echoed = vec![0; message.len()];
        stream.read_exact(&mut echoed).await.unwrap();
        assert_eq!(echoed, message);
    }
}

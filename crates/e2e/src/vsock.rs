//! A stand-in for an agent VM's hybrid vsock socket: it answers cloud-hypervisor's
//! `CONNECT <port>` handshake for the agent daemon's port and pipes the connection to the agent
//! daemon's local socket, as the VM's vsock device would to its vsock listener.

use std::path::{Path, PathBuf};

use controlroom_vsock::AGENTD_PORT;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinHandle;

/// The stand-in socket; dropping it stops accepting.
pub struct HybridVsock {
    path: PathBuf,
    accept: JoinHandle<()>,
}

impl HybridVsock {
    /// Listens on `path`, piping to the agent daemon socket at `agentd`.
    pub fn start(path: &Path, agentd: PathBuf) -> Self {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path).unwrap();
        let accept = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let agentd = agentd.clone();
                tokio::spawn(async move {
                    if !handshake(&mut stream).await {
                        return;
                    }
                    // The agent daemon may be down (a restart): the connection just closes.
                    if let Ok(mut daemon) = UnixStream::connect(&agentd).await {
                        let _ = tokio::io::copy_bidirectional(&mut stream, &mut daemon).await;
                    }
                });
            }
        });
        Self {
            path: path.to_owned(),
            accept,
        }
    }

    /// The socket's path (the manifest's `vsock_socket`).
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for HybridVsock {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

/// `CONNECT 1024\n`, answered `OK <port>\n`; `false` for another port.
async fn handshake(stream: &mut UnixStream) -> bool {
    let mut line = Vec::new();
    while !line.ends_with(b"\n") {
        match stream.read_u8().await {
            Ok(byte) if line.len() < 64 => line.push(byte),
            _ => return false,
        }
    }
    line == format!("CONNECT {AGENTD_PORT}\n").as_bytes()
        && stream.write_all(b"OK 1073741824\n").await.is_ok()
}

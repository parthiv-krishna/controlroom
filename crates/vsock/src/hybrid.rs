//! cloud-hypervisor's hybrid vsock handshake, host → guest: connect to the VM's vsock Unix
//! socket, send `CONNECT <port>\n`, read `OK <host port>\n`; the stream then reaches the guest's
//! listener on `<port>`.

use std::io;
use std::path::Path;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

/// Longest handshake reply accepted (`OK <u32>` is far shorter).
const MAX_REPLY: usize = 64;

/// Connects to the guest's `port` through the VM's hybrid vsock socket.
pub async fn connect(socket: &Path, port: u32) -> io::Result<UnixStream> {
    let mut stream = UnixStream::connect(socket).await?;
    stream
        .write_all(format!("CONNECT {port}\n").as_bytes())
        .await?;
    // Byte by byte: anything after the newline belongs to the guest's stream.
    let mut reply = Vec::new();
    loop {
        let byte = match stream.read_u8().await {
            Ok(byte) => byte,
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionRefused,
                    format!("guest port {port} refused the connection"),
                ));
            }
            Err(err) => return Err(err),
        };
        if byte == b'\n' {
            break;
        }
        reply.push(byte);
        if reply.len() > MAX_REPLY {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "overlong vsock handshake reply",
            ));
        }
    }
    if !reply.starts_with(b"OK ") {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!(
                "vsock handshake to port {port} failed: {:?}",
                String::from_utf8_lossy(&reply)
            ),
        ));
    }
    Ok(stream)
}

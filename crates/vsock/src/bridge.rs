//! The guest end of the egress path: local TCP listeners (the route hosts' `127.0.0.1:80` and
//! the proxy variables' `127.0.0.1:3128`), each connection piped to the host's egress proxy.

use std::future::Future;
use std::io;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

/// Accepts on every listener until one fails, piping each connection to a stream from
/// `connect` (a vsock stream to the host in the guest).
pub async fn bridge<C, F, S>(listeners: Vec<TcpListener>, connect: C) -> io::Result<()>
where
    C: Fn() -> F + Clone + Send + 'static,
    F: Future<Output = io::Result<S>> + Send + 'static,
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut loops = JoinSet::new();
    for listener in listeners {
        loops.spawn(accept_loop(listener, connect.clone()));
    }
    match loops.join_next().await {
        Some(result) => result.map_err(io::Error::other)?,
        None => Ok(()),
    }
}

async fn accept_loop<C, F, S>(listener: TcpListener, connect: C) -> io::Result<()>
where
    C: Fn() -> F + Send + 'static,
    F: Future<Output = io::Result<S>> + Send + 'static,
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    loop {
        let (local, _) = listener.accept().await?;
        let upstream = connect();
        tokio::spawn(async move {
            if let Err(err) = pipe(local, upstream).await {
                eprintln!("vmbridge: {err}");
            }
        });
    }
}

async fn pipe<F, S>(mut local: TcpStream, upstream: F) -> io::Result<()>
where
    F: Future<Output = io::Result<S>>,
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut upstream = upstream.await?;
    tokio::io::copy_bidirectional(&mut local, &mut upstream).await?;
    Ok(())
}

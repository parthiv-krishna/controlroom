//! The runtime's [`Host`] port: detached supervisors over their sockets, transcripts and
//! session files under the state dir.
//!
//! Each [`SupervisorConn`] holds one writer connection (`write`, `barrier`, `terminate`) and
//! opens a separate reader connection per `read`, so a record stream that isn't drained never
//! stalls a barrier on the writer connection.

use std::fs::Permissions;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use controlroom_protocol::ids::{RemotePath, Seq, SessionId};
use controlroom_runtime::ports::{Host, HostError, RecordStream, SupervisorConn};
use controlroom_supervisor::{Client, ClientError, ErrorCode, LaunchRequest, SpawnSpec};
use controlroom_transcript::{Reader, Record};
use futures::future::BoxFuture;
use tokio::sync::mpsc;

use super::agent::AgentSockets;
use crate::dirs::Dirs;
use crate::launch::supervisor_paths;

/// How long `connect` keeps retrying while a previous writer connection is released.
const WRITER_RETRY: Duration = Duration::from_secs(10);

/// Records read ahead from a transcript file.
const FILE_READ_AHEAD: usize = 256;

/// Supervisors and session files of the agent daemon.
pub struct ServerHost {
    dirs: Dirs,
    /// The `controlroom-agentd` that runs supervisors.
    agentd: PathBuf,
    /// The agent sockets (a deleted session's is stopped and removed).
    sockets: Arc<AgentSockets>,
}

impl ServerHost {
    /// A host for `dirs`, running supervisors from `agentd`.
    pub fn new(dirs: Dirs, agentd: PathBuf, sockets: Arc<AgentSockets>) -> Self {
        Self {
            dirs,
            agentd,
            sockets,
        }
    }

    fn session_id(id: SessionId) -> Result<controlroom_credentials::SessionId, HostError> {
        controlroom_credentials::SessionId::new(&id.to_string())
            .map_err(|e| HostError(e.to_string()))
    }
}

fn host_error(e: impl std::fmt::Display) -> HostError {
    HostError(e.to_string())
}

impl Host for ServerHost {
    fn launch(&self, session: SessionId, spec: SpawnSpec) -> BoxFuture<'_, Result<(), HostError>> {
        Box::pin(async move {
            let id = Self::session_id(session)?;
            let request = LaunchRequest {
                id: id.as_str().to_owned(),
                paths: supervisor_paths(&self.dirs, &id),
                spec,
            };
            controlroom_supervisor::launch(&self.agentd, &request)
                .await
                .map(|_| ())
                .map_err(host_error)
        })
    }

    fn connect(
        &self,
        session: SessionId,
    ) -> BoxFuture<'_, Result<Option<Arc<dyn SupervisorConn>>, HostError>> {
        Box::pin(async move {
            let id = Self::session_id(session)?;
            connect_writer(supervisor_paths(&self.dirs, &id).socket).await
        })
    }

    fn read_transcript(
        &self,
        session: SessionId,
        from: Seq,
    ) -> BoxFuture<'_, Result<Box<dyn RecordStream>, HostError>> {
        Box::pin(async move {
            let id = Self::session_id(session)?;
            let path = supervisor_paths(&self.dirs, &id)
                .dir
                .join("transcript.jsonl");
            Ok(Box::new(read_file(path, from.0)) as Box<dyn RecordStream>)
        })
    }

    fn write_file(
        &self,
        session: SessionId,
        name: String,
        contents: String,
    ) -> BoxFuture<'_, Result<RemotePath, HostError>> {
        Box::pin(async move {
            if name.is_empty() || name.contains('/') || name.starts_with('.') {
                return Err(HostError(format!("invalid file name {name:?}")));
            }
            let id = Self::session_id(session)?;
            // The agent reads these (history exports): traversable directories, a readable file.
            let root = self.dirs.exports();
            let dir = root.join(id.as_str());
            let path = dir.as_path().join(&name);
            let write = {
                let path = path.clone();
                move || -> std::io::Result<()> {
                    for dir in [&root, &dir] {
                        std::fs::create_dir_all(dir.as_path())?;
                        std::fs::set_permissions(dir.as_path(), Permissions::from_mode(0o711))?;
                    }
                    std::fs::write(&path, contents)?;
                    std::fs::set_permissions(&path, Permissions::from_mode(0o644))
                }
            };
            tokio::task::spawn_blocking(write)
                .await
                .map_err(host_error)?
                .map_err(host_error)?;
            Ok(RemotePath::from(path.to_string_lossy().as_ref()))
        })
    }

    fn remove(&self, session: SessionId) -> BoxFuture<'_, Result<(), HostError>> {
        Box::pin(async move {
            self.sockets.forget(session);
            let id = Self::session_id(session)?;
            let paths = supervisor_paths(&self.dirs, &id);
            let dir = paths.dir.clone();
            let exports = self.dirs.exports().join(id.as_str());
            let removed = tokio::task::spawn_blocking(move || {
                remove_tree(&dir).and(match remove_tree(exports.as_path()) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                    result => result,
                })
            })
            .await
            .map_err(|e| HostError(e.to_string()))?;
            for result in [removed, tokio::fs::remove_file(&paths.socket).await] {
                match result {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => {
                        return Err(host_error(e));
                    }
                    _ => {}
                }
            }
            Ok(())
        })
    }
}

/// Connects to the supervisor at `socket` in the writer role; `None` when none runs. Retries
/// while a previous writer connection is being released.
async fn connect_writer(socket: PathBuf) -> Result<Option<Arc<dyn SupervisorConn>>, HostError> {
    let deadline = Instant::now() + WRITER_RETRY;
    loop {
        match Client::connect(&socket, true).await {
            Ok(client) => {
                let conn: Arc<dyn SupervisorConn> = Arc::new(DaemonConn {
                    writer: client,
                    socket,
                });
                return Ok(Some(conn));
            }
            Err(ClientError::Remote(e))
                if e.code == ErrorCode::WriterBusy && Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(ClientError::Io(e)) if not_running(&e) => return Ok(None),
            // The supervisor exited between accepting and answering.
            Err(ClientError::Disconnected) => return Ok(None),
            Err(e) => return Err(host_error(e)),
        }
    }
}

/// No supervisor listens: the socket is gone or refuses connections.
fn not_running(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
    )
}

/// A writer connection to one supervisor.
struct DaemonConn {
    writer: Client,
    socket: PathBuf,
}

impl SupervisorConn for DaemonConn {
    fn write(&self, line: String) -> BoxFuture<'_, Result<Seq, HostError>> {
        Box::pin(async move { self.writer.write(&line).await.map(Seq).map_err(host_error) })
    }

    fn barrier(&self) -> BoxFuture<'_, Result<Seq, HostError>> {
        Box::pin(async move { self.writer.barrier().await.map(Seq).map_err(host_error) })
    }

    fn read(&self, from: Seq) -> BoxFuture<'_, Result<Box<dyn RecordStream>, HostError>> {
        Box::pin(async move {
            let reader = Client::connect(&self.socket, false)
                .await
                .map_err(host_error)?;
            let records = reader.read(from.0).await.map_err(host_error)?;
            Ok(Box::new(SupervisorRecords {
                _client: reader,
                records,
            }) as Box<dyn RecordStream>)
        })
    }

    fn terminate(&self, grace: Duration) -> BoxFuture<'_, Result<(), HostError>> {
        Box::pin(async move {
            self.writer
                .terminate(Some(grace))
                .await
                .map(|_| ())
                .map_err(host_error)
        })
    }
}

/// A live record stream on its own reader connection.
struct SupervisorRecords {
    _client: Client,
    records: controlroom_supervisor::RecordStream,
}

impl RecordStream for SupervisorRecords {
    fn next(&mut self) -> BoxFuture<'_, Option<Record>> {
        Box::pin(self.records.next())
    }
}

/// Records of a transcript file, read on a blocking thread.
struct FileRecords(mpsc::Receiver<Record>);

impl RecordStream for FileRecords {
    fn next(&mut self) -> BoxFuture<'_, Option<Record>> {
        Box::pin(self.0.recv())
    }
}

/// Streams the complete records of `path` from `from` to its current end. A missing file is
/// an empty transcript; a corrupt record ends the stream (logged).
fn read_file(path: PathBuf, from: u64) -> FileRecords {
    let (tx, rx) = mpsc::channel(FILE_READ_AHEAD);
    tokio::task::spawn_blocking(move || {
        let mut reader = match Reader::open(&path, from) {
            Ok(reader) => reader,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                tracing::warn!("reading {}: {e}", path.display());
                return;
            }
        };
        loop {
            match reader.next_record() {
                Ok(Some(record)) => {
                    if tx.blocking_send(record).is_err() {
                        return;
                    }
                }
                Ok(None) => return,
                Err(e) => {
                    tracing::warn!("reading {}: {e}", path.display());
                    return;
                }
            }
        }
    });
    FileRecords(rx)
}

/// Removes `dir` and everything in it. Tools the agent runs can leave read-only trees in the
/// session (e.g. a module cache under its `HOME`), so on a permission error every directory in
/// `dir` is made user-writable, without following symlinks, and the removal retried.
fn remove_tree(dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            make_dirs_writable(dir)?;
            std::fs::remove_dir_all(dir)
        }
        result => result,
    }
}

/// Adds `u+rwx` to `dir` and every directory below it; symlinks are left alone.
fn make_dirs_writable(dir: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Ok(());
    }
    let mut permissions = meta.permissions();
    permissions.set_mode(permissions.mode() | 0o700);
    std::fs::set_permissions(dir, permissions)?;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            make_dirs_writable(&entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};

    use super::*;

    #[test]
    fn remove_tree_removes_read_only_subtrees_without_following_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::set_permissions(&outside, Permissions::from_mode(0o500)).unwrap();

        let session = root.path().join("session");
        let cache = session.join("home/go/pkg/mod/example.com/m");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("go.mod"), "module example.com/m\n").unwrap();
        fs::set_permissions(cache.join("go.mod"), Permissions::from_mode(0o444)).unwrap();
        std::os::unix::fs::symlink(&outside, session.join("home/link")).unwrap();
        for dir in [cache.as_path(), cache.parent().unwrap()] {
            fs::set_permissions(dir, Permissions::from_mode(0o555)).unwrap();
        }

        remove_tree(&session).unwrap();
        assert!(!session.exists());
        let mode = fs::metadata(&outside).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o500, "the symlink's target is untouched");
        fs::set_permissions(&outside, Permissions::from_mode(0o700)).unwrap();
    }
}

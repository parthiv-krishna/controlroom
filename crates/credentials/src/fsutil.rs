//! Private files and directories, for everything that keeps state or credentials: the accounts
//! service's state, the agent daemon's, pi's agent dir.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// An I/O error with the path it concerns.
#[derive(Debug, thiserror::Error)]
#[error("{path}: {source}")]
pub struct PathIoError {
    /// The path.
    pub path: PathBuf,
    /// The underlying error.
    #[source]
    pub source: io::Error,
}

/// Attaches `path` to an I/O result.
pub(crate) fn at<T>(path: &Path, r: io::Result<T>) -> Result<T, PathIoError> {
    r.map_err(|source| PathIoError {
        path: path.to_owned(),
        source,
    })
}

/// Creates `dir` and its missing parents with mode 0700.
pub fn create_private_dir(dir: impl AsRef<Path>) -> Result<(), PathIoError> {
    let dir = dir.as_ref();
    at(
        dir,
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir),
    )
}

/// Writes `bytes` to `path` with mode 0600, replacing the file atomically (a temporary file
/// next to it, fsynced, then renamed).
pub fn write_private(path: impl AsRef<Path>, bytes: &[u8]) -> Result<(), PathIoError> {
    let path = path.as_ref();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let tmp = path.with_file_name(format!(".{}.tmp", name.unwrap_or_default()));
    let write = || -> io::Result<()> {
        let _ = fs::remove_file(&tmp);
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    };
    at(path, write())
}

//! Private files and directories: the accounts service's state is its user's alone.

use std::fs::{DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

use controlroom_credentials::{AbsPath, PathIoError};

/// Creates `dir` and its missing parents with mode 0700.
pub fn create_private_dir(dir: &AbsPath) -> Result<(), PathIoError> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir.as_path())
        .map_err(|source| PathIoError {
            path: dir.as_path().to_owned(),
            source,
        })
}

/// Writes `bytes` to `path` with mode 0600, replacing the file atomically (a temporary file
/// next to it, fsynced, then renamed).
pub fn write_private(path: &AbsPath, bytes: &[u8]) -> Result<(), PathIoError> {
    let name = path.file_name().unwrap_or_default();
    let tmp = path.as_path().with_file_name(format!(".{name}.tmp"));
    let write = || -> std::io::Result<()> {
        let _ = std::fs::remove_file(&tmp);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path.as_path())
    };
    write().map_err(|source| PathIoError {
        path: path.as_path().to_owned(),
        source,
    })
}

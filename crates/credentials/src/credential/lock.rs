//! pi's `auth.json` lock, and taking over a lock its holder left behind.
//!
//! pi locks `auth.json` with proper-lockfile: it creates the directory `auth.json.lock` and, while
//! it holds it, touches it every 15 s. A waiter takes a lock over once it is untouched for 30 s,
//! and gives up after waiting 30 s. A holder killed with SIGKILL (a capture timeout, the OOM
//! killer) leaves the directory behind, so every refresh after it waited for most of that.
//!
//! Before it runs pi's refresh, controlroom removes a stale lock ([`recover_stale_lock`]):
//!
//! - **by age:** untouched for [`STALE_AFTER`], longer than a live holder ever leaves it;
//! - **by owner:** controlroom records the refresh helper it runs next to `auth.json`
//!   (`auth.json.refresher`: its pid, its start time and when it was spawned, see
//!   [`Refresher`]). A lock created after that helper was spawned, once the helper is gone, is
//!   its leftover. (Another process could have taken the lock while the helper waited for it;
//!   if a live holder's lock is removed, proper-lockfile tells that holder its lock was
//!   compromised and pi doesn't write.)

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustix::fs::{AtFlags, CWD, StatxFlags, statx};

/// A lock untouched this long has no live holder: proper-lockfile touches it every 15 s.
pub const STALE_AFTER: Duration = Duration::from_secs(20);

/// What [`recover_stale_lock`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockState {
    /// Nobody holds the lock.
    Free,
    /// A live process may hold it.
    Held,
    /// It was stale and is removed.
    Recovered(Stale),
}

/// Why a lock was stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stale {
    /// Untouched for longer than [`STALE_AFTER`].
    Untouched,
    /// Created by a refresh helper that is gone.
    OwnerGone,
}

/// pi's lock of `auth`.
pub fn lock_dir(auth: &Path) -> PathBuf {
    with_suffix(auth, ".lock")
}

/// Removes `auth`'s lock if it is stale (see the module docs).
pub fn recover_stale_lock(auth: &Path) -> LockState {
    let lock = lock_dir(auth);
    let Ok(meta) = std::fs::metadata(&lock) else {
        return LockState::Free;
    };
    let untouched = meta
        .modified()
        .ok()
        .and_then(|at| SystemTime::now().duration_since(at).ok())
        .is_some_and(|age| age > STALE_AFTER);
    let why = if untouched {
        Stale::Untouched
    } else if owner_left_it(auth, &lock) {
        Stale::OwnerGone
    } else {
        return LockState::Held;
    };
    match std::fs::remove_dir(&lock) {
        Ok(()) => LockState::Recovered(why),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => LockState::Recovered(why),
        Err(_) => LockState::Held,
    }
}

/// The record of a running refresh helper; dropping it removes the record.
pub(super) struct Refresher {
    path: PathBuf,
}

impl Refresher {
    /// Records the helper `pid`, spawned at `spawned_at`, as `auth`'s refresher (best effort:
    /// without a record only the age rule applies).
    pub fn record(auth: &Path, pid: u32, spawned_at: SystemTime) -> Self {
        let path = with_suffix(auth, ".refresher");
        if let Some(start) = start_time(pid) {
            let _ = std::fs::write(&path, format!("{pid} {start} {}\n", unix_ms(spawned_at)));
        }
        Self { path }
    }
}

impl Drop for Refresher {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Whether the recorded helper is gone and `lock` was created after it was spawned.
fn owner_left_it(auth: &Path, lock: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(with_suffix(auth, ".refresher")) else {
        return false;
    };
    let fields: Vec<u64> = text
        .split_whitespace()
        .filter_map(|f| f.parse().ok())
        .collect();
    let [pid, start, spawned_ms] = fields[..] else {
        return false;
    };
    let alive = u32::try_from(pid)
        .ok()
        .and_then(start_time)
        .is_some_and(|now| now == start);
    !alive && birth_ms(lock).is_some_and(|born| born >= spawned_ms)
}

/// When `path` was created (unix ms), where the file system records it.
fn birth_ms(path: &Path) -> Option<u64> {
    let stat = statx(CWD, path, AtFlags::empty(), StatxFlags::BTIME).ok()?;
    if !StatxFlags::from_bits_retain(stat.stx_mask).contains(StatxFlags::BTIME) {
        return None;
    }
    let secs = u64::try_from(stat.stx_btime.tv_sec).ok()?;
    Some(secs * 1000 + u64::from(stat.stx_btime.tv_nsec) / 1_000_000)
}

/// A live process's start time (clock ticks since boot, `/proc/<pid>/stat` field 22), which
/// tells it apart from a later process with the same pid; `None` once it is gone or a zombie.
fn start_time(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Fields after the command name, which may contain spaces: state is field 3.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    if fields.first() == Some(&"Z") {
        return None;
    }
    fields.get(19)?.parse().ok()
}

fn unix_ms(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let auth = t.path().join("auth.json");
        std::fs::write(&auth, "{}").unwrap();
        (t, auth)
    }

    fn age(path: &Path, by: Duration) {
        let dir = std::fs::File::open(path).unwrap();
        dir.set_modified(SystemTime::now() - by).unwrap();
    }

    #[test]
    fn a_lock_untouched_for_long_is_removed() {
        let (_t, auth) = auth();
        assert_eq!(recover_stale_lock(&auth), LockState::Free);
        let lock = lock_dir(&auth);
        std::fs::create_dir(&lock).unwrap();
        assert_eq!(recover_stale_lock(&auth), LockState::Held, "fresh");
        age(&lock, STALE_AFTER + Duration::from_secs(5));
        assert_eq!(
            recover_stale_lock(&auth),
            LockState::Recovered(Stale::Untouched)
        );
        assert!(!lock.exists());
    }

    #[test]
    fn a_fresh_lock_of_a_gone_helper_is_removed() {
        let (_t, auth) = auth();
        let lock = lock_dir(&auth);
        let spawned_at = SystemTime::now() - Duration::from_secs(1);
        std::fs::create_dir(&lock).unwrap();
        if birth_ms(&lock).is_none() {
            // The file system records no birth times: only the age rule applies.
            let _record = Refresher::record(&auth, 1, spawned_at);
            assert_eq!(recover_stale_lock(&auth), LockState::Held);
            return;
        }
        // A helper that ran and is gone (killed while it held the lock).
        let mut gone = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("read x")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let record = Refresher::record(&auth, gone.id(), spawned_at);
        assert_eq!(recover_stale_lock(&auth), LockState::Held, "still running");
        gone.kill().unwrap();
        gone.wait().unwrap();
        assert_eq!(
            recover_stale_lock(&auth),
            LockState::Recovered(Stale::OwnerGone)
        );
        // A lock created before the helper was spawned is someone else's.
        drop(record);
        let _record = Refresher::record(
            &auth,
            gone.id(),
            SystemTime::now() + Duration::from_secs(60),
        );
        std::fs::create_dir(&lock).unwrap();
        assert_eq!(recover_stale_lock(&auth), LockState::Held);
    }

    #[test]
    fn the_record_goes_with_its_helper() {
        let (_t, auth) = auth();
        let record = Refresher::record(&auth, std::process::id(), SystemTime::now());
        let path = with_suffix(&auth, ".refresher");
        assert!(path.exists());
        std::fs::create_dir(lock_dir(&auth)).unwrap();
        assert_eq!(recover_stale_lock(&auth), LockState::Held, "a live owner");
        drop(record);
        assert!(!path.exists());
    }
}

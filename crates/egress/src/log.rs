//! The per-agent request log: one JSON line per request or tunnel, written when it ends, never
//! with a secret (no credential headers, no query strings).
//!
//! The file rotates by size (`<path>.1` is the newest old file). Denied requests are
//! rate-limited: past the window's quota they are only counted, and the count is written as
//! one `suppressed` line when the window ends. Allowed requests are always written.
//!
//! Every line also goes to stderr, the unit's journal: the guest decides how fast the file
//! rotates (cheap allowed requests push old lines out), but not how long the journal keeps
//! them.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::config::{Limits, LogConfig};

/// How a request left (or didn't).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A route (file or account).
    Route,
    /// A CONNECT tunnel (TLS passes through, uninspected).
    Connect,
    /// Plain HTTP to a host that isn't a route (always refused).
    Http,
}

/// The policy outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// The proxy let it through (its upstream may still have failed: see `status`).
    Allowed,
    /// The proxy refused it.
    Denied,
}

/// One request's line.
#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    /// When it ended (unix ms).
    pub ts: u64,
    /// The agent.
    pub agent: String,
    /// How it left.
    pub kind: Kind,
    /// The request method (`CONNECT` for tunnels).
    pub method: String,
    /// The destination host as the guest named it.
    pub host: String,
    /// The destination port.
    pub port: u16,
    /// The route's name (an account's is `account:<name>`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// The normalized path, without the query, on routes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The status returned to the guest (200 for an established tunnel).
    pub status: u16,
    /// The policy outcome.
    pub decision: Decision,
    /// Why it was denied or failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Body bytes from the guest.
    pub bytes_up: u64,
    /// Body bytes to the guest.
    pub bytes_down: u64,
    /// From the request to its end.
    pub duration_ms: u64,
}

/// The line that counts the denied requests a window dropped.
#[derive(Debug, Serialize)]
struct Suppressed<'a> {
    ts: u64,
    agent: &'a str,
    kind: &'static str,
    decision: Decision,
    suppressed: u64,
}

/// The log file.
pub struct RequestLog {
    agent: String,
    path: PathBuf,
    max_bytes: u64,
    keep: u32,
    denied_lines: u32,
    window: Duration,
    state: Mutex<State>,
}

struct State {
    file: File,
    size: u64,
    window_start: Instant,
    denied_written: u32,
    suppressed: u64,
}

impl RequestLog {
    /// Opens (appends to) the log.
    pub fn open(agent: &str, config: &LogConfig, limits: &Limits) -> Result<Self> {
        let (file, size) =
            open(&config.path).with_context(|| format!("opening {}", config.path.display()))?;
        Ok(Self {
            agent: agent.to_owned(),
            path: config.path.clone(),
            max_bytes: config.max_bytes,
            keep: config.keep,
            denied_lines: limits.denied_log_lines,
            window: Duration::from_secs(limits.denied_log_window_secs),
            state: Mutex::new(State {
                file,
                size,
                window_start: Instant::now(),
                denied_written: 0,
                suppressed: 0,
            }),
        })
    }

    /// Appends one entry (a denied one only within the window's quota).
    pub fn write(&self, entry: &Entry) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.roll_window(&mut state);
        if entry.decision == Decision::Denied {
            if state.denied_written >= self.denied_lines {
                state.suppressed += 1;
                return;
            }
            state.denied_written += 1;
        }
        self.append(&mut state, entry);
    }

    /// Ends the window if it is over, writing what it suppressed (called periodically, so a
    /// count isn't held back until the next denial).
    pub fn flush_window(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.roll_window(&mut state);
    }

    fn roll_window(&self, state: &mut State) {
        if state.window_start.elapsed() < self.window {
            return;
        }
        if state.suppressed > 0 {
            let line = Suppressed {
                ts: now_ms(),
                agent: &self.agent,
                kind: "suppressed",
                decision: Decision::Denied,
                suppressed: state.suppressed,
            };
            self.append(state, &line);
        }
        state.window_start = Instant::now();
        state.denied_written = 0;
        state.suppressed = 0;
    }

    fn append(&self, state: &mut State, line: &impl Serialize) {
        let mut line = match serde_json::to_string(line) {
            Ok(line) => line,
            Err(err) => {
                eprintln!("egress: encoding a log line: {err}");
                return;
            }
        };
        line.push('\n');
        eprint!("{line}");
        if state.size > 0 && state.size + line.len() as u64 > self.max_bytes {
            match self.rotate() {
                Ok((file, size)) => {
                    state.file = file;
                    state.size = size;
                }
                Err(err) => eprintln!("egress: rotating the request log: {err}"),
            }
        }
        match state
            .file
            .write_all(line.as_bytes())
            .and_then(|()| state.file.flush())
        {
            Ok(()) => state.size += line.len() as u64,
            Err(err) => eprintln!("egress: writing the request log: {err}"),
        }
    }

    /// Shifts `<path>.N` to `<path>.N+1` (dropping the oldest) and `<path>` to `<path>.1`,
    /// then opens a fresh `<path>`.
    fn rotate(&self) -> io::Result<(File, u64)> {
        let numbered = |n: u32| {
            let mut name = self.path.clone().into_os_string();
            name.push(format!(".{n}"));
            PathBuf::from(name)
        };
        if self.keep == 0 {
            std::fs::remove_file(&self.path)?;
        } else {
            for n in (1..self.keep).rev() {
                match std::fs::rename(numbered(n), numbered(n + 1)) {
                    Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
                    _ => {}
                }
            }
            std::fs::rename(&self.path, numbered(1))?;
        }
        open(&self.path)
    }
}

/// Opens `path` for appending (0640: the controller's group reads it), with its size.
fn open(path: &Path) -> io::Result<(File, u64)> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o640)
        .open(path)?;
    let size = file.metadata()?.len();
    Ok((file, size))
}

/// Now, in unix ms.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

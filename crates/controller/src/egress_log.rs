//! Reading an agent's egress log for the Agent page (`agent.egress_log`): the egress writes one
//! JSON line per request to `<path>` and rotates it by size to `<path>.1`, `<path>.2`, … (the
//! newest old file first). A page is read newest first across the files, by timestamp.
//!
//! The egress is trusted, but its log is read with bounds anyway: a page holds at most
//! [`MAX_LIMIT`] lines (and the lines of its last millisecond), a line longer than
//! [`MAX_LINE`] bytes is skipped, strings are cut to [`MAX_STRING`] characters, at most
//! [`MAX_FILES`] files and [`MAX_SCAN`] bytes are read per page, and a line that isn't one of
//! the egress's (not JSON, no timestamp, a field of another type) is skipped. The log's
//! directory belongs to the egress, so a file that isn't a regular one (a link, a FIFO) is
//! skipped without being followed or blocked on.
//!
//! Every page reads from the newest line, so lines further back than [`MAX_SCAN`] bytes can't be
//! reached: the page that reaches that far is the last one (the egress keeps less by default).
//!
//! **Paging.** `before` is a timestamp: a page holds the newest lines older than it, and its
//! `next_before` is the timestamp of its oldest line. So that the next page neither repeats
//! nor skips a line, a page never ends inside one millisecond: it takes every line of its last
//! millisecond, even past the limit. A file being rotated while it is read is read once (files
//! are told apart by inode), and lines that end up out of order by up to [`SLACK_MS`] (requests
//! ending at nearly the same time) still sort right.

use std::fs::File;
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};

use controlroom_protocol::UnixMillis;
use controlroom_protocol::ui::{
    EgressDecision, EgressKind, EgressLogEntry, EgressLogFilter, EgressLogPage,
};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use serde::Deserialize;

/// The most lines a page asks for.
pub(crate) const MAX_LIMIT: u32 = 200;
/// The longest line read (the egress's lines are a few hundred bytes).
const MAX_LINE: usize = 16 * 1024;
/// The longest string of a line kept, in characters.
const MAX_STRING: usize = 1000;
/// The most files read: the log and its rotated files.
const MAX_FILES: u32 = 10;
/// The most bytes read for one page, from the newest line (the egress keeps 4 files of 10 MiB by
/// default); lines further back are past the last page.
const MAX_SCAN: u64 = 64 * 1024 * 1024;
/// How far apart in time lines written out of order may be.
const SLACK_MS: i64 = 10_000;
/// How much of a file is read at once, from its end.
const CHUNK: u64 = 64 * 1024;

/// What a page asks for.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Query {
    /// Only lines older than this.
    pub before: Option<UnixMillis>,
    /// At most this many lines (cut to 1..=[`MAX_LIMIT`]).
    pub limit: u32,
    /// Which lines.
    pub filter: EgressLogFilter,
}

/// One egress log line as written (`crates/egress/src/log.rs`); unknown fields are ignored.
#[derive(Deserialize)]
struct Line {
    ts: i64,
    kind: EgressKind,
    decision: EgressDecision,
    method: Option<String>,
    host: Option<String>,
    port: Option<u16>,
    route: Option<String>,
    path: Option<String>,
    status: Option<u16>,
    reason: Option<String>,
    suppressed: Option<u64>,
}

impl Line {
    fn entry(self) -> EgressLogEntry {
        let cut = |s: Option<String>| {
            s.map(|s| match s.char_indices().nth(MAX_STRING) {
                Some((end, _)) => s[..end].to_owned(),
                None => s,
            })
        };
        EgressLogEntry {
            ts: UnixMillis(self.ts),
            kind: self.kind,
            method: cut(self.method),
            host: cut(self.host),
            port: self.port,
            route: cut(self.route),
            path: cut(self.path),
            status: self.status,
            decision: self.decision,
            reason: cut(self.reason),
            suppressed: self.suppressed,
        }
    }
}

/// Reads a page of the log at `path` (no log yet: an empty page).
pub(crate) fn read(path: &Path, query: Query) -> io::Result<EgressLogPage> {
    let limit = query.limit.clamp(1, MAX_LIMIT) as usize;
    let before = query.before.map_or(i64::MAX, |b| b.0);
    let mut found: Vec<EgressLogEntry> = Vec::new();
    // Once a page is full: lines older than this are the next page's.
    let mut floor: Option<i64> = None;
    let mut more = false;
    let mut budget = MAX_SCAN;
    let mut seen = Vec::new();
    'files: for n in 0..MAX_FILES {
        let name = numbered(path, n);
        // A rotation renames the files one by one: one of them may be missing for a moment.
        let Some(file) = open(&name)? else {
            continue;
        };
        let meta = file.metadata()?;
        if !meta.is_file() {
            tracing::warn!(file = %name.display(), "an egress log file isn't a regular file");
            continue;
        }
        // A file rotated while this page is read shows up again under the next name.
        if seen.contains(&(meta.dev(), meta.ino())) {
            continue;
        }
        seen.push((meta.dev(), meta.ino()));
        let mut lines = Backwards::new(file, meta.len());
        while let Some(line) = lines.next(&mut budget)? {
            let Ok(line) = serde_json::from_slice::<Line>(&line) else {
                continue;
            };
            let wanted =
                query.filter == EgressLogFilter::All || line.decision == EgressDecision::Denied;
            if line.ts >= before || !wanted {
                continue;
            }
            if floor.is_some_and(|floor| line.ts < floor) {
                more = true;
                break 'files;
            }
            found.push(line.entry());
            if floor.is_none() && found.len() >= limit {
                floor = found.iter().map(|e| e.ts.0).min().map(|t| t - SLACK_MS);
            }
        }
        if budget == 0 {
            tracing::warn!(log = %path.display(), "an egress log page read its byte budget");
            break;
        }
    }
    // Newest first; lines of one millisecond keep the order they were read in.
    found.sort_by_key(|e| std::cmp::Reverse(e.ts));
    if found.len() > limit {
        let last = found[limit - 1].ts;
        let end = found[limit..]
            .iter()
            .position(|e| e.ts != last)
            .map_or(found.len(), |p| limit + p);
        more |= end < found.len();
        found.truncate(end);
    }
    let next_before = more.then(|| found.last().map(|e| e.ts)).flatten();
    Ok(EgressLogPage {
        entries: found,
        next_before,
    })
}

/// Opens a log file to read, neither following a link (skipped, as is a missing file) nor
/// waiting for a FIFO's writer.
fn open(path: &Path) -> io::Result<Option<File>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => Ok(Some(File::from(fd))),
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::LOOP) => {
            tracing::warn!(file = %path.display(), "an egress log file is a link");
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

/// The log (`n` = 0) or its `n`th rotated file.
fn numbered(path: &Path, n: u32) -> PathBuf {
    if n == 0 {
        return path.to_owned();
    }
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{n}"));
    PathBuf::from(name)
}

/// A file's lines from its end, without the newlines; lines over [`MAX_LINE`] are skipped.
struct Backwards {
    file: File,
    /// Where the part not read yet ends.
    pos: u64,
    /// The start of the earliest line read, while its beginning isn't.
    carry: Vec<u8>,
    /// The line in `carry` is over [`MAX_LINE`]: skip it.
    overlong: bool,
    /// Complete lines read, oldest first (`pop` gives the newest).
    ready: Vec<Vec<u8>>,
}

impl Backwards {
    fn new(file: File, len: u64) -> Self {
        Self {
            file,
            pos: len,
            carry: Vec::new(),
            overlong: false,
            ready: Vec::new(),
        }
    }

    /// The next line, newest first; `None` at the file's start or when `budget` is used up.
    fn next(&mut self, budget: &mut u64) -> io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(line) = self.ready.pop() {
                if line.is_empty() || line.len() > MAX_LINE {
                    continue;
                }
                return Ok(Some(line));
            }
            if self.pos == 0 {
                if self.carry.is_empty() || self.overlong {
                    return Ok(None);
                }
                self.ready.push(std::mem::take(&mut self.carry));
                continue;
            }
            if *budget == 0 {
                return Ok(None);
            }
            let n = CHUNK.min(self.pos).min(*budget);
            *budget -= n;
            self.pos -= n;
            let mut chunk = vec![0; usize::try_from(n).expect("a chunk fits")];
            self.file.read_exact_at(&mut chunk, self.pos)?;
            self.take(chunk);
        }
    }

    /// Splits a chunk read before `carry` into complete lines and the new carry.
    fn take(&mut self, mut chunk: Vec<u8>) {
        let Some(last) = chunk.iter().rposition(|b| *b == b'\n') else {
            if !self.overlong {
                chunk.extend_from_slice(&self.carry);
                self.carry = chunk;
                self.cap_carry();
            }
            return;
        };
        let mut tail = chunk[last + 1..].to_vec();
        tail.extend_from_slice(&self.carry);
        let skip_tail = std::mem::take(&mut self.overlong);
        let mut parts = chunk[..last].split(|b| *b == b'\n');
        self.carry = parts.next().unwrap_or_default().to_vec();
        let mut complete: Vec<Vec<u8>> = parts.map(<[u8]>::to_vec).collect();
        if !skip_tail {
            complete.push(tail);
        }
        // `ready` holds lines oldest first; these are older than any still in it.
        complete.append(&mut self.ready);
        self.ready = complete;
        self.cap_carry();
    }

    fn cap_carry(&mut self) {
        if self.carry.len() > MAX_LINE {
            self.carry.clear();
            self.overlong = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use serde_json::json;

    use super::*;

    /// An egress line at `ts`, allowed or denied, its host naming it.
    fn line(ts: i64, denied: bool, host: &str) -> String {
        json!({
            "ts": ts, "agent": "agent-alpha", "kind": if denied { "connect" } else { "route" },
            "method": if denied { "CONNECT" } else { "POST" }, "host": host, "port": 443,
            "status": if denied { 403 } else { 200 },
            "decision": if denied { "denied" } else { "allowed" },
            "bytes_up": 0, "bytes_down": 0, "duration_ms": 1
        })
        .to_string()
    }

    fn write(path: &Path, lines: &[String]) {
        let mut file = File::create(path).unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
    }

    fn page(
        path: &Path,
        before: Option<i64>,
        limit: u32,
        filter: EgressLogFilter,
    ) -> EgressLogPage {
        read(
            path,
            Query {
                before: before.map(UnixMillis),
                limit,
                filter,
            },
        )
        .unwrap()
    }

    fn hosts(page: &EgressLogPage) -> Vec<String> {
        page.entries
            .iter()
            .map(|e| e.host.clone().unwrap())
            .collect()
    }

    /// Every page of the log, in order.
    fn pages(path: &Path, limit: u32, filter: EgressLogFilter) -> Vec<Vec<String>> {
        let mut out = Vec::new();
        let mut before = None;
        loop {
            let p = page(path, before, limit, filter);
            out.push(hosts(&p));
            match p.next_before {
                Some(next) => before = Some(next.0),
                None => return out,
            }
        }
    }

    #[test]
    fn pages_run_newest_first_across_the_rotated_files() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("egress.jsonl");
        let at = |n: i64| line(1000 + n, false, &format!("h{n}"));
        write(&numbered(&log, 2), &(0..3).map(at).collect::<Vec<_>>());
        write(&numbered(&log, 1), &(3..6).map(at).collect::<Vec<_>>());
        write(&log, &(6..8).map(at).collect::<Vec<_>>());
        let all = pages(&log, 3, EgressLogFilter::All);
        assert_eq!(
            all,
            [
                vec!["h7", "h6", "h5"],
                vec!["h4", "h3", "h2"],
                vec!["h1", "h0"],
            ]
        );
        // A page of everything has no next page.
        assert_eq!(
            page(&log, None, 200, EgressLogFilter::All).next_before,
            None
        );
    }

    #[test]
    fn a_page_never_splits_a_millisecond_across_a_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("egress.jsonl");
        // Three lines of one millisecond: one in the rotated file, two in the log.
        write(
            &numbered(&log, 1),
            &[line(1, false, "old"), line(5, false, "a")],
        );
        write(
            &log,
            &[
                line(5, false, "b"),
                line(5, true, "c"),
                line(9, false, "new"),
            ],
        );
        let first = page(&log, None, 2, EgressLogFilter::All);
        assert_eq!(
            hosts(&first),
            ["new", "c", "b", "a"],
            "past the limit, the whole millisecond"
        );
        assert_eq!(first.next_before, Some(UnixMillis(5)));
        let second = page(&log, Some(5), 2, EgressLogFilter::All);
        assert_eq!(hosts(&second), ["old"]);
        assert_eq!(second.next_before, None);
    }

    #[test]
    fn denied_only_skips_the_allowed_lines() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("egress.jsonl");
        let lines: Vec<String> = (0..10)
            .map(|n| line(n, n % 3 == 0, &format!("h{n}")))
            .collect();
        write(&log, &lines);
        assert_eq!(
            pages(&log, 2, EgressLogFilter::Denied),
            [vec!["h9", "h6"], vec!["h3", "h0"]]
        );
        let denied = page(&log, None, 200, EgressLogFilter::Denied);
        assert!(
            denied
                .entries
                .iter()
                .all(|e| e.decision == EgressDecision::Denied && e.kind == EgressKind::Connect)
        );
    }

    #[test]
    fn lines_that_arent_the_egresss_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("egress.jsonl");
        let suppressed = json!({"ts": 6, "agent": "agent-alpha", "kind": "suppressed",
            "decision": "denied", "suppressed": 12})
        .to_string();
        let future =
            json!({"ts": 7, "kind": "teleport", "decision": "maybe", "host": "h7"}).to_string();
        write(
            &log,
            &[
                line(1, false, "h1"),
                "not json".into(),
                r#"{"kind": "route", "decision": "allowed", "host": "no-ts"}"#.into(),
                r#"{"ts": "2", "kind": "route", "decision": "allowed"}"#.into(),
                r#"{"ts": 3, "kind": "route", "decision": "allowed", "port": "https"}"#.into(),
                String::new(),
                line(4, false, &"x".repeat(MAX_LINE)),
                line(5, true, &"y".repeat(MAX_STRING + 50)),
                suppressed,
                future,
            ],
        );
        let p = page(&log, None, 200, EgressLogFilter::All);
        let ts: Vec<i64> = p.entries.iter().map(|e| e.ts.0).collect();
        assert_eq!(ts, [7, 6, 5, 1]);
        assert_eq!(
            (p.entries[0].kind, p.entries[0].decision),
            (EgressKind::Unknown, EgressDecision::Unknown)
        );
        assert_eq!(
            (p.entries[1].kind, p.entries[1].suppressed),
            (EgressKind::Suppressed, Some(12))
        );
        assert_eq!(p.entries[2].host.as_ref().unwrap().len(), MAX_STRING);
    }

    #[test]
    fn a_line_longer_than_a_chunk_is_skipped_whole() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("egress.jsonl");
        let long = usize::try_from(CHUNK).unwrap() * 2;
        write(
            &log,
            &[
                line(1, false, "before"),
                line(2, false, &"z".repeat(long)),
                line(3, false, "after"),
            ],
        );
        assert_eq!(
            hosts(&page(&log, None, 200, EgressLogFilter::All)),
            ["after", "before"]
        );
    }

    #[test]
    fn bounds_and_a_missing_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("egress.jsonl");
        assert_eq!(
            page(&log, None, 50, EgressLogFilter::All),
            EgressLogPage {
                entries: vec![],
                next_before: None
            }
        );
        let lines: Vec<String> = (0..300).map(|n| line(n, false, "h")).collect();
        write(&log, &lines);
        assert_eq!(page(&log, None, 0, EgressLogFilter::All).entries.len(), 1);
        let most = page(&log, None, 10_000, EgressLogFilter::All);
        assert_eq!(most.entries.len(), MAX_LIMIT as usize);
        assert_eq!(most.next_before, Some(UnixMillis(100)));
    }

    #[test]
    fn a_file_rotated_during_the_read_is_read_once() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("egress.jsonl");
        write(&log, &[line(1, false, "h1"), line(2, false, "h2")]);
        // The log, just renamed to `.1`, is still open as the log: the same file twice.
        std::fs::hard_link(&log, numbered(&log, 1)).unwrap();
        assert_eq!(
            hosts(&page(&log, None, 200, EgressLogFilter::All)),
            ["h2", "h1"]
        );
    }

    #[test]
    fn a_file_missing_mid_rotation_doesnt_end_the_pages() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("egress.jsonl");
        // `.1` was renamed to `.2`, the log not yet to `.1`.
        write(
            &numbered(&log, 2),
            &[line(1, false, "h1"), line(2, false, "h2")],
        );
        write(&log, &[line(3, false, "h3")]);
        assert_eq!(
            pages(&log, 2, EgressLogFilter::All),
            [vec!["h3", "h2"], vec!["h1"]]
        );
        // The log was renamed to `.1`, the new log isn't created yet.
        std::fs::rename(&log, numbered(&log, 1)).unwrap();
        assert_eq!(
            hosts(&page(&log, None, 200, EgressLogFilter::All)),
            ["h3", "h2", "h1"]
        );
    }

    #[test]
    fn links_and_fifos_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("egress.jsonl");
        let elsewhere = dir.path().join("elsewhere");
        write(&elsewhere, &[line(3, false, "linked")]);
        std::os::unix::fs::symlink(&elsewhere, &log).unwrap();
        let fifo = numbered(&log, 1);
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        write(&numbered(&log, 2), &[line(1, false, "kept")]);
        // Nothing writes to the FIFO: a read that opened it blocking would never return.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(page(&log, None, 200, EgressLogFilter::All));
        });
        let read = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the read doesn't wait for the FIFO's writer");
        assert_eq!(hosts(&read), ["kept"]);
    }

    #[test]
    fn lines_written_slightly_out_of_order_sort_by_time() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("egress.jsonl");
        // A request that ended first was written last.
        write(
            &log,
            &[
                line(10, false, "h10"),
                line(30, false, "h30"),
                line(20, false, "h20"),
            ],
        );
        assert_eq!(
            pages(&log, 1, EgressLogFilter::All),
            [vec!["h30"], vec!["h20"], vec!["h10"]]
        );
    }
}

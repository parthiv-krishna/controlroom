//! An agent session's sandbox proxy (nono's, spec §11.2): the lifetime of its TLS-interception
//! CA, and its log.
//!
//! **The CA.** nono terminates the agent's TLS to its credential routes with an ephemeral CA it
//! creates at start (only in memory; the sandbox trusts it through a bundle nono writes). Its
//! certificates are valid for the profile's `network.tls_intercept.ca_validity` (nono's default
//! is 24 hours) and nono never renews them, so an agent running longer can't reach its model
//! (every request fails with "Connection error."). Generated profiles set
//! [`PROXY_CA_VALIDITY`], and the agent daemon replaces each agent before
//! [`max_agent_age`] (spec §6.6).
//!
//! **The log.** nono runs with `--log-file <session>/nono.log` at its default level, `warn`, so
//! the proxy's warnings (refused handshakes, failed credential captures, the connection cap)
//! are on disk. [`cap_log`] bounds it at each launch; [`last_warning`] finds the line shown when
//! the model is unreachable.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

const DAY: Duration = Duration::from_secs(24 * 3600);

/// The proxy CA's lifetime in generated profiles.
pub const PROXY_CA_VALIDITY: Duration = Duration::from_secs(30 * 24 * 3600);

/// nono 0.80's CA lifetime when a profile sets none (profiles from before
/// [`PROXY_CA_VALIDITY`]).
pub const NONO_DEFAULT_CA_VALIDITY: Duration = DAY;

/// The longest an agent whose proxy CA lives `validity` may run: a day less (a quarter less for
/// CAs shorter than four days, such as nono's default and test values), so it is replaced at a
/// safe point well before its requests would fail.
pub fn max_agent_age(validity: Duration) -> Duration {
    validity.saturating_sub(DAY.min(validity / 4))
}

/// A lifetime as nono's profile duration (`30d`, else seconds), at least one second.
pub fn validity_value(validity: Duration) -> String {
    let secs = validity.as_secs().max(1);
    if secs.is_multiple_of(DAY.as_secs()) {
        format!("{}d", secs / DAY.as_secs())
    } else {
        format!("{secs}s")
    }
}

/// Parses a profile duration (`30s`, `15m`, `24h`, `30d` or plain seconds), as nono does.
pub fn parse_validity(value: &str) -> Option<Duration> {
    let value = value.trim();
    let (number, unit) = match value.as_bytes().last()? {
        b's' => (&value[..value.len() - 1], 1),
        b'm' => (&value[..value.len() - 1], 60),
        b'h' => (&value[..value.len() - 1], 3600),
        b'd' => (&value[..value.len() - 1], DAY.as_secs()),
        b'0'..=b'9' => (value, 1),
        _ => return None,
    };
    let amount: u64 = number.parse().ok().filter(|n| *n > 0)?;
    amount.checked_mul(unit).map(Duration::from_secs)
}

/// The proxy log's size bound: a launch finding it larger keeps only its last
/// [`LOG_KEEP`] bytes.
pub const LOG_CAP: u64 = 1024 * 1024;
/// What a capped log keeps.
pub const LOG_KEEP: u64 = 256 * 1024;

/// Bounds the log at `path` before a launch appends to it (see [`LOG_CAP`]). A missing log is
/// fine.
pub fn cap_log(path: &Path) -> std::io::Result<()> {
    let Ok(meta) = fs::metadata(path) else {
        return Ok(());
    };
    if meta.len() <= LOG_CAP {
        return Ok(());
    }
    let tail = read_tail(path, LOG_KEEP)?;
    // Start at a line.
    let start = tail.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1);
    crate::fsutil::write_atomic(path, &tail[start..], 0o600).map_err(|e| e.source)
}

/// The last warning or error the proxy logged, without its timestamp and level, if any.
pub fn last_warning(path: &Path) -> Option<String> {
    let tail = read_tail(path, 64 * 1024).ok()?;
    let text = String::from_utf8_lossy(&tail);
    text.lines().rev().find_map(warning)
}

/// The message of a `WARN` or `ERROR` line of nono's log (`<timestamp>  WARN <message>`).
fn warning(line: &str) -> Option<String> {
    let mut words = line.split_whitespace();
    let _timestamp = words.next()?;
    let level = words.next()?;
    if !matches!(level, "WARN" | "ERROR") {
        return None;
    }
    let message = words.collect::<Vec<_>>().join(" ");
    (!message.is_empty()).then_some(message)
}

fn read_tail(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(max)))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    Ok(tail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_are_replaced_a_day_before_their_ca_expires() {
        assert_eq!(max_agent_age(PROXY_CA_VALIDITY), 29 * DAY);
        assert_eq!(
            max_agent_age(NONO_DEFAULT_CA_VALIDITY),
            Duration::from_secs(18 * 3600)
        );
        assert_eq!(
            max_agent_age(Duration::from_secs(40)),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn validities_round_trip_through_nono_durations() {
        assert_eq!(validity_value(PROXY_CA_VALIDITY), "30d");
        assert_eq!(validity_value(Duration::from_secs(40)), "40s");
        assert_eq!(validity_value(Duration::ZERO), "1s");
        assert_eq!(parse_validity("30d"), Some(PROXY_CA_VALIDITY));
        assert_eq!(parse_validity("24h"), Some(DAY));
        assert_eq!(parse_validity("15m"), Some(Duration::from_secs(900)));
        assert_eq!(parse_validity("40"), Some(Duration::from_secs(40)));
        assert_eq!(parse_validity("0s"), None);
        assert_eq!(parse_validity("forever"), None);
    }

    #[test]
    fn the_last_warning_is_found_without_its_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("nono.log");
        assert_eq!(last_warning(&log), None);
        fs::write(
            &log,
            "2026-01-02T03:04:05.000000Z  WARN tls_intercept: handshake failed for example.com:443 \
             - tls handshake eof\n2026-01-02T03:04:06.000000Z  INFO proxy: started\n",
        )
        .unwrap();
        assert_eq!(
            last_warning(&log).as_deref(),
            Some("tls_intercept: handshake failed for example.com:443 - tls handshake eof")
        );
    }

    #[test]
    fn a_long_log_keeps_its_last_lines() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("nono.log");
        cap_log(&log).unwrap();
        let line = "2026-01-02T03:04:05Z  WARN something happened\n";
        let lines = usize::try_from(LOG_CAP).unwrap() / line.len() + 2;
        fs::write(&log, line.repeat(lines)).unwrap();
        cap_log(&log).unwrap();
        let kept = fs::read_to_string(&log).unwrap();
        assert!(kept.len() as u64 <= LOG_KEEP);
        assert!(kept.starts_with("2026-"), "starts at a line");
        assert!(kept.ends_with(line));
        // Small logs are left alone.
        fs::write(&log, line).unwrap();
        cap_log(&log).unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), line);
    }
}

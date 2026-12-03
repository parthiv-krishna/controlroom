//! OAuth access tokens: read from pi's `auth.json`, refreshed by the controlroom-pi bundle's
//! helper (`controlroom-pi-oauth`).
//!
//! The sandbox's `auth.json` only holds a synthetic token with a far-future expiry, so the
//! sandboxed pi never refreshes (and a refresh attempted inside the sandbox fails closed: the
//! provider's token endpoint is not on any route). The agent daemon is the only refresher: its
//! token broker runs the helper ahead of expiry, and `controlroom-agentd credential` runs it only
//! when the agent daemon can't be reached. The helper runs pi's own locked refresh against the
//! real `auth.json`, so it coordinates with every pi process using it. An account added in
//! Settings › Models refreshes against its own `auth.json` ([`OAuthAccount`]), never the user's
//! or another account's.
//!
//! Before each run a stale `auth.json.lock` is removed ([`super::lock`]), and a run that
//! outlives its timeout is stopped with SIGTERM first, so pi releases the lock.

use std::process::Command;
use std::time::{Duration, SystemTime};

use serde_json::Value;

use super::lock::{LockState, Refresher, recover_stale_lock};
use super::process::{RunError, Running};
use super::{CredentialError, Secret};
use crate::paths::AbsPath;

/// How much longer than the helper's own deadline it may run before it is stopped.
const HELPER_GRACE: Duration = Duration::from_secs(5);

/// Longest helper error message passed on.
const MAX_ERROR_LEN: usize = 500;

/// Where an OAuth sign-in lives: pi's `auth.json` in `agent_dir`, under pi's `provider` id.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OAuthSource {
    /// The directory of the `auth.json`.
    pub agent_dir: AbsPath,
    /// The provider pi signed in to there (e.g. `openai-codex`).
    pub provider: String,
}

impl OAuthSource {
    /// The `auth.json` holding the sign-in.
    pub fn auth_json(&self) -> AbsPath {
        self.agent_dir.join("auth.json")
    }
}

/// An OAuth access token as `auth.json` stores it.
#[derive(Debug, Clone)]
pub struct StoredToken {
    /// The access token.
    pub access: Secret,
    /// When it expires (unix ms).
    pub expires_ms: i64,
}

/// Reads `source`'s access token without pi's lock (pi replaces the file's contents in one
/// write). `None` when there is no OAuth credential; a file caught mid-write is an error.
pub fn read_stored_token(source: &OAuthSource) -> Result<Option<StoredToken>, CredentialError> {
    let path = source.auth_json();
    let bytes = match std::fs::read(path.as_path()) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(CredentialError::Config {
                path: path.to_string(),
                problem: e.to_string(),
            });
        }
    };
    // Parse errors are not echoed: they can quote a token.
    let auth: Value = serde_json::from_slice(&bytes).map_err(|_| CredentialError::Config {
        path: path.to_string(),
        problem: "not valid JSON".to_owned(),
    })?;
    let Some(entry) = auth
        .get(&source.provider)
        .filter(|e| e.get("type").and_then(Value::as_str) == Some("oauth"))
    else {
        return Ok(None);
    };
    let access = entry.get("access").and_then(Value::as_str).unwrap_or("");
    let expires_ms = entry.get("expires").and_then(Value::as_i64).unwrap_or(0);
    Ok((!access.is_empty()).then(|| StoredToken {
        access: Secret(access.to_owned()),
        expires_ms,
    }))
}

/// Runs `helper` for `source`: pi refreshes the token if it would expire within
/// `valid_for_secs` and the helper prints it. The helper gives up after `timeout` (waiting for
/// pi's lock included) and is stopped shortly after that. `provider` is the session's provider
/// id, for messages.
pub fn refresh_oauth_token(
    helper: &AbsPath,
    source: &OAuthSource,
    provider: &str,
    valid_for_secs: u32,
    timeout: Duration,
) -> Result<Secret, CredentialError> {
    let failed = |problem: String| CredentialError::OAuth {
        provider: provider.to_owned(),
        problem,
    };
    let auth = source.auth_json();
    if let LockState::Recovered(why) = recover_stale_lock(auth.as_path()) {
        note_recovered(provider, why);
    }
    let mut command = Command::new(helper.as_path());
    command
        .arg("--agent-dir")
        .arg(source.agent_dir.as_str())
        .arg("--provider")
        .arg(&source.provider)
        .arg("--valid-for-secs")
        .arg(valid_for_secs.to_string())
        .arg("--timeout-secs")
        .arg(timeout.as_secs().max(1).to_string())
        .env("PI_CODING_AGENT_DIR", source.agent_dir.as_str());
    let spawned_at = SystemTime::now();
    let running = Running::spawn(command).map_err(|e| match e {
        RunError::Spawn(e) => failed(format!("{helper}: {e}")),
        RunError::TimedOut => failed(format!("{helper} timed out")),
    })?;
    let record = Refresher::record(auth.as_path(), running.pid(), spawned_at);
    let out = running.wait(timeout + HELPER_GRACE);
    if out.is_err() {
        // A helper killed while it held pi's lock left it behind: its record names it.
        recover_stale_lock(auth.as_path());
    }
    drop(record);
    let out = out.map_err(|e| match e {
        RunError::Spawn(e) => failed(format!("{helper}: {e}")),
        RunError::TimedOut => failed(format!("{helper} timed out")),
    })?;
    // The helper's messages never contain token material; stdout is the token.
    let token = out.stdout.trim();
    if !out.success || token.is_empty() {
        let message = out.stderr.trim();
        let message = message
            .strip_prefix("controlroom-pi-oauth: ")
            .unwrap_or(message);
        let message: String = message.chars().take(MAX_ERROR_LEN).collect();
        return Err(failed(if message.is_empty() {
            format!("{helper} printed no token")
        } else {
            message
        }));
    }
    Ok(Secret(token.to_owned()))
}

/// Says on stderr that a stale lock was removed (this crate doesn't log; the agent daemon's
/// stderr is its journal, and the credential command's goes to nono's capture log).
fn note_recovered(provider: &str, why: super::lock::Stale) {
    eprintln!("controlroom: removed a stale auth.json lock for {provider} ({why:?})");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A helper script that records its arguments and runs `body`.
    fn helper(body: &str) -> (tempfile::TempDir, AbsPath) {
        let t = tempfile::tempdir().unwrap();
        let helper = t.path().join("helper");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" \"$PI_CODING_AGENT_DIR\" > {}/args\n{body}\n",
            t.path().display()
        );
        write_executable(&helper, &script);
        let helper = AbsPath::from_path(&helper).unwrap();
        (t, helper)
    }

    /// Writes an executable script from a child shell. Writing it from this process would race
    /// with concurrent tests: a child forked while the write fd is open inherits it until it
    /// execs, and executing the script then fails with ETXTBSY.
    pub(crate) fn write_executable(path: &std::path::Path, content: &str) {
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(r#"printf '%s' "$1" > "$2" && chmod 755 "$2""#)
            .arg("sh")
            .arg(content)
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
    }

    fn source(dir: &str) -> OAuthSource {
        OAuthSource {
            agent_dir: AbsPath::new(dir).unwrap(),
            provider: "sub".into(),
        }
    }

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn runs_the_helper_for_a_source() {
        let (t, h) = helper("printf 'access-token\\n'");
        let token =
            refresh_oauth_token(&h, &source("/home/alice/.pi/agent"), "sub", 360, MINUTE).unwrap();
        assert_eq!(token.expose(), "access-token");
        let args = std::fs::read_to_string(t.path().join("args")).unwrap();
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            [
                "--agent-dir",
                "/home/alice/.pi/agent",
                "--provider",
                "sub",
                "--valid-for-secs",
                "360",
                "--timeout-secs",
                "60",
                "/home/alice/.pi/agent"
            ]
        );
    }

    #[test]
    fn helper_failures_carry_its_message() {
        let s = source("/home/alice/.pi/agent");
        let (_t, h) =
            helper("echo 'controlroom-pi-oauth: refreshing sub failed: invalid_grant' >&2; exit 1");
        let err = refresh_oauth_token(&h, &s, "sub", 360, MINUTE).unwrap_err();
        assert_eq!(
            err.to_string(),
            "the OAuth token of provider sub could not be refreshed: refreshing sub failed: \
             invalid_grant"
        );
        let (_t, h) = helper("exit 0");
        let err = refresh_oauth_token(&h, &s, "sub", 360, MINUTE).unwrap_err();
        assert!(err.to_string().contains("printed no token"), "{err}");
    }

    /// A helper that ignores its own timeout is stopped soon after it: the fallback's bound
    /// holds whatever pi does.
    #[test]
    fn a_hanging_helper_is_stopped_after_its_timeout() {
        let (_t, h) = helper("exec sleep 60");
        let started = std::time::Instant::now();
        let err = refresh_oauth_token(
            &h,
            &source("/home/alice/.pi/agent"),
            "sub",
            360,
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(1) + HELPER_GRACE + Duration::from_secs(3));
    }

    #[test]
    fn a_stale_lock_is_removed_before_the_helper_runs() {
        let t = tempfile::tempdir().unwrap();
        let s = source(t.path().to_str().unwrap());
        std::fs::write(s.auth_json().as_path(), "{}").unwrap();
        let lock = super::super::lock::lock_dir(s.auth_json().as_path());
        std::fs::create_dir(&lock).unwrap();
        std::fs::File::open(&lock)
            .unwrap()
            .set_modified(SystemTime::now() - 2 * MINUTE)
            .unwrap();
        // The helper sees no lock.
        let (_h, h) = helper(&format!("test -e {} && exit 9; printf ok", lock.display()));
        assert_eq!(
            refresh_oauth_token(&h, &s, "sub", 360, MINUTE)
                .unwrap()
                .expose(),
            "ok"
        );
    }

    #[test]
    fn stored_tokens_are_read_without_the_helper() {
        let t = tempfile::tempdir().unwrap();
        let s = source(t.path().to_str().unwrap());
        assert!(read_stored_token(&s).unwrap().is_none(), "no file");
        std::fs::write(
            s.auth_json().as_path(),
            r#"{"sub": {"type": "oauth", "access": "a-1", "refresh": "r", "expires": 1234},
                "key": {"type": "api_key", "key": "k"}}"#,
        )
        .unwrap();
        let token = read_stored_token(&s).unwrap().unwrap();
        assert_eq!((token.access.expose(), token.expires_ms), ("a-1", 1234));
        let other = OAuthSource {
            provider: "key".into(),
            ..s.clone()
        };
        assert!(read_stored_token(&other).unwrap().is_none(), "an API key");
        std::fs::write(s.auth_json().as_path(), r#"{"sub": {"type": "oau"#).unwrap();
        let err = read_stored_token(&s).unwrap_err().to_string();
        assert!(
            err.contains("not valid JSON") && !err.contains("oau"),
            "{err}"
        );
    }
}

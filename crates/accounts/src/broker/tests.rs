//! The token broker against a fake OAuth helper: a script that refreshes like pi's (it writes
//! the next token to `auth.json`), logs each run in its agent dir, and can be held at a gate,
//! made to fail, or refuse while `auth.json.lock` exists (as pi would wait on it).

use std::sync::Arc;
use std::time::{Duration, Instant};

use controlroom_credentials::AbsPath;
use controlroom_protocol::UnixMillis;
use serde_json::json;

use super::{Broker, BrokerConfig, Health, Timing};
use crate::credential::OAuthSource;
use crate::test_support::write_executable;

const MINUTE: i64 = 60_000;

const HELPER: &str = r#"#!/bin/sh
# --agent-dir DIR --provider P --valid-for-secs N --timeout-secs T
dir=$2
echo "$*" >> "$dir/refreshes"
if [ -p "$dir/gate" ]; then read _ < "$dir/gate"; fi
if [ -d "$dir/auth.json.lock" ]; then echo 'controlroom-pi-oauth: auth.json is locked' >&2; exit 1; fi
if [ -e "$dir/fail" ]; then echo "controlroom-pi-oauth: refreshing $4 failed: invalid_grant" >&2; exit 1; fi
cp "$dir/next-auth.json" "$dir/auth.json" && printf ok
"#;

struct World {
    _tmp: tempfile::TempDir,
    root: AbsPath,
    broker: Broker,
}

impl World {
    fn new(timing: Timing) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = AbsPath::from_path(tmp.path()).unwrap();
        let helper = root.join("controlroom-pi-oauth");
        write_executable(helper.as_path(), HELPER);
        let broker = Broker::new(BrokerConfig {
            helper: Some(helper),
            timing,
        });
        Self {
            _tmp: tmp,
            root,
            broker,
        }
    }

    /// An agent dir `name` holding `provider`'s sign-in, `access` expiring `expires_in_ms` from
    /// now, and the token its next refresh writes.
    fn sign_in(&self, name: &str, provider: &str, access: &str, expires_in_ms: i64) -> OAuthSource {
        let dir = self.root.join(name);
        std::fs::create_dir_all(dir.as_path()).unwrap();
        write_token(&dir, "auth.json", provider, access, expires_in_ms);
        write_token(&dir, "next-auth.json", provider, "refreshed", 60 * MINUTE);
        OAuthSource {
            agent_dir: dir,
            provider: provider.to_owned(),
        }
    }

    async fn token(&self, source: &OAuthSource, valid_for_secs: u32) -> Result<String, String> {
        self.broker
            .token(source, valid_for_secs)
            .await
            .map(|t| t.access.expose().to_owned())
    }
}

fn write_token(dir: &AbsPath, file: &str, provider: &str, access: &str, expires_in_ms: i64) {
    let auth = json!({provider: {"type": "oauth", "access": access, "refresh": "r",
                                 "expires": UnixMillis::now().0 + expires_in_ms}});
    std::fs::write(dir.join(file).as_path(), auth.to_string()).unwrap();
}

/// The helper's runs in `source`'s dir.
fn refreshes(source: &OAuthSource) -> Vec<String> {
    std::fs::read_to_string(source.agent_dir.join("refreshes").as_path())
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Polls `done` until it holds; the deadline only turns a hang into a failure.
async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn timing() -> Timing {
    Timing {
        lead: Duration::from_secs(15 * 60),
        request_wait: Duration::from_secs(20),
        helper_timeout: Duration::from_secs(10),
        poll: Duration::from_millis(50),
        backoff: Duration::from_secs(60),
        max_backoff: Duration::from_secs(60),
    }
}

#[tokio::test]
async fn sign_ins_are_refreshed_ahead_of_expiry_each_on_its_own() {
    let w = World::new(timing());
    // Inside the 15-minute lead, and well outside it.
    let soon = w.sign_in("agent", "openai-codex", "soon", 10 * MINUTE);
    let later = w.sign_in(
        "accounts/openai-codex-work",
        "openai-codex",
        "later",
        120 * MINUTE,
    );
    // A third account fails its refreshes without touching the others.
    let broken = w.sign_in(
        "accounts/openai-codex-home",
        "openai-codex",
        "broken",
        5 * MINUTE,
    );
    std::fs::write(broken.agent_dir.join("fail").as_path(), "").unwrap();
    for source in [&soon, &later, &broken] {
        w.broker.watch(source);
    }

    until("the proactive refresh", || {
        w.broker.health(&soon).refreshed_at.is_some() && refreshes(&soon).len() == 1
    })
    .await;
    until("the failed refresh", || {
        w.broker.health(&broken).problem.is_some()
    })
    .await;
    assert_eq!(
        refreshes(&soon),
        [format!(
            "--agent-dir {} --provider openai-codex --valid-for-secs 900 --timeout-secs 10",
            soon.agent_dir
        )]
    );
    let health = w.broker.health(&soon);
    assert_eq!(health.problem, None);
    assert!(refreshes(&later).is_empty(), "not due yet");
    assert_eq!(
        w.broker.health(&broken).problem.as_deref(),
        Some("refreshing openai-codex failed: invalid_grant")
    );
    assert_eq!(refreshes(&broken).len(), 1, "it backs off");

    // Each account serves its own token, the refreshed one without another refresh.
    assert_eq!(w.token(&soon, 600).await.unwrap(), "refreshed");
    assert_eq!(w.token(&later, 600).await.unwrap(), "later");
    assert_eq!(refreshes(&soon).len(), 1);
    assert!(refreshes(&later).is_empty());
}

#[tokio::test]
async fn concurrent_requests_share_one_refresh() {
    let w = World::new(timing());
    // Expires within the 600 s requests ask for: every request needs a refresh.
    let source = w.sign_in("agent", "openai-codex", "expiring", 4 * MINUTE);
    let gate = source.agent_dir.join("gate");
    let made = std::process::Command::new("mkfifo")
        .arg(gate.as_path())
        .status()
        .unwrap();
    assert!(made.success());
    let w = Arc::new(w);
    let requests: Vec<_> = (0..12)
        .map(|_| {
            let (w, source) = (w.clone(), source.clone());
            tokio::spawn(async move { w.token(&source, 600).await })
        })
        .collect();
    until("the refresh to start", || !refreshes(&source).is_empty()).await;
    // Release the helper: it was started once, whoever asked first.
    std::fs::write(gate.as_path(), "go\n").unwrap();
    for request in requests {
        assert_eq!(request.await.unwrap().unwrap(), "refreshed");
    }
    assert_eq!(refreshes(&source).len(), 1, "{:?}", refreshes(&source));
}

#[tokio::test]
async fn tokens_are_served_from_memory() {
    let w = World::new(timing());
    let source = w.sign_in("agent", "openai-codex", "cached", 120 * MINUTE);
    assert_eq!(w.token(&source, 600).await.unwrap(), "cached");
    // A held lock and an unreadable auth.json make no difference: nothing reads it while it is
    // unchanged, and nothing refreshes.
    let lock = source.agent_dir.join("auth.json.lock");
    std::fs::create_dir(lock.as_path()).unwrap();
    let auth = source.auth_json();
    use std::os::unix::fs::PermissionsExt;
    let mode = |m| std::fs::set_permissions(auth.as_path(), std::fs::Permissions::from_mode(m));
    mode(0o000).unwrap();
    for _ in 0..5 {
        assert_eq!(w.token(&source, 600).await.unwrap(), "cached");
    }
    mode(0o600).unwrap();
    assert!(refreshes(&source).is_empty());
}

/// The token is inside the 600 s a request asks for, and `auth.json.lock` was left behind by a
/// helper killed mid-refresh. A helper run per request would wait for pi's lock (30 s) until the
/// caller gave up. The broker removes the stale lock, refreshes once, and serves the new token.
#[tokio::test]
async fn a_stale_lock_and_a_token_inside_the_window_are_served() {
    let w = World::new(Timing {
        // A token outside the lead: only the request's need starts the refresh.
        lead: Duration::from_secs(60),
        ..timing()
    });
    let source = w.sign_in("agent", "openai-codex", "expiring", 7 * MINUTE);
    let lock = source.agent_dir.join("auth.json.lock");
    std::fs::create_dir(lock.as_path()).unwrap();
    std::fs::File::open(lock.as_path())
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(120))
        .unwrap();

    let started = Instant::now();
    assert_eq!(w.token(&source, 600).await.unwrap(), "refreshed");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(!lock.as_path().exists(), "the stale lock is gone");
    assert_eq!(refreshes(&source).len(), 1);
    // Then from memory.
    assert_eq!(w.token(&source, 600).await.unwrap(), "refreshed");
    assert_eq!(refreshes(&source).len(), 1);
}

#[tokio::test]
async fn a_failing_refresh_is_surfaced_until_a_new_sign_in() {
    let w = World::new(timing());
    let source = w.sign_in("agent", "openai-codex", "expired", -MINUTE);
    std::fs::write(source.agent_dir.join("fail").as_path(), "").unwrap();

    let err = w.token(&source, 600).await.unwrap_err();
    assert_eq!(err, "refreshing openai-codex failed: invalid_grant");
    let Health {
        refreshed_at,
        problem,
    } = w.broker.health(&source);
    assert_eq!(refreshed_at, None, "an expired sign-in is no refresh");
    assert_eq!(problem.as_deref(), Some(err.as_str()));

    // While it backs off, requests fail at once and start no refresh.
    let runs = refreshes(&source).len();
    for _ in 0..5 {
        assert!(w.token(&source, 600).await.is_err());
    }
    assert_eq!(refreshes(&source).len(), runs);

    // Another expired token is no refresh either: the problem and the backoff stay.
    write_token(
        &source.agent_dir,
        "auth.json",
        "openai-codex",
        "expired-too",
        -2 * MINUTE,
    );
    let health = w.broker.health(&source);
    assert_eq!(health.refreshed_at, None);
    assert_eq!(health.problem.as_deref(), Some(err.as_str()));
    assert!(w.token(&source, 600).await.is_err());
    assert_eq!(refreshes(&source).len(), runs, "still backing off");

    // A new sign-in (Settings › Models, `controlroom-accounts login`) ends the problem.
    write_token(
        &source.agent_dir,
        "auth.json",
        "openai-codex",
        "signed-in",
        60 * MINUTE,
    );
    until("the problem's end", || {
        w.broker.health(&source).problem.is_none()
    })
    .await;
    assert_eq!(w.token(&source, 600).await.unwrap(), "signed-in");
}

#[tokio::test]
async fn a_token_that_outlives_the_cache_is_served_while_the_refresh_fails() {
    let w = World::new(Timing {
        lead: Duration::from_secs(60),
        ..timing()
    });
    // Valid for 7 minutes: less than the 600 s asked for, more than the route's 300 s cache.
    let source = w.sign_in("agent", "openai-codex", "still-good", 7 * MINUTE);
    std::fs::write(source.agent_dir.join("fail").as_path(), "").unwrap();
    assert_eq!(w.token(&source, 600).await.unwrap(), "still-good");
    assert!(w.broker.health(&source).problem.is_some());
}

#[tokio::test]
async fn a_source_without_a_sign_in_fails_closed() {
    let w = World::new(timing());
    let source = OAuthSource {
        agent_dir: w.root.join("nobody"),
        provider: "openai-codex".into(),
    };
    let err = w.token(&source, 600).await.unwrap_err();
    assert!(err.contains("not signed in"), "{err}");
}

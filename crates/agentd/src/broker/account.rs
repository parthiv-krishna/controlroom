//! One OAuth sign-in in the broker: its access token in memory, kept fresh in the background.
//!
//! - **Cache:** the token is read from pi's `auth.json` without pi's lock, and read again
//!   whenever the file changes (its modification time or size), so a sign-in or a refresh made
//!   elsewhere (`controlroom-agentd login`, Settings › Models) is picked up.
//! - **Refresher:** one task per sign-in refreshes the token [`Timing::lead`] before it expires
//!   (at most half its lifetime, for short-lived tokens), through the bundle's helper (pi's own
//!   locked refresh). A failed refresh is retried with a doubling backoff while it fails; the
//!   failure is kept for Settings › Models and the sessions' notices.
//! - **Single flight:** a request needing a fresher token than the cache has starts a refresh,
//!   or joins the one running, and waits for it at most [`Timing::request_wait`]. Requests
//!   during a backoff fail at once with the last failure: they never start more refreshes.
//!   While refreshes fail, a token that still outlives the route's cache is served without the
//!   margin a request asks for on top.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use controlroom_credentials::credential::{
    CredentialError, OAuthSource, Secret, StoredToken, TOKEN_VALIDITY_MARGIN_SECS,
    read_stored_token, refresh_oauth_token,
};
use controlroom_protocol::UnixMillis;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};

use super::{HelperLookup, Inner, Timing};

/// What Settings › Models shows of a sign-in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Health {
    /// When a fresh token was last seen: the broker's refresh, or a sign-in.
    pub refreshed_at: Option<UnixMillis>,
    /// Why the last refresh failed, while it fails.
    pub problem: Option<String>,
}

/// A refresh in flight, joined by every request that needs it.
type Flight = Shared<BoxFuture<'static, ()>>;

/// One sign-in's token and refresher.
pub(super) struct Account {
    source: OAuthSource,
    timing: Timing,
    helper: HelperLookup,
    broker: Weak<Inner>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    token: Option<StoredToken>,
    /// `auth.json` as last read; `None` before the first read.
    stamp: Option<Stamp>,
    /// How long the last fresh token was valid when it was written.
    lifetime_ms: Option<i64>,
    refreshed_at: Option<UnixMillis>,
    problem: Option<String>,
    failures: u32,
    retry_at: Option<Instant>,
    flight: Option<Flight>,
}

/// What tells a changed `auth.json` (absent: `exists` false).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    exists: bool,
    modified: SystemTime,
    len: u64,
}

impl Account {
    pub(super) fn new(
        source: OAuthSource,
        timing: Timing,
        helper: HelperLookup,
        broker: Weak<Inner>,
    ) -> Self {
        Self {
            source,
            timing,
            helper,
            broker,
            state: Mutex::new(State::default()),
        }
    }

    /// Keeps the token fresh until the runtime stops.
    pub(super) async fn keep_fresh(self: Arc<Self>) {
        loop {
            self.reload();
            match self.next_refresh() {
                Some(wait) => tokio::time::sleep(wait.min(self.timing.poll)).await,
                None => self.start_refresh(self.lead_secs()).await,
            }
        }
    }

    /// A token valid for at least `valid_for_secs` (the route's cache time plus
    /// [`TOKEN_VALIDITY_MARGIN_SECS`]), refreshed first if needed (see the module docs). While
    /// the refresh fails, a token that still outlives the route's cache is served without the
    /// margin. Errors never contain token material.
    pub(super) async fn token(self: &Arc<Self>, valid_for_secs: u32) -> Result<Secret, String> {
        self.reload();
        if let Some(token) = self.valid_for(secs_ms(valid_for_secs)) {
            return Ok(token);
        }
        let backing_off = {
            let state = self.lock();
            if state.token.is_none() {
                return Err(format!(
                    "not signed in: no OAuth credential for {} in {}",
                    self.source.provider,
                    self.source.auth_json()
                ));
            }
            state.flight.is_none() && state.retry_at.is_some_and(|at| Instant::now() < at)
        };
        if !backing_off {
            let flight = self.start_refresh(valid_for_secs.max(self.lead_secs()));
            let _ = tokio::time::timeout(self.timing.request_wait, flight).await;
            if let Some(token) = self.valid_for(secs_ms(valid_for_secs)) {
                return Ok(token);
            }
        }
        let cached = valid_for_secs.saturating_sub(TOKEN_VALIDITY_MARGIN_SECS);
        if cached > 0
            && let Some(token) = self.valid_for(secs_ms(cached))
        {
            return Ok(token);
        }
        Err(self.failure(&self.lock(), valid_for_secs))
    }

    /// The refresh state for Settings › Models.
    pub(super) fn health(&self) -> Health {
        self.reload();
        let state = self.lock();
        Health {
            refreshed_at: state.refreshed_at,
            problem: state.problem.clone(),
        }
    }

    /// Starts a refresh for a token valid `valid_for_secs`, or joins the running one.
    fn start_refresh(self: &Arc<Self>, valid_for_secs: u32) -> Flight {
        let mut state = self.lock();
        if let Some(flight) = &state.flight {
            return flight.clone();
        }
        let account = self.clone();
        let task = tokio::spawn(async move { account.refresh(valid_for_secs).await });
        let flight = async move {
            let _ = task.await;
        }
        .boxed()
        .shared();
        state.flight = Some(flight.clone());
        flight
    }

    /// One refresh through the helper; its outcome is kept in the state.
    async fn refresh(&self, valid_for_secs: u32) {
        let before = self.lock().token.as_ref().map(|t| t.expires_ms);
        let result = match (self.helper)() {
            None => Err(
                "no OAuth helper: the controlroom-pi bundle's controlroom-pi-oauth (credentials.toml \
                 `oauth_helper`)"
                    .to_owned(),
            ),
            Some(helper) => {
                let source = self.source.clone();
                let timeout = self.timing.helper_timeout;
                tokio::task::spawn_blocking(move || {
                    refresh_oauth_token(&helper, &source, &source.provider, valid_for_secs, timeout)
                        .map(drop)
                        .map_err(reason)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
            }
        };
        self.reload();
        let recovered = {
            let mut state = self.lock();
            state.flight = None;
            let renewed = state
                .token
                .as_ref()
                .is_some_and(|t| before.is_none_or(|b| t.expires_ms > b));
            // pi refreshes only a token expiring within `valid_for_secs`, so one that came back
            // unchanged is as much a failure (and backs off as one).
            let result = result.and_then(|()| {
                renewed.then_some(()).ok_or_else(|| {
                    format!("the refresh returned no token valid for {valid_for_secs} s")
                })
            });
            match result {
                Err(problem) if !renewed => {
                    tracing::warn!(provider = %self.source.provider, dir = %self.source.agent_dir, "token refresh failed: {problem}");
                    state.failures += 1;
                    state.retry_at = Some(Instant::now() + self.backoff(state.failures));
                    state.problem = Some(problem);
                    false
                }
                _ => {
                    if renewed {
                        tracing::info!(provider = %self.source.provider, dir = %self.source.agent_dir, "token refreshed");
                    }
                    state.failures = 0;
                    state.retry_at = None;
                    state.problem.take().is_some()
                }
            }
        };
        if recovered && let Some(broker) = self.broker.upgrade() {
            broker.recovered(&self.source);
        }
    }

    /// Reads `auth.json` again if it changed. A file caught mid-write is read on the next call.
    fn reload(&self) {
        let path = self.source.auth_json();
        let stamp = match std::fs::metadata(path.as_path()) {
            Ok(meta) => Stamp {
                exists: true,
                modified: meta.modified().unwrap_or(UNIX_EPOCH),
                len: meta.len(),
            },
            Err(_) => Stamp {
                exists: false,
                modified: UNIX_EPOCH,
                len: 0,
            },
        };
        if self.lock().stamp == Some(stamp) {
            return;
        }
        let Ok(token) = read_stored_token(&self.source) else {
            return;
        };
        let recovered = {
            let mut state = self.lock();
            let fresh = token.as_ref().is_some_and(|new| {
                state
                    .token
                    .as_ref()
                    .is_none_or(|old| old.expires_ms != new.expires_ms || old.access != new.access)
            });
            let mut recovered = false;
            if let (true, Some(new)) = (fresh, &token) {
                // A token seen when it appears is as old as the polling; one found at startup
                // is dated by its file, which other providers' changes also touch, so its
                // lifetime is unknown.
                let now = UnixMillis::now();
                let first = state.stamp.is_none();
                state.refreshed_at = Some(if first {
                    UnixMillis(unix_ms(stamp.modified))
                } else {
                    now
                });
                state.lifetime_ms = Some(new.expires_ms - now.0).filter(|l| !first && *l > 0);
                // A new token (a sign-in, a refresh elsewhere) ends a failure.
                recovered = state.problem.take().is_some();
                state.failures = 0;
                state.retry_at = None;
            }
            state.token = token;
            state.stamp = Some(stamp);
            recovered
        };
        if recovered && let Some(broker) = self.broker.upgrade() {
            broker.recovered(&self.source);
        }
    }

    /// The cached token if it stays valid for `need_ms`.
    fn valid_for(&self, need_ms: i64) -> Option<Secret> {
        let now = UnixMillis::now().0;
        self.lock()
            .token
            .as_ref()
            .filter(|t| t.expires_ms - now >= need_ms)
            .map(|t| t.access.clone())
    }

    /// How long before expiry to refresh: [`Timing::lead`], at most half the token's lifetime.
    fn lead_ms(&self, state: &State) -> i64 {
        let lead = i64::try_from(self.timing.lead.as_millis()).unwrap_or(i64::MAX);
        state
            .lifetime_ms
            .map_or(lead, |lifetime| lead.min(lifetime / 2))
    }

    fn lead_secs(&self) -> u32 {
        let lead = self.lead_ms(&self.lock()) / 1000;
        u32::try_from(lead.max(1)).unwrap_or(u32::MAX)
    }

    /// How long until the refresher should refresh (or look again: no sign-in yet); `None`
    /// when it should now (joining a refresh a request started).
    fn next_refresh(&self) -> Option<Duration> {
        let state = self.lock();
        let Some(token) = state.token.as_ref() else {
            return Some(self.timing.poll);
        };
        let left = token.expires_ms - UnixMillis::now().0 - self.lead_ms(&state);
        if left > 0 {
            return Some(Duration::from_millis(u64::try_from(left).unwrap_or(0)));
        }
        let now = Instant::now();
        state.retry_at.filter(|at| *at > now).map(|at| at - now)
    }

    fn backoff(&self, failures: u32) -> Duration {
        let factor = 2u32.saturating_pow(failures.saturating_sub(1).min(16));
        self.timing
            .backoff
            .saturating_mul(factor)
            .min(self.timing.max_backoff)
    }

    /// Why no token valid for `valid_for_secs` can be served.
    fn failure(&self, state: &State, valid_for_secs: u32) -> String {
        state.problem.clone().unwrap_or_else(|| {
            format!(
                "the {} token expires in less than {valid_for_secs} s and isn't refreshed yet",
                self.source.provider
            )
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A refresh failure as Settings › Models and the notices say it: the helper's own message.
fn reason(error: CredentialError) -> String {
    match error {
        CredentialError::OAuth { problem, .. } => problem,
        other => other.to_string(),
    }
}

fn secs_ms(secs: u32) -> i64 {
    i64::from(secs) * 1000
}

fn unix_ms(at: SystemTime) -> i64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

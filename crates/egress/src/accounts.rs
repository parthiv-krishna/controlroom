//! Account routes: `<account>.models.internal` for each account the agent declares, with the
//! route and the token from the accounts service's credentials socket
//! ([`controlroom_credentials::credentials_socket`]), each cached for the route's
//! `cache_ttl_secs` (an error for a few seconds). Concurrent misses of an account share one call.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use controlroom_credentials::credentials_socket::{
    AccountRoute, AccountToken, Answer, MAX_LINE, Request,
};
use controlroom_credentials::route::{Endpoint, RoutePath, Upstream};
use hyper::Method;
use hyper::header::{HeaderName, HeaderValue};
use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::Mutex;

use crate::config::{ACCOUNTS_DOMAIN, AccountsConfig, check_format};
use crate::routes::header_value;

/// How long one call to the credentials socket may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// A token is asked to stay valid this much longer than it is cached.
const TOKEN_MARGIN_SECS: u32 = 300;

/// How long an error answer is reused, so that a signed-out or unavailable account doesn't make
/// every request of the agent a call to the accounts service.
const ERROR_TTL: Duration = Duration::from_secs(5);

/// An account's route, ready to use.
#[derive(Debug)]
pub struct ResolvedRoute {
    /// The upstream origin.
    pub upstream: reqwest::Url,
    header: HeaderName,
    format: String,
    allow: Vec<Endpoint>,
    ttl: Duration,
}

impl ResolvedRoute {
    fn new(route: AccountRoute) -> Result<Self> {
        let upstream = Upstream::new(&route.upstream)?;
        check_format(&route.format)?;
        let allow = route
            .allow
            .iter()
            .map(|rule| Endpoint::parse(rule))
            .collect::<Result<Vec<_>, _>>()?;
        if allow.is_empty() {
            bail!("the route has no `allow` rules");
        }
        Ok(Self {
            upstream: reqwest::Url::parse(upstream.as_str())?,
            header: HeaderName::try_from(route.header.as_str())?,
            format: route.format,
            allow,
            ttl: Duration::from_secs(route.cache_ttl_secs.into()),
        })
    }

    /// Whether `method` on `path` may carry the account's credential.
    pub fn allows(&self, method: &Method, path: &RoutePath) -> bool {
        self.allow
            .iter()
            .any(|rule| rule.matches(method.as_str(), path))
    }
}

/// The account a host names, if it is an account host: `<account>.models.internal`.
pub fn account_of(host: &str) -> Option<&str> {
    host.strip_suffix(ACCOUNTS_DOMAIN)?
        .strip_suffix('.')
        .filter(|account| !account.is_empty() && !account.contains('.'))
}

/// The agent's accounts and the credentials socket.
pub struct Accounts {
    socket: PathBuf,
    accounts: HashMap<String, Account>,
}

/// One declared account's answers. Each lock is held across its call to the socket, so
/// concurrent misses wait for that one call and then share its answer.
#[derive(Default)]
struct Account {
    route: Mutex<Option<Cached<Arc<ResolvedRoute>>>>,
    token: Mutex<Option<Cached<HeaderValue>>>,
}

/// An answer, kept until `until`: a route or token for the route's `cache_ttl_secs`, an error
/// for [`ERROR_TTL`].
struct Cached<T> {
    answer: Result<T, String>,
    until: Instant,
}

impl<T: Clone> Cached<T> {
    /// `answer`, kept until `until` if it is a value.
    fn new(answer: &Result<T>, until: Instant) -> Self {
        match answer {
            Ok(value) => Self {
                answer: Ok(value.clone()),
                until,
            },
            Err(err) => Self {
                answer: Err(format!("{err:#}")),
                until: Instant::now() + ERROR_TTL,
            },
        }
    }

    fn fresh(&self) -> Option<Result<T>> {
        (Instant::now() < self.until).then(|| self.answer.clone().map_err(|err| anyhow!(err)))
    }
}

impl Accounts {
    /// The configured accounts (none without a config).
    pub fn new(config: Option<&AccountsConfig>) -> Self {
        Self {
            socket: config.map(|c| c.socket.clone()).unwrap_or_default(),
            accounts: config
                .map(|c| {
                    c.names
                        .iter()
                        .map(|name| (name.clone(), Account::default()))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    /// Whether the agent declares `account`.
    pub fn declares(&self, account: &str) -> bool {
        self.accounts.contains_key(account)
    }

    fn account(&self, account: &str) -> Result<&Account> {
        self.accounts
            .get(account)
            .ok_or_else(|| anyhow!("account {account} is not declared for this agent"))
    }

    /// The account's route, cached (an error too, briefly).
    pub async fn route(&self, account: &str) -> Result<Arc<ResolvedRoute>> {
        let mut cached = self.account(account)?.route.lock().await;
        if let Some(answer) = cached.as_ref().and_then(Cached::fresh) {
            return answer;
        }
        let answer = self.fetch_route(account).await;
        let until = answer
            .as_ref()
            .map_or(Instant::now(), |route| Instant::now() + route.ttl);
        *cached = Some(Cached::new(&answer, until));
        answer
    }

    async fn fetch_route(&self, account: &str) -> Result<Arc<ResolvedRoute>> {
        let answer: AccountRoute = self
            .call(&Request::Route {
                account: account.to_owned(),
            })
            .await?;
        Ok(Arc::new(
            ResolvedRoute::new(answer).context("the account's route")?,
        ))
    }

    /// The header carrying the account's token on `route`, cached (an error too, briefly).
    pub async fn credential(
        &self,
        account: &str,
        route: &ResolvedRoute,
    ) -> Result<(HeaderName, HeaderValue)> {
        let mut cached = self.account(account)?.token.lock().await;
        if let Some(answer) = cached.as_ref().and_then(Cached::fresh) {
            return answer.map(|value| (route.header.clone(), value));
        }
        let answer = self.fetch_token(account, route).await;
        let until = answer.as_ref().map_or(Instant::now(), |(_, until)| *until);
        let answer = answer.map(|(value, _)| value);
        *cached = Some(Cached::new(&answer, until));
        answer.map(|value| (route.header.clone(), value))
    }

    /// A token and how long it may be cached: the route's `cache_ttl_secs`, at most until it
    /// expires.
    async fn fetch_token(
        &self,
        account: &str,
        route: &ResolvedRoute,
    ) -> Result<(HeaderValue, Instant)> {
        let ttl_secs = u32::try_from(route.ttl.as_secs()).unwrap_or(u32::MAX);
        let answer: AccountToken = self
            .call(&Request::Token {
                account: account.to_owned(),
                valid_for_secs: ttl_secs.saturating_add(TOKEN_MARGIN_SECS),
            })
            .await?;
        let value = header_value(&route.format, &answer.token)?;
        let mut until = Instant::now() + route.ttl;
        if let Some(expires_at) = answer.expires_at {
            let left = Duration::from_millis(expires_at.saturating_sub(crate::log::now_ms()));
            until = until.min(Instant::now() + left);
        }
        Ok((value, until))
    }

    /// One request and its answer, on a connection of its own.
    async fn call<T: DeserializeOwned>(&self, request: &Request) -> Result<T> {
        let exchange = async {
            let mut stream = UnixStream::connect(&self.socket)
                .await
                .context("the accounts service is unreachable")?;
            let mut line = serde_json::to_vec(request)?;
            line.push(b'\n');
            stream.write_all(&line).await?;
            let mut reader = BufReader::new(stream).take(MAX_LINE as u64);
            let mut answer = String::new();
            reader.read_line(&mut answer).await?;
            if !answer.ends_with('\n') {
                bail!("the accounts service closed the connection or sent an overlong line");
            }
            match serde_json::from_str::<Answer<T>>(&answer)
                .context("the accounts service sent an unreadable answer")?
            {
                Answer::Ok(result) => Ok(result),
                Answer::Error(problem) => Err(anyhow!(
                    "{} ({})",
                    problem.message,
                    serde_json::to_value(problem.kind)
                        .ok()
                        .and_then(|kind| kind.as_str().map(str::to_owned))
                        .unwrap_or_default()
                )),
            }
        };
        tokio::time::timeout(CALL_TIMEOUT, exchange)
            .await
            .unwrap_or_else(|_| Err(anyhow!("the accounts service timed out")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_hosts() {
        assert_eq!(account_of("work.models.internal"), Some("work"));
        assert_eq!(account_of("models.internal"), None);
        assert_eq!(account_of(".models.internal"), None);
        assert_eq!(account_of("a.b.models.internal"), None);
        assert_eq!(account_of("workmodels.internal"), None);
        assert_eq!(account_of("forge.internal"), None);
    }
}

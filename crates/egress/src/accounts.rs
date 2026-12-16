//! Account routes: `<account>.models.internal` for each account the agent declares, with the
//! route and the token from the accounts service's credentials socket
//! ([`controlroom_credentials::credentials_socket`]), each cached for the route's
//! `cache_ttl_secs`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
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

use crate::config::{ACCOUNTS_DOMAIN, AccountsConfig, check_format};
use crate::routes::header_value;

/// How long one call to the credentials socket may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// A token is asked to stay valid this much longer than it is cached.
const TOKEN_MARGIN_SECS: u32 = 300;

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
    names: HashSet<String>,
    cache: Mutex<HashMap<String, Cached>>,
}

#[derive(Default)]
struct Cached {
    route: Option<(Arc<ResolvedRoute>, Instant)>,
    token: Option<(HeaderValue, Instant)>,
}

impl Accounts {
    /// The configured accounts (none without a config).
    pub fn new(config: Option<&AccountsConfig>) -> Self {
        Self {
            socket: config.map(|c| c.socket.clone()).unwrap_or_default(),
            names: config
                .map(|c| c.names.iter().cloned().collect())
                .unwrap_or_default(),
            cache: Mutex::default(),
        }
    }

    /// Whether the agent declares `account`.
    pub fn declares(&self, account: &str) -> bool {
        self.names.contains(account)
    }

    /// The account's route, cached.
    pub async fn route(&self, account: &str) -> Result<Arc<ResolvedRoute>> {
        if let Some((route, until)) = self.cached(account, |c| c.route.clone())
            && Instant::now() < until
        {
            return Ok(route);
        }
        let answer: AccountRoute = self
            .call(&Request::Route {
                account: account.to_owned(),
            })
            .await?;
        let route = Arc::new(ResolvedRoute::new(answer).context("the account's route")?);
        let until = Instant::now() + route.ttl;
        self.store(account, |c| c.route = Some((route.clone(), until)));
        Ok(route)
    }

    /// The header carrying the account's token on `route`, cached.
    pub async fn credential(
        &self,
        account: &str,
        route: &ResolvedRoute,
    ) -> Result<(HeaderName, HeaderValue)> {
        if let Some((value, until)) = self.cached(account, |c| c.token.clone())
            && Instant::now() < until
        {
            return Ok((route.header.clone(), value));
        }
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
        self.store(account, |c| c.token = Some((value.clone(), until)));
        Ok((route.header.clone(), value))
    }

    fn cached<T>(&self, account: &str, get: impl FnOnce(&Cached) -> Option<T>) -> Option<T> {
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.get(account).and_then(get)
    }

    fn store(&self, account: &str, set: impl FnOnce(&mut Cached)) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        set(cache.entry(account.to_owned()).or_default());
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

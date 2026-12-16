//! The proxy itself: an HTTP/1 server on the agent's Unix socket (see the crate docs).

use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context as TaskContext, Poll};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use controlroom_credentials::route::RoutePath;
use futures::future::BoxFuture;
use futures::{Stream, StreamExt, TryStreamExt};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Body as _, Frame, Incoming};
use hyper::header::{HeaderMap, HeaderName, HeaderValue};
use hyper::http::uri::Authority;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use ipnet::IpNet;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UnixListener, UnixStream};
use tokio::sync::Semaphore;

use crate::accounts::{Accounts, account_of};
use crate::config::{Config, Limits};
use crate::limits::{Activity, Tracked, limited};
use crate::log::{Decision, Entry, Kind, RequestLog, now_ms};
use crate::networks::{self, Refusal};
use crate::policy::{self, Policy, Verdict};
use crate::routes::{FileRoute, FileRoutes};

/// The header marking a 503 whose cause is a credential that couldn't be produced; its value
/// names the account (or the file route).
pub const CREDENTIAL_PROBLEM_HEADER: &str = "x-controlroom-credential-problem";

/// The response body type: streamed, counted, logged when done.
type ProxyBody = UnsyncBoxBody<Bytes, io::Error>;

/// How long connecting to an upstream may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Headers that belong to one hop and are never forwarded.
const HOP_BY_HOP: &[&str] = &[
    "connection",
    "proxy-connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// The guest's credential headers, removed from every credentialed request.
const GUEST_CREDENTIALS: &[&str] = &["authorization", "x-api-key"];

/// Response headers removed from every credentialed request's answer: a session the upstream
/// issues for the injected credential would let the guest act outside the route's rules.
const UPSTREAM_SESSIONS: &[&str] = &["set-cookie", "set-cookie2"];

/// What a request to a route's host goes to.
enum Target {
    File(Arc<FileRoute>),
    Account(String),
}

/// One agent's egress proxy.
pub struct Egress {
    agent: String,
    routes: FileRoutes,
    accounts: Accounts,
    policy: Box<dyn Policy>,
    deny_networks: Vec<IpNet>,
    limits: Limits,
    connections: Arc<Semaphore>,
    tunnels: Arc<Semaphore>,
    log: RequestLog,
    client: reqwest::Client,
}

impl Egress {
    /// Builds the proxy: reads the routes' secrets and opens the log.
    pub fn new(config: &Config) -> Result<Arc<Self>> {
        config.validate()?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .build()?;
        Ok(Arc::new(Self {
            agent: config.agent.clone(),
            routes: FileRoutes::new(&config.routes)?,
            accounts: Accounts::new(config.accounts.as_ref()),
            policy: policy::from_config(&config.policy),
            deny_networks: config.deny_networks.clone(),
            limits: config.limits.clone(),
            connections: Arc::new(Semaphore::new(config.limits.max_connections)),
            tunnels: Arc::new(Semaphore::new(config.limits.max_tunnels)),
            log: RequestLog::open(&config.agent, &config.log, &config.limits)?,
            client,
        }))
    }

    /// Reads the file routes' secrets again (on SIGHUP).
    pub fn reload_secrets(&self) {
        self.routes.reload();
    }

    /// Binds the agent's socket (replacing a stale one), mode 0660: the socket's group is the
    /// one the hypervisor reaches it through.
    pub fn bind(path: &Path) -> Result<UnixListener> {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
        }
        let listener =
            UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
        Ok(listener)
    }

    /// Serves connections until the listener fails.
    pub async fn serve(self: Arc<Self>, listener: UnixListener) -> Result<()> {
        let flusher = {
            let egress = self.clone();
            let window = Duration::from_secs(self.limits.denied_log_window_secs.max(1));
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(window);
                loop {
                    tick.tick().await;
                    egress.log.flush_window();
                }
            })
        };
        let served = loop {
            let stream = match listener.accept().await {
                Ok((stream, _)) => stream,
                Err(err) => break Err(err.into()),
            };
            match self.connections.clone().try_acquire_owned() {
                Ok(permit) => {
                    let egress = self.clone();
                    tokio::spawn(async move {
                        egress.serve_connection(stream).await;
                        drop(permit);
                    });
                }
                Err(_) => {
                    tokio::spawn(refuse(stream));
                }
            }
        };
        flusher.abort();
        served
    }

    /// One guest connection, within the idle and total timeouts.
    async fn serve_connection(self: Arc<Self>, stream: UnixStream) {
        let activity = Activity::new();
        let io = TokioIo::new(Tracked::counted(stream, activity.clone()));
        let (idle, total) = self.timeouts();
        let _ = limited(&activity, idle, total, self.serve_http(io, false)).await;
    }

    fn timeouts(&self) -> (Duration, Duration) {
        (
            Duration::from_secs(self.limits.idle_timeout_secs),
            Duration::from_secs(self.limits.max_duration_secs),
        )
    }

    /// Serves HTTP/1 on one connection: a guest connection, or (`nested`) a tunnel to the
    /// routes, where CONNECT is refused.
    fn serve_http<I>(self: Arc<Self>, io: I, nested: bool) -> BoxFuture<'static, ()>
    where
        I: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
    {
        Box::pin(async move {
            let service = service_fn(move |req| {
                let egress = self.clone();
                async move { Ok::<_, Infallible>(egress.handle(req, nested).await) }
            });
            let connection = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, service)
                .with_upgrades();
            if let Err(err) = connection.await {
                eprintln!("egress: connection: {err}");
            }
        })
    }

    async fn handle(self: Arc<Self>, req: Request<Incoming>, nested: bool) -> Response<ProxyBody> {
        let started = Instant::now();
        let method = req.method().clone();
        let Some((host, port)) = destination(&req) else {
            return text(
                StatusCode::BAD_REQUEST,
                "controlroom egress: no destination host\n",
            );
        };
        let mut entry = Entry {
            ts: 0,
            agent: self.agent.clone(),
            kind: if method == Method::CONNECT {
                Kind::Connect
            } else {
                Kind::Http
            },
            method: method.to_string(),
            host: host.clone(),
            port,
            route: None,
            path: None,
            status: 0,
            decision: Decision::Denied,
            reason: None,
            bytes_up: 0,
            bytes_down: 0,
            duration_ms: 0,
        };
        let target = match self.target(&host) {
            Ok(target) => target,
            Err(account) => {
                if method != Method::CONNECT {
                    entry.kind = Kind::Route;
                }
                entry.route = Some(format!("account:{account}"));
                let reason = format!("account {account} is not declared for this agent");
                return self.deny(entry, started, StatusCode::FORBIDDEN, &reason);
            }
        };
        if method == Method::CONNECT {
            if nested {
                return self.deny(
                    entry,
                    started,
                    StatusCode::FORBIDDEN,
                    "a tunnel inside a tunnel is refused",
                );
            }
            return match target {
                // Clients that tunnel everything (Node's env proxy does, even for http://): the
                // proxy serves the tunnel itself, and its requests take the routes.
                Some(_) if port == 80 => self.tunnel_to_routes(req, entry, started),
                Some(_) => self.deny(
                    entry,
                    started,
                    StatusCode::FORBIDDEN,
                    "routes are plain HTTP on port 80",
                ),
                None => self.connect(req, entry, started).await,
            };
        }
        match target {
            Some(target) if port == 80 => self.route(req, target, entry, started).await,
            _ => self.deny(
                entry,
                started,
                StatusCode::FORBIDDEN,
                "plain HTTP leaves only through a route; use HTTPS (CONNECT)",
            ),
        }
    }

    /// The route `host` names: a file route, a declared account, or none; an undeclared
    /// account (the error) is refused.
    fn target(&self, host: &str) -> Result<Option<Target>, String> {
        if let Some(route) = self.routes.find(host) {
            return Ok(Some(Target::File(route)));
        }
        match account_of(host) {
            Some(account) if self.accounts.declares(account) => {
                Ok(Some(Target::Account(account.to_owned())))
            }
            Some(account) => Err(account.to_owned()),
            None => Ok(None),
        }
    }

    /// Refuses a request and logs it.
    fn deny(
        &self,
        mut entry: Entry,
        started: Instant,
        status: StatusCode,
        reason: &str,
    ) -> Response<ProxyBody> {
        entry.decision = Decision::Denied;
        entry.status = status.as_u16();
        entry.reason = Some(reason.to_owned());
        self.finish(entry, started);
        text(status, &format!("controlroom egress: {reason}\n"))
    }

    fn finish(&self, mut entry: Entry, started: Instant) {
        entry.ts = now_ms();
        entry.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.log.write(&entry);
    }

    /// A CONNECT tunnel, when the policy and the denied networks allow it.
    async fn connect(
        self: Arc<Self>,
        req: Request<Incoming>,
        mut entry: Entry,
        started: Instant,
    ) -> Response<ProxyBody> {
        if let Verdict::Deny(reason) = self.policy.check(&entry.host, entry.port) {
            return self.deny(entry, started, StatusCode::FORBIDDEN, &reason);
        }
        let Ok(permit) = self.tunnels.clone().try_acquire_owned() else {
            return self.deny(
                entry,
                started,
                StatusCode::SERVICE_UNAVAILABLE,
                "too many tunnels",
            );
        };
        let upstream = match self.dial(&entry.host, entry.port).await {
            Ok(upstream) => upstream,
            Err(err) => {
                return self.deny(entry, started, StatusCode::FORBIDDEN, &format!("{err:#}"));
            }
        };
        entry.decision = Decision::Allowed;
        entry.status = StatusCode::OK.as_u16();
        let egress = self.clone();
        tokio::spawn(async move {
            match hyper::upgrade::on(req).await {
                Ok(upgraded) => {
                    let activity = Activity::new();
                    let mut guest = Tracked::counted(TokioIo::new(upgraded), activity.clone());
                    let mut upstream = Tracked::uncounted(upstream, activity.clone());
                    let (idle, total) = egress.timeouts();
                    let copied = limited(
                        &activity,
                        idle,
                        total,
                        tokio::io::copy_bidirectional(&mut guest, &mut upstream),
                    )
                    .await;
                    match copied {
                        Ok(Ok(_)) => {}
                        Ok(Err(err)) => entry.reason = Some(format!("tunnel: {err}")),
                        Err(cutoff) => entry.reason = Some(cutoff.reason().to_owned()),
                    }
                    entry.bytes_up = activity.read();
                    entry.bytes_down = activity.written();
                }
                Err(err) => entry.reason = Some(format!("upgrade: {err}")),
            }
            egress.finish(entry, started);
            drop(permit);
        });
        Response::new(empty())
    }

    /// Accepts a CONNECT to a route's host and serves HTTP inside the tunnel (each request is
    /// routed and logged on its own; a CONNECT inside is refused).
    fn tunnel_to_routes(
        self: Arc<Self>,
        req: Request<Incoming>,
        entry: Entry,
        started: Instant,
    ) -> Response<ProxyBody> {
        let Ok(permit) = self.tunnels.clone().try_acquire_owned() else {
            return self.deny(
                entry,
                started,
                StatusCode::SERVICE_UNAVAILABLE,
                "too many tunnels",
            );
        };
        tokio::spawn(async move {
            match hyper::upgrade::on(req).await {
                Ok(upgraded) => {
                    let activity = Activity::new();
                    let io =
                        TokioIo::new(Tracked::counted(TokioIo::new(upgraded), activity.clone()));
                    let (idle, total) = self.timeouts();
                    let _ =
                        limited(&activity, idle, total, self.clone().serve_http(io, true)).await;
                }
                Err(err) => eprintln!("egress: upgrade: {err}"),
            }
            drop(permit);
        });
        Response::new(empty())
    }

    /// Connects to `host:port`, trying its addresses outside the denied networks and this
    /// host's own addresses in order.
    async fn dial(&self, host: &str, port: u16) -> Result<TcpStream> {
        let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
            .await
            .with_context(|| format!("resolving {host}"))?
            .collect();
        let host_addresses = networks::host_addresses().context("listing this host's addresses")?;
        let mut addrs = Vec::new();
        let mut host_address = false;
        for addr in resolved {
            match networks::refusal(addr.ip(), &self.deny_networks, &host_addresses) {
                None => addrs.push(addr),
                Some(Refusal::HostAddress) => host_address = true,
                Some(Refusal::DeniedNetwork) => {}
            }
        }
        if addrs.is_empty() {
            if host_address {
                bail!("{host} resolves only to denied networks or this host's own addresses");
            }
            bail!("{host} resolves only to denied networks");
        }
        let mut last = None;
        for addr in addrs {
            match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(err)) => last = Some(format!("connecting to {addr}: {err}")),
                Err(_) => last = Some(format!("connecting to {addr} timed out")),
            }
        }
        bail!(last.unwrap_or_default())
    }

    /// Forwards a request on a route: checks its path and method, sets its credential.
    async fn route(
        self: Arc<Self>,
        req: Request<Incoming>,
        target: Target,
        mut entry: Entry,
        started: Instant,
    ) -> Response<ProxyBody> {
        entry.kind = Kind::Route;
        entry.route = Some(match &target {
            Target::File(route) => route.name.clone(),
            Target::Account(account) => format!("account:{account}"),
        });
        let path = match RoutePath::normalize(req.uri().path()) {
            Ok(path) => path,
            Err(err) => {
                entry.path = Some(req.uri().path().to_owned());
                return self.deny(entry, started, StatusCode::BAD_REQUEST, &err.to_string());
            }
        };
        entry.path = Some(path.as_str().to_owned());
        let (upstream, credential) = match &target {
            Target::File(route) => {
                if let Some(reason) = route.refusal(req.method(), &path) {
                    return self.deny(entry, started, StatusCode::FORBIDDEN, reason);
                }
                match self.routes.credential(route) {
                    Ok(credential) => (route.upstream.clone(), credential),
                    Err(err) => return self.credential_problem(entry, started, &route.name, &err),
                }
            }
            Target::Account(account) => {
                let resolved = match self.accounts.route(account).await {
                    Ok(resolved) => resolved,
                    Err(err) => {
                        return self.credential_problem(
                            entry,
                            started,
                            account,
                            &format!("{err:#}"),
                        );
                    }
                };
                if !resolved.allows(req.method(), &path) {
                    return self.deny(
                        entry,
                        started,
                        StatusCode::FORBIDDEN,
                        "path not allowed on this route",
                    );
                }
                match self.accounts.credential(account, &resolved).await {
                    Ok(credential) => (resolved.upstream.clone(), Some(credential)),
                    Err(err) => {
                        return self.credential_problem(
                            entry,
                            started,
                            account,
                            &format!("{err:#}"),
                        );
                    }
                }
            }
        };
        let url = upstream_url(&upstream, &path, req.uri().query());
        let mut headers = forwarded_headers(req.headers());
        headers.remove(hyper::header::HOST);
        let credentialed = credential.is_some();
        if let Some((name, value)) = credential {
            for guest in GUEST_CREDENTIALS {
                headers.remove(*guest);
            }
            headers.insert(name, value);
        }
        self.forward(req, url, headers, credentialed, entry, started)
            .await
    }

    /// A 503 marked with the credential that couldn't be produced.
    fn credential_problem(
        &self,
        mut entry: Entry,
        started: Instant,
        name: &str,
        reason: &str,
    ) -> Response<ProxyBody> {
        entry.decision = Decision::Allowed;
        entry.status = StatusCode::SERVICE_UNAVAILABLE.as_u16();
        entry.reason = Some(format!("credential problem: {reason}"));
        self.finish(entry, started);
        // An error body the model SDKs pass on (their error is the run's), so the agent's runtime
        // tells a credential problem from a connection error.
        let body = serde_json::json!({"error": {
            "type": "credential_problem",
            "message": format!("controlroom egress: no credential for {name}: {reason}"),
        }});
        let mut response = text(StatusCode::SERVICE_UNAVAILABLE, &format!("{body}\n"));
        response.headers_mut().insert(
            hyper::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        if let Ok(value) = HeaderValue::try_from(name) {
            response
                .headers_mut()
                .insert(HeaderName::from_static(CREDENTIAL_PROBLEM_HEADER), value);
        }
        response
    }

    /// Sends the request upstream and streams the answer back, logging it when it ends. On a
    /// `credentialed` request, the cookies the upstream sets stay out of the answer.
    async fn forward(
        self: Arc<Self>,
        req: Request<Incoming>,
        url: reqwest::Url,
        headers: HeaderMap,
        credentialed: bool,
        mut entry: Entry,
        started: Instant,
    ) -> Response<ProxyBody> {
        let (parts, body) = req.into_parts();
        let up = Arc::new(AtomicU64::new(0));
        let mut request = self.client.request(parts.method, url).headers(headers);
        if body.size_hint().exact() != Some(0) {
            let counter = up.clone();
            let stream = body.into_data_stream().inspect_ok(move |chunk| {
                counter.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            });
            request = request.body(reqwest::Body::wrap_stream(stream));
        }
        entry.decision = Decision::Allowed;
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => {
                entry.status = StatusCode::BAD_GATEWAY.as_u16();
                // Without the URL: it holds the upstream and the guest's query.
                entry.reason = Some(format!("upstream: {}", err.without_url()));
                entry.bytes_up = up.load(Ordering::Relaxed);
                self.finish(entry, started);
                return text(
                    StatusCode::BAD_GATEWAY,
                    "controlroom egress: upstream failed\n",
                );
            }
        };
        entry.status = response.status().as_u16();
        let mut builder = Response::builder().status(response.status().as_u16());
        if let Some(out) = builder.headers_mut() {
            *out = forwarded_headers(response.headers());
            if credentialed {
                for cookie in UPSTREAM_SESSIONS {
                    out.remove(*cookie);
                }
            }
        }
        let stream = response.bytes_stream().map_err(io::Error::other).boxed();
        let logged = Logged {
            inner: stream,
            done: Some(Done {
                egress: self.clone(),
                entry,
                started,
                up,
            }),
            down: 0,
        };
        builder
            .body(BodyExt::boxed_unsync(StreamBody::new(
                logged.map_ok(Frame::data),
            )))
            .unwrap_or_else(|_| text(StatusCode::BAD_GATEWAY, "bad upstream response"))
    }
}

/// Answers a connection over the cap with a 503 and closes it.
async fn refuse<S: AsyncRead + AsyncWrite + Unpin>(mut stream: S) {
    let body = "controlroom egress: too many connections\n";
    let response = format!(
        "HTTP/1.1 503 Service Unavailable\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// The destination `(host, port)`: the absolute-form URI's authority, else the Host header
/// (the guest's `127.0.0.1:80` listener receives origin-form requests to the route hosts).
fn destination(req: &Request<Incoming>) -> Option<(String, u16)> {
    let default_port = if req.method() == Method::CONNECT {
        443
    } else {
        80
    };
    let authority = match req.uri().authority() {
        Some(authority) => authority.clone(),
        None => req
            .headers()
            .get(hyper::header::HOST)?
            .to_str()
            .ok()?
            .parse::<Authority>()
            .ok()?,
    };
    let host = authority
        .host()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    Some((host, authority.port_u16().unwrap_or(default_port)))
}

/// The upstream URL: the route's base path, then the normalized path, then the query.
fn upstream_url(base: &reqwest::Url, path: &RoutePath, query: Option<&str>) -> reqwest::Url {
    let mut url = base.clone();
    url.set_path(&format!(
        "{}{}",
        base.path().trim_end_matches('/'),
        path.as_str()
    ));
    url.set_query(query);
    url
}

/// `headers` without hop-by-hop headers (the body is re-framed).
fn forwarded_headers(headers: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::with_capacity(headers.len());
    for (name, value) in headers {
        if !HOP_BY_HOP.contains(&name.as_str()) {
            out.append(name.clone(), value.clone());
        }
    }
    out
}

fn empty() -> ProxyBody {
    BodyExt::boxed_unsync(Full::new(Bytes::new()).map_err(|never| match never {}))
}

fn text(status: StatusCode, body: &str) -> Response<ProxyBody> {
    let mut response = Response::new(BodyExt::boxed_unsync(
        Full::new(Bytes::from(body.to_owned())).map_err(|never| match never {}),
    ));
    *response.status_mut() = status;
    response
}

/// What a routed response logs when its body ends (or the guest goes away).
struct Done {
    egress: Arc<Egress>,
    entry: Entry,
    started: Instant,
    up: Arc<AtomicU64>,
}

/// A response body stream that counts its bytes and logs the request when dropped.
struct Logged {
    inner: Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>>,
    done: Option<Done>,
    down: u64,
}

impl Stream for Logged {
    type Item = io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        let polled = self.inner.as_mut().poll_next(cx);
        if let Poll::Ready(Some(Ok(chunk))) = &polled {
            self.down += chunk.len() as u64;
        }
        polled
    }
}

impl Drop for Logged {
    fn drop(&mut self) {
        if let Some(mut done) = self.done.take() {
            done.entry.bytes_down = self.down;
            done.entry.bytes_up = done.up.load(Ordering::Relaxed);
            done.egress.finish(done.entry, done.started);
        }
    }
}

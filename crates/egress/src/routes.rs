//! File routes: virtual hosts declared in the agent's Nix file (forge, HTTP APIs, binary
//! caches), each optionally with a secret read from a file at start and again on SIGHUP.
//!
//! A secret that can't be read (missing, empty, not a valid header value) doesn't stop the
//! proxy: its route answers 503 with the credential-problem marker until a reload reads it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result, bail, ensure};
use controlroom_credentials::route::{Endpoint, RoutePath};
use hyper::Method;
use hyper::header::{HeaderName, HeaderValue};

use crate::config::RouteConfig;

/// A file route, ready to use.
#[derive(Debug)]
pub struct FileRoute {
    /// Its name.
    pub name: String,
    /// The virtual host.
    pub host: String,
    /// The upstream, possibly with a base path.
    pub upstream: reqwest::Url,
    methods: Option<Vec<Method>>,
    allow: Vec<Endpoint>,
    secret: Option<SecretSpec>,
}

#[derive(Debug)]
struct SecretSpec {
    file: PathBuf,
    header: HeaderName,
    format: String,
}

impl FileRoute {
    fn new(config: &RouteConfig) -> Result<Self> {
        let upstream = reqwest::Url::parse(&config.upstream).context("upstream")?;
        ensure!(
            matches!(upstream.scheme(), "http" | "https")
                && upstream.host().is_some()
                && upstream.username().is_empty()
                && upstream.password().is_none()
                && upstream.query().is_none()
                && upstream.fragment().is_none(),
            "upstream {:?}: expected http(s)://host[:port][/base]",
            config.upstream
        );
        let methods = config
            .methods
            .as_ref()
            .map(|methods| {
                methods
                    .iter()
                    .map(|m| Method::from_bytes(m.as_bytes()))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()
            .context("methods")?;
        let allow = config
            .allow
            .iter()
            .map(|rule| Endpoint::parse(rule))
            .collect::<Result<Vec<_>, _>>()?;
        let secret = match &config.secret {
            Some(secret) => Some(SecretSpec {
                file: secret.file.clone(),
                header: HeaderName::try_from(secret.header.as_str()).context("secret header")?,
                format: secret.format.clone(),
            }),
            None => None,
        };
        Ok(Self {
            name: config.name.clone(),
            host: config.host.clone(),
            upstream,
            methods,
            allow,
            secret,
        })
    }

    /// Why `method` on `path` may not use this route, if it may not.
    pub fn refusal(&self, method: &Method, path: &RoutePath) -> Option<&'static str> {
        if let Some(methods) = &self.methods
            && !methods.contains(method)
        {
            return Some("method not allowed on this route");
        }
        if !self.allow.is_empty()
            && !self
                .allow
                .iter()
                .any(|rule| rule.matches(method.as_str(), path))
        {
            return Some("path not allowed on this route");
        }
        None
    }
}

/// The header a route sets, or why it can't.
type Credential = Result<(HeaderName, HeaderValue), String>;

/// The agent's file routes and their current secrets.
pub struct FileRoutes {
    routes: Vec<Arc<FileRoute>>,
    /// By route name: the header to set, or why it can't be.
    secrets: RwLock<HashMap<String, Credential>>,
}

impl FileRoutes {
    /// Builds the routes and reads their secrets.
    pub fn new(configs: &[RouteConfig]) -> Result<Self> {
        let routes = configs
            .iter()
            .map(|config| {
                FileRoute::new(config)
                    .map(Arc::new)
                    .with_context(|| format!("route {:?}", config.name))
            })
            .collect::<Result<Vec<_>>>()?;
        let routes = Self {
            routes,
            secrets: RwLock::default(),
        };
        routes.reload();
        Ok(routes)
    }

    /// The route for `host`.
    pub fn find(&self, host: &str) -> Option<Arc<FileRoute>> {
        self.routes.iter().find(|route| route.host == host).cloned()
    }

    /// The header a route sets: `Ok(None)` without a secret, `Err` when its secret can't be
    /// read.
    pub fn credential(
        &self,
        route: &FileRoute,
    ) -> Result<Option<(HeaderName, HeaderValue)>, String> {
        if route.secret.is_none() {
            return Ok(None);
        }
        let secrets = self.secrets.read().unwrap_or_else(|e| e.into_inner());
        match secrets.get(&route.name) {
            Some(Ok(header)) => Ok(Some(header.clone())),
            Some(Err(err)) => Err(err.clone()),
            None => Err("the secret was never read".to_owned()),
        }
    }

    /// Reads every route's secret again, reporting each outcome on stderr (never a secret).
    pub fn reload(&self) {
        let mut loaded = HashMap::new();
        for route in &self.routes {
            let Some(spec) = &route.secret else { continue };
            let header = read_secret(spec).map(|value| (spec.header.clone(), value));
            match &header {
                Ok(_) => eprintln!("egress: route {}: secret loaded", route.name),
                Err(err) => eprintln!("egress: route {}: {err}", route.name),
            }
            loaded.insert(route.name.clone(), header.map_err(|e| format!("{e:#}")));
        }
        *self.secrets.write().unwrap_or_else(|e| e.into_inner()) = loaded;
    }
}

fn read_secret(spec: &SecretSpec) -> Result<HeaderValue> {
    let secret = std::fs::read_to_string(&spec.file)
        .with_context(|| format!("reading the secret {}", spec.file.display()))?;
    let secret = secret.trim();
    if secret.is_empty() {
        bail!("the secret {} is empty", spec.file.display());
    }
    header_value(&spec.format, secret)
}

/// `format` with `{}` replaced by `secret`, as a sensitive header value.
pub fn header_value(format: &str, secret: &str) -> Result<HeaderValue> {
    let mut value = HeaderValue::try_from(format.replacen("{}", secret, 1))
        .context("the secret is not a valid header value")?;
    value.set_sensitive(true);
    Ok(value)
}

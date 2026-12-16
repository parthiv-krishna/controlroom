//! Credential routes: where a provider's real credential may be sent. A route names the
//! provider's upstream origin, the requests allowed to carry the credential, and how it is
//! injected (the header and its value format).

use crate::names::{Domain, Name, NameError};

/// A provider's credential route.
#[derive(Debug, Clone)]
pub struct CredentialRoute {
    /// The pi provider id.
    pub provider: Name,
    /// The upstream origin.
    pub upstream: Upstream,
    /// Which requests may carry the credential. Mandatory and default-deny.
    pub allow: Vec<Endpoint>,
    /// Header to inject into (default `Authorization`).
    pub inject_header: Option<String>,
    /// Header value template (default `Bearer {}` for `Authorization`).
    pub credential_format: Option<String>,
    /// How long a fetched credential may be cached.
    pub cache_ttl_secs: u32,
}

/// An upstream origin: `https://host[:port]`, or HTTP or HTTPS to a loopback port (local mock
/// servers in tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    origin: String,
    host: Option<Domain>,
}

/// Why an upstream URL was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UpstreamError {
    /// Not an origin of the accepted forms.
    #[error("invalid upstream {0:?}: expected https://host[:port], or http(s)://127.0.0.1:port")]
    Malformed(String),
    /// The host is not a valid domain.
    #[error(transparent)]
    Host(#[from] NameError),
}

impl Upstream {
    /// Parses an origin.
    pub fn new(s: &str) -> Result<Self, UpstreamError> {
        let malformed = || UpstreamError::Malformed(s.to_owned());
        let loopback = |rest: &str| {
            rest.split_once(':').is_some_and(|(host, port)| {
                matches!(host, "127.0.0.1" | "localhost") && port.parse::<u16>().is_ok()
            })
        };
        if let Some(rest) = s.strip_prefix("https://") {
            if loopback(rest) {
                return Ok(Self {
                    origin: s.to_owned(),
                    host: None,
                });
            }
            let (host, port) = match rest.split_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (rest, None),
            };
            if port.is_some_and(|p| p.parse::<u16>().is_err()) {
                return Err(malformed());
            }
            let host = Domain::new(host)?;
            return Ok(Self {
                origin: s.to_ascii_lowercase(),
                host: Some(host),
            });
        }
        let rest = s.strip_prefix("http://").ok_or_else(malformed)?;
        if !loopback(rest) {
            return Err(malformed());
        }
        Ok(Self {
            origin: s.to_owned(),
            host: None,
        })
    }

    /// The origin string.
    pub fn as_str(&self) -> &str {
        &self.origin
    }

    /// The upstream's domain; `None` for loopback upstreams.
    pub fn domain(&self) -> Option<&Domain> {
        self.host.as_ref()
    }
}

/// One `METHOD path-glob` rule (`*` matches one segment, `**` any number).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// Uppercase HTTP method or `*`.
    pub method: String,
    /// Absolute path glob.
    pub path: String,
}

impl Endpoint {
    /// A rule for `method` on `path`.
    pub fn new(method: &str, path: &str) -> Self {
        Self {
            method: method.to_owned(),
            path: path.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstreams() {
        let u = Upstream::new("https://api.example.com").unwrap();
        assert_eq!(u.domain().unwrap().as_str(), "api.example.com");
        assert!(Upstream::new("https://api.example.com:8443").is_ok());
        let l = Upstream::new("http://127.0.0.1:8080").unwrap();
        assert!(l.domain().is_none());
        let tls = Upstream::new("https://localhost:8443").unwrap();
        assert!(tls.domain().is_none());
        for bad in [
            "http://api.example.com",
            "https://api.example.com/v1",
            "https://*.example.com",
            "ftp://x",
            "http://127.0.0.1",
            "https://localhost",
            "https://api.example.com:x",
        ] {
            assert!(Upstream::new(bad).is_err(), "{bad}");
        }
    }
}

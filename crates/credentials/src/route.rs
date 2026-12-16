//! Credential routes: where a provider's real credential may be sent. A route names the
//! provider's upstream origin, the requests allowed to carry the credential, and how it is
//! injected (the header and its value format).
//!
//! The allowed requests are `METHOD /path-glob` rules ([`Endpoint`]), default-deny, matched on
//! the request's normalized path ([`RoutePath`]): what is matched is what goes upstream.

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

/// Why a `METHOD /path-glob` rule was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid rule {0:?}: expected `METHOD /path-glob`")]
pub struct RuleError(String);

impl Endpoint {
    /// Parses `METHOD /path-glob` (e.g. `POST /v1/messages`, `GET /nar/**`).
    pub fn parse(rule: &str) -> Result<Self, RuleError> {
        match rule.trim().split_once(' ') {
            Some((method, path))
                if !method.is_empty()
                    && (method == "*" || method.bytes().all(|b| b.is_ascii_uppercase()))
                    && path.trim().starts_with('/') =>
            {
                Ok(Self::new(method, path.trim()))
            }
            _ => Err(RuleError(rule.to_owned())),
        }
    }

    /// Whether a request for `method` on `path` may carry the credential.
    pub fn matches(&self, method: &str, path: &RoutePath) -> bool {
        (self.method == "*" || self.method == method)
            && glob_matches(&glob_segments(&self.path), &path.segments)
    }
}

/// The path glob's segments (empty ones dropped, like a normalized path's).
fn glob_segments(glob: &str) -> Vec<&str> {
    glob.split('/').filter(|s| !s.is_empty()).collect()
}

/// `**` matches any number of segments, any other glob segment exactly one.
fn glob_matches(glob: &[&str], path: &[String]) -> bool {
    match glob.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| glob_matches(rest, &path[skip..])),
        Some((segment, rest)) => path.split_first().is_some_and(|(first, tail)| {
            segment_matches(segment, first) && glob_matches(rest, tail)
        }),
    }
}

/// `*` within a glob segment matches any run of characters, including none.
fn segment_matches(glob: &str, segment: &str) -> bool {
    match glob.split_once('*') {
        None => glob == segment,
        Some((prefix, rest)) => {
            let Some(mut remaining) = segment.strip_prefix(prefix) else {
                return false;
            };
            let mut parts = rest.split('*').peekable();
            while let Some(part) = parts.next() {
                if parts.peek().is_none() {
                    return remaining.len() >= part.len() && remaining.ends_with(part);
                }
                match remaining.find(part) {
                    Some(at) => remaining = &remaining[at + part.len()..],
                    None => return false,
                }
            }
            true
        }
    }
}

/// A request path, normalized for matching and forwarding: percent-decoded segments, with
/// `.` and empty segments dropped and `..` resolved. A path whose `..` would leave the root
/// (and so the upstream's base path) is refused, as is one with an encoded separator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePath {
    segments: Vec<String>,
    encoded: String,
}

/// Why a request path was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    /// Not an absolute path.
    #[error("the path is not absolute")]
    NotAbsolute,
    /// A segment decodes to a separator (`%2F`, `%5C`), a NUL, or isn't UTF-8.
    #[error("the path has an encoded separator or an undecodable segment")]
    Encoded,
    /// A `..` would leave the route's base.
    #[error("the path escapes the route's base")]
    Escapes,
}

impl RoutePath {
    /// Normalizes the path of a request (without its query).
    pub fn normalize(raw: &str) -> Result<Self, PathError> {
        let rest = raw.strip_prefix('/').ok_or(PathError::NotAbsolute)?;
        let mut segments: Vec<String> = Vec::new();
        let mut kept: Vec<&str> = Vec::new();
        for segment in rest.split('/') {
            let decoded = percent_encoding::percent_decode_str(segment)
                .decode_utf8()
                .map_err(|_| PathError::Encoded)?;
            if decoded.contains(['/', '\\', '\0']) {
                return Err(PathError::Encoded);
            }
            match decoded.as_ref() {
                "" | "." => {}
                ".." => {
                    segments.pop().ok_or(PathError::Escapes)?;
                    kept.pop();
                }
                _ => {
                    segments.push(decoded.into_owned());
                    kept.push(segment);
                }
            }
        }
        let mut encoded = format!("/{}", kept.join("/"));
        if raw.ends_with('/') && !kept.is_empty() {
            encoded.push('/');
        }
        Ok(Self { segments, encoded })
    }

    /// The normalized path as sent upstream (segments as the request encoded them).
    pub fn as_str(&self) -> &str {
        &self.encoded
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

    fn path(raw: &str) -> RoutePath {
        RoutePath::normalize(raw).unwrap()
    }

    fn allowed(rule: &str, method: &str, raw: &str) -> bool {
        Endpoint::parse(rule).unwrap().matches(method, &path(raw))
    }

    #[test]
    fn rules_parse() {
        assert_eq!(
            Endpoint::parse("POST /v1/messages").unwrap(),
            Endpoint::new("POST", "/v1/messages")
        );
        assert!(Endpoint::parse("* /**").is_ok());
        for bad in ["", "POST", "post /v1", "POST v1", "/v1"] {
            assert!(Endpoint::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rules_match_method_and_path() {
        assert!(allowed("POST /v1/messages", "POST", "/v1/messages"));
        assert!(!allowed("POST /v1/messages", "GET", "/v1/messages"));
        assert!(!allowed("POST /v1/messages", "POST", "/v1/messages/x"));
        assert!(allowed("* /v1/messages", "DELETE", "/v1/messages"));
        // `*` is one segment, or part of one; `**` any number.
        assert!(allowed(
            "POST /v1beta/models/*",
            "POST",
            "/v1beta/models/m:stream"
        ));
        assert!(!allowed(
            "POST /v1beta/models/*",
            "POST",
            "/v1beta/models/a/b"
        ));
        assert!(allowed("GET /*.narinfo", "GET", "/abc.narinfo"));
        assert!(!allowed("GET /*.narinfo", "GET", "/abc.narinfo.x"));
        assert!(allowed("GET /nar/**", "GET", "/nar/a/b.nar.xz"));
        assert!(allowed("GET /nar/**", "GET", "/nar"));
        assert!(allowed("GET /a/**/z", "GET", "/a/b/c/z"));
        assert!(!allowed("GET /a/**/z", "GET", "/a/b/c"));
        assert!(allowed("GET /a*c", "GET", "/abbc"));
        assert!(!allowed("GET /a*c", "GET", "/ab"));
    }

    #[test]
    fn paths_normalize() {
        assert_eq!(path("/").as_str(), "/");
        assert_eq!(path("/v1/models").as_str(), "/v1/models");
        assert_eq!(path("/v1/models/").as_str(), "/v1/models/");
        assert_eq!(path("//v1/./x/../models").as_str(), "/v1/models");
        // Encoded dot segments are dot segments.
        assert_eq!(path("/v1/%2e%2E/admin").as_str(), "/admin");
        assert_eq!(path("/v1/%2e/models").as_str(), "/v1/models");
        // Other escapes are kept as sent, and matched decoded.
        assert_eq!(path("/a%20b").as_str(), "/a%20b");
        assert!(allowed("GET /a b", "GET", "/a%20b"));
    }

    #[test]
    fn paths_cant_escape_or_hide_separators() {
        for (raw, error) in [
            ("/..", PathError::Escapes),
            ("/v1/../../etc", PathError::Escapes),
            ("/%2e%2e/x", PathError::Escapes),
            ("/v1/a%2Fb", PathError::Encoded),
            ("/v1/a%2f..%2fb", PathError::Encoded),
            ("/v1/a%5Cb", PathError::Encoded),
            ("/v1/a\\b", PathError::Encoded),
            ("/v1/%00", PathError::Encoded),
            ("/v1/%ff", PathError::Encoded),
            ("v1", PathError::NotAbsolute),
        ] {
            assert_eq!(RoutePath::normalize(raw), Err(error), "{raw}");
        }
        // A rule never sees what a `..` left behind.
        assert!(!allowed(
            "POST /v1/messages",
            "POST",
            "/v1/messages/../../admin"
        ));
    }
}

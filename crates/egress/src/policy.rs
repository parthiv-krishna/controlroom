//! Egress policies: which CONNECT destinations may leave, as a pluggable decision.
//!
//! Only the allowlist exists today. Other policies fit the same trait: open-with-log (allow
//! everything not in a denied network), or approval-on-first-use (an unknown host parks the
//! request while the controller asks the user, then extends the agent's allowlist).

use crate::config::PolicyConfig;

/// A policy's answer for one destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Let it through (subject to the denied networks).
    Allow,
    /// Refuse it, with the reason logged.
    Deny(String),
}

/// Decides on destinations that aren't reverse routes.
pub trait Policy: Send + Sync {
    /// The verdict for `host:port` (host lowercase, without brackets).
    fn check(&self, host: &str, port: u16) -> Verdict;
}

/// Builds the configured policy.
pub fn from_config(config: &PolicyConfig) -> Box<dyn Policy> {
    match config {
        PolicyConfig::Allowlist { hosts } => Box::new(Allowlist::new(hosts)),
    }
}

/// `host[:port]` patterns; port 443 when omitted, `*.` for subdomains (not the bare domain).
pub struct Allowlist {
    entries: Vec<(Pattern, u16)>,
}

enum Pattern {
    Exact(String),
    Suffix(String),
}

impl Allowlist {
    /// Parses the patterns (lowercased).
    pub fn new(patterns: &[String]) -> Self {
        let entries = patterns
            .iter()
            .map(|pattern| {
                let pattern = pattern.to_ascii_lowercase();
                let (host, port) = match pattern.rsplit_once(':') {
                    Some((host, port)) if port.parse::<u16>().is_ok() => {
                        (host.to_owned(), port.parse().unwrap_or(443))
                    }
                    _ => (pattern, 443),
                };
                let host = match host.strip_prefix("*.") {
                    Some(domain) => Pattern::Suffix(format!(".{domain}")),
                    None => Pattern::Exact(host),
                };
                (host, port)
            })
            .collect();
        Self { entries }
    }
}

impl Policy for Allowlist {
    fn check(&self, host: &str, port: u16) -> Verdict {
        let host = host.to_ascii_lowercase();
        let allowed = self.entries.iter().any(|(pattern, allowed_port)| {
            *allowed_port == port
                && match pattern {
                    Pattern::Exact(exact) => *exact == host,
                    Pattern::Suffix(suffix) => host.ends_with(suffix.as_str()),
                }
        });
        if allowed {
            Verdict::Allow
        } else {
            Verdict::Deny(format!("{host}:{port} is not on the allowlist"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(patterns: &[&str]) -> Allowlist {
        Allowlist::new(&patterns.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn exact_hosts_default_to_443() {
        let list = list(&["Example.com", "cache.example.com:80"]);
        assert_eq!(list.check("example.com", 443), Verdict::Allow);
        assert!(matches!(list.check("example.com", 80), Verdict::Deny(_)));
        assert_eq!(list.check("cache.example.com", 80), Verdict::Allow);
        assert!(matches!(
            list.check("other.example.com", 443),
            Verdict::Deny(_)
        ));
    }

    #[test]
    fn wildcards_match_subdomains_only() {
        let list = list(&["*.example.org"]);
        assert_eq!(list.check("a.b.example.org", 443), Verdict::Allow);
        assert!(matches!(list.check("example.org", 443), Verdict::Deny(_)));
        assert!(matches!(
            list.check("badexample.org", 443),
            Verdict::Deny(_)
        ));
    }
}

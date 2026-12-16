//! The credentials socket's messages (spec §11.2): how an agent's egress gets an account's
//! route and token from the accounts service.
//!
//! Line-JSON over a Unix socket: each request is one line, answered by one line, in order.
//! The service names the agent by the connection's peer uid (the agent's egress user, from the
//! manifest), never by anything in the request, and serves only the accounts that agent
//! declares.
//!
//! ```text
//! {"method":"route","account":"work"}
//!   → {"ok":{"upstream":"https://api.example.com","header":"authorization","format":"Bearer {}",
//!            "allow":["POST /v1/messages"],"cache_ttl_secs":60}}
//! {"method":"token","account":"work","valid_for_secs":360}
//!   → {"ok":{"token":"…","expires_at":1767225600000}}
//! any → {"error":{"kind":"signed_out","message":"…"}}
//! ```

use serde::{Deserialize, Serialize};

/// The longest line either side accepts.
pub const MAX_LINE: usize = 64 * 1024;

/// A request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum Request {
    /// The account's route: answered with an [`AccountRoute`].
    Route {
        /// The account's name (as `models.accounts` lists it).
        account: String,
    },
    /// The account's credential: answered with an [`AccountToken`].
    Token {
        /// The account's name.
        account: String,
        /// The token must stay valid at least this long (the caller's cache time plus a
        /// margin); a sign-in whose token expires sooner is refreshed first.
        valid_for_secs: u32,
    },
}

/// An answer: `{"ok": …}` or `{"error": …}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer<T> {
    /// The request's result.
    Ok(T),
    /// Why there is none.
    Error(Problem),
}

impl<T> From<Result<T, Problem>> for Answer<T> {
    fn from(result: Result<T, Problem>) -> Self {
        match result {
            Ok(value) => Answer::Ok(value),
            Err(problem) => Answer::Error(problem),
        }
    }
}

/// Where an account's credential may be sent, and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRoute {
    /// The upstream origin (`https://host[:port]`; see [`crate::route::Upstream`]).
    pub upstream: String,
    /// The header that carries the credential, e.g. `authorization` or `x-api-key`.
    pub header: String,
    /// The header's value, with `{}` standing for the token, e.g. `Bearer {}`.
    pub format: String,
    /// `METHOD /path-glob` rules (see [`crate::route::Endpoint::parse`]); default-deny.
    pub allow: Vec<String>,
    /// How long the route and a token may be cached.
    pub cache_ttl_secs: u32,
}

/// An account's credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountToken {
    /// The secret.
    pub token: String,
    /// When it expires (unix ms); absent for keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

/// Why the service can't answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    /// The kind of problem.
    pub kind: ProblemKind,
    /// A short explanation (never a secret).
    pub message: String,
}

/// The kinds of [`Problem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    /// No such account.
    UnknownAccount,
    /// The asking agent doesn't declare the account.
    NotDeclared,
    /// The account has no credential (signed out, no key).
    SignedOut,
    /// The account's sign-in can't be refreshed.
    RefreshFailed,
    /// The service can't answer now.
    Unavailable,
    /// A kind this build doesn't know.
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requests_are_tagged_by_method() {
        let route = Request::Route {
            account: "work".into(),
        };
        assert_eq!(
            serde_json::to_value(&route).unwrap(),
            json!({"method": "route", "account": "work"})
        );
        let token: Request = serde_json::from_value(
            json!({"method": "token", "account": "work", "valid_for_secs": 360}),
        )
        .unwrap();
        assert_eq!(
            token,
            Request::Token {
                account: "work".into(),
                valid_for_secs: 360
            }
        );
    }

    #[test]
    fn answers_are_ok_or_error() {
        let ok: Answer<AccountToken> =
            serde_json::from_value(json!({"ok": {"token": "t"}})).unwrap();
        assert_eq!(
            ok,
            Answer::Ok(AccountToken {
                token: "t".into(),
                expires_at: None
            })
        );
        let error: Answer<AccountRoute> =
            serde_json::from_value(json!({"error": {"kind": "something_new", "message": "m"}}))
                .unwrap();
        assert_eq!(
            error,
            Answer::Error(Problem {
                kind: ProblemKind::Unknown,
                message: "m".into()
            })
        );
    }
}

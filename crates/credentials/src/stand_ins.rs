//! What stands in for a real credential in an agent (spec §11.3, R9). The agent's pi holds one
//! per account; the egress replaces it with the real credential on the account's route. A
//! stand-in is never secret: it only makes pi take the code path the real credential would.
//!
//! - an API key: [`PLACEHOLDER`];
//! - an opaque token pi tells apart by a marker (an Anthropic subscription token or sign-in,
//!   `sk-ant-oat…`): the placeholder behind the real token's type prefix ([`stand_in`]);
//! - a sign-in whose token pi reads claims from (ChatGPT's account id): an unsigned JWT carrying
//!   only those claims and a far-future expiry, so pi never tries to refresh it
//!   ([`synthetic_access`]).

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value, json};

/// The value standing in for an API key.
pub const PLACEHOLDER: &str = "controlroom-placeholder";

/// `exp` of synthetic tokens: 2100-01-01T00:00:00Z in unix ms.
pub const FAR_FUTURE_MS: i64 = 4_102_444_800_000;

/// Markers of opaque tokens that pi reads: pi's Anthropic API sends a token as a subscription
/// (`Authorization: Bearer` and Claude Code headers) only when it contains `sk-ant-oat`, and as
/// an API key (`x-api-key`) otherwise. The stand-in keeps the real one's type prefix
/// (`sk-ant-oat01-`), which is no secret.
const OPAQUE_MARKERS: [&str; 1] = ["sk-ant-oat"];

/// What stands in for an OAuth access token: for an opaque token pi tells apart by a marker, the
/// placeholder behind its type prefix (as [`stand_in`]); otherwise an unsigned JWT carrying only
/// the `claims` copied from the real token (e.g. an account id pi reads from it) and a
/// far-future expiry.
pub fn synthetic_access(access: &str, claims: &[String]) -> String {
    if let Some(marked) = marked_placeholder(access) {
        return marked;
    }
    let mut payload = Map::new();
    if let Some(real) = jwt_payload(access) {
        for claim in claims {
            if let Some(v) = real.get(claim) {
                payload.insert(claim.clone(), v.clone());
            }
        }
    }
    payload.insert("exp".into(), json!(FAR_FUTURE_MS / 1000));
    unsigned_jwt(&payload)
}

/// What stands in for a key or pasted token `credential`: [`PLACEHOLDER`], behind the type
/// prefix of a token pi tells apart by a marker (e.g. a pasted Anthropic subscription token), so
/// pi takes the same code path as with the real one.
pub fn stand_in(credential: &str) -> String {
    marked_placeholder(credential).unwrap_or_else(|| PLACEHOLDER.to_owned())
}

/// For an opaque token with one of [`OPAQUE_MARKERS`], the placeholder behind its type prefix
/// (the dash-separated segments up to the one holding the marker).
fn marked_placeholder(token: &str) -> Option<String> {
    let marker = OPAQUE_MARKERS.iter().find(|m| token.starts_with(*m))?;
    let segments = marker.matches('-').count() + 1;
    // The prefix and at least one more segment (the token proper).
    let mut parts: Vec<&str> = token.splitn(segments + 1, '-').collect();
    if parts.len() <= segments {
        return None;
    }
    parts.truncate(segments);
    Some(format!("{}-{PLACEHOLDER}", parts.join("-")))
}

/// Decodes the payload of a JWT without verifying it.
pub fn jwt_payload(token: &str) -> Option<Map<String, Value>> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    match serde_json::from_slice(&bytes).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// An `alg: none` JWT with an empty signature.
pub fn unsigned_jwt(payload: &Map<String, Value>) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
    let body = URL_SAFE_NO_PAD
        .encode(serde_json::to_vec(payload).expect("JSON map serialization cannot fail"));
    format!("{header}.{body}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn real_jwt(payload: Value) -> String {
        let p = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap());
        format!("eyJhbGciOiJSUzI1NiJ9.{p}.c2lnbmF0dXJl")
    }

    #[test]
    fn a_jwt_keeps_only_the_listed_claims() {
        let access = real_jwt(json!({
            "https://example.com/auth": {"account_id": "acct-42"},
            "email": "alice@example.com",
            "exp": 1
        }));
        let fake = synthetic_access(&access, &["https://example.com/auth".to_owned()]);
        assert!(fake.ends_with('.'), "unsigned: empty signature");
        assert_eq!(
            Value::Object(jwt_payload(&fake).unwrap()),
            json!({"https://example.com/auth": {"account_id": "acct-42"}, "exp": FAR_FUTURE_MS / 1000})
        );
        assert!(!fake.contains("alice"));
        // An opaque token: a claimless JWT.
        let opaque = synthetic_access("opaque", &["sub".to_owned()]);
        assert_eq!(
            Value::Object(jwt_payload(&opaque).unwrap()),
            json!({"exp": FAR_FUTURE_MS / 1000})
        );
    }

    #[test]
    fn marked_opaque_tokens_keep_their_type_prefix() {
        assert_eq!(
            synthetic_access("sk-ant-oat01-real-secret", &[]),
            format!("sk-ant-oat01-{PLACEHOLDER}")
        );
        assert_eq!(marked_placeholder("sk-ant-oat"), None);
        assert_eq!(marked_placeholder("opaque"), None);
        assert_eq!(
            stand_in("sk-ant-oat01-test-secret"),
            format!("sk-ant-oat01-{PLACEHOLDER}")
        );
        assert_eq!(stand_in("sk-ant-api03-test-secret"), PLACEHOLDER);
    }
}

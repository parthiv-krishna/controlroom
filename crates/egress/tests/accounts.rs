//! Account routes: `<account>.models.internal` gets its route and token from the credentials
//! socket (cached), refuses undeclared accounts and paths outside the route's rules, and marks
//! a credential it can't produce.

mod common;

use std::path::Path;
use std::time::Duration;

use common::{FakeAccounts, MockHttpApi, PLACEHOLDER, Seen, log_entries, request, start};
use serde_json::{Value, json};

const TOKEN: &str = "account-token-value";

/// A proxy whose agent declares `work`, `expired` and `gone`; the accounts service knows
/// `work` (an `x-api-key` account on the mock upstream) and `expired` (signed out).
async fn setup() -> (MockHttpApi, FakeAccounts, common::Proxy) {
    setup_with(FakeAccounts::start).await
}

/// [`setup`], with the accounts service `start`ed as given.
async fn setup_with(
    start_accounts: fn(&Path, Value) -> FakeAccounts,
) -> (MockHttpApi, FakeAccounts, common::Proxy) {
    let upstream = MockHttpApi::start().await;
    let dir = tempfile::tempdir().unwrap();
    let accounts = start_accounts(
        dir.path(),
        json!({
            "work": {
                "route": {"ok": {"upstream": format!("http://127.0.0.1:{}", upstream.port),
                    "header": "x-api-key", "format": "{}",
                    "allow": ["POST /v1/messages", "GET /v1/models"], "cache_ttl_secs": 60}},
                "token": {"ok": {"token": TOKEN}}
            },
            "expired": {
                "route": {"ok": {"upstream": format!("http://127.0.0.1:{}", upstream.port),
                    "header": "authorization", "format": "Bearer {}",
                    "allow": ["GET /v1/models"], "cache_ttl_secs": 60}},
                "token": {"error": {"kind": "signed_out", "message": "sign in again"}}
            }
        }),
    );
    let socket = accounts.socket.clone();
    let proxy = start(dir, |dir| {
        common::config(
            dir,
            upstream.port,
            json!({"accounts": {"socket": socket, "names": ["work", "expired", "gone"]}}),
        )
    })
    .await;
    (upstream, accounts, proxy)
}

fn methods(requests: &[Value]) -> Vec<String> {
    requests
        .iter()
        .map(|r| {
            format!(
                "{} {}",
                r["method"].as_str().unwrap(),
                r["account"].as_str().unwrap()
            )
        })
        .collect()
}

#[tokio::test]
async fn accounts_get_their_route_and_token_from_the_socket_cached() {
    let (upstream, accounts, proxy) = setup().await;
    for _ in 0..2 {
        let response = request(
            &proxy.socket,
            &format!(
                "POST http://work.models.internal/v1/messages HTTP/1.1\r\nHost: work.models.internal\r\nAuthorization: Bearer {PLACEHOLDER}\r\nX-Api-Key: {PLACEHOLDER}"
            ),
            "{}",
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    }
    let seen = Seen {
        uri: "/v1/messages".to_owned(),
        authorization: None,
        api_key: Some(TOKEN.to_owned()),
    };
    assert_eq!(upstream.seen(), vec![seen.clone(), seen]);
    // One route and one token, then the cache.
    assert_eq!(methods(&accounts.requests()), ["route work", "token work"]);
    assert_eq!(accounts.requests()[1]["valid_for_secs"], 360);
    let entries = log_entries(&proxy.log, 2).await;
    assert_eq!(entries[0]["route"], "account:work");
    assert_eq!(entries[0]["host"], "work.models.internal");
    assert_eq!(entries[0]["decision"], "allowed");
    assert!(!std::fs::read_to_string(&proxy.log).unwrap().contains(TOKEN));
}

#[tokio::test]
async fn undeclared_accounts_and_other_paths_are_refused() {
    let (upstream, accounts, proxy) = setup().await;
    let response = request(
        &proxy.socket,
        "GET /v1/models HTTP/1.1\r\nHost: other.models.internal",
        "",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    assert!(
        response.contains("account other is not declared"),
        "{response}"
    );
    // Also through a tunnel.
    let (_, head) = common::connect(&proxy.socket, "other.models.internal:80").await;
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
    assert!(accounts.requests().is_empty());

    let response = request(
        &proxy.socket,
        "GET /v1/organizations HTTP/1.1\r\nHost: work.models.internal",
        "",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    // The route was needed to decide; the token wasn't.
    assert_eq!(methods(&accounts.requests()), ["route work"]);
    assert!(upstream.seen().is_empty());
    let entries = log_entries(&proxy.log, 3).await;
    assert!(
        entries.iter().all(|e| e["decision"] == "denied"),
        "{entries:?}"
    );
}

#[tokio::test]
async fn a_credential_that_cant_be_produced_is_a_marked_503() {
    let (upstream, _accounts, proxy) = setup().await;
    // Signed out, and unknown to the accounts service.
    for account in ["expired", "gone"] {
        let response = request(
            &proxy.socket,
            &format!("GET /v1/models HTTP/1.1\r\nHost: {account}.models.internal"),
            "",
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 503"), "{response}");
        assert!(
            response
                .to_ascii_lowercase()
                .contains(&format!("x-controlroom-credential-problem: {account}\r\n")),
            "{response}"
        );
        // The body names the account and the reason, for the agent's runtime.
        assert!(
            response.contains(&format!(
                "controlroom egress: no credential for {account}: "
            )),
            "{response}"
        );
    }
    assert!(upstream.seen().is_empty());
    let entries = log_entries(&proxy.log, 2).await;
    assert!(
        entries[0]["reason"]
            .as_str()
            .unwrap()
            .contains("sign in again"),
        "{entries:?}"
    );
}

#[tokio::test]
async fn an_unreachable_accounts_service_is_a_marked_503() {
    let upstream = MockHttpApi::start().await;
    let proxy = common::proxy(
        upstream.port,
        json!({"accounts": {"socket": "/nonexistent/credentials.sock", "names": ["work"]}}),
    )
    .await;
    let response = request(
        &proxy.socket,
        "GET /v1/models HTTP/1.1\r\nHost: work.models.internal",
        "",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 503"), "{response}");
    assert!(
        response
            .to_ascii_lowercase()
            .contains("x-controlroom-credential-problem: work\r\n"),
        "{response}"
    );
    let entries = log_entries(&proxy.log, 1).await;
    assert!(
        entries[0]["reason"]
            .as_str()
            .unwrap()
            .contains("unreachable"),
        "{entries:?}"
    );
}

#[tokio::test]
async fn error_answers_are_reused_for_a_few_seconds() {
    let (_upstream, accounts, proxy) = setup().await;
    for _ in 0..3 {
        for account in ["expired", "gone"] {
            let response = request(
                &proxy.socket,
                &format!("GET /v1/models HTTP/1.1\r\nHost: {account}.models.internal"),
                "",
            )
            .await;
            assert!(response.starts_with("HTTP/1.1 503"), "{response}");
        }
    }
    // Signed out: the route, then one token call; unknown: one route call.
    assert_eq!(
        methods(&accounts.requests()),
        ["route expired", "token expired", "route gone"]
    );
    let entries = log_entries(&proxy.log, 6).await;
    for pair in entries.chunks(2) {
        assert!(
            pair[0]["reason"]
                .as_str()
                .unwrap()
                .contains("sign in again")
        );
        assert!(
            pair[1]["reason"]
                .as_str()
                .unwrap()
                .contains("no such account")
        );
    }
}

#[tokio::test]
async fn concurrent_misses_of_an_account_share_one_call() {
    let (upstream, accounts, proxy) = setup_with(FakeAccounts::start_held).await;
    let guests: Vec<_> = (0..8)
        .map(|_| {
            let socket = proxy.socket.clone();
            tokio::spawn(async move {
                request(
                    &socket,
                    "POST http://work.models.internal/v1/messages HTTP/1.1\r\nHost: work.models.internal",
                    "{}",
                )
                .await
            })
        })
        .collect();
    // The first call is held; the others queue behind it (the pause only gives them time to
    // arrive: they share the call's answer whenever they do).
    accounts.requests_at_least(1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    accounts.release();
    for guest in guests {
        let response = guest.await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    }
    assert_eq!(methods(&accounts.requests()), ["route work", "token work"]);
    assert_eq!(upstream.seen().len(), 8);
}

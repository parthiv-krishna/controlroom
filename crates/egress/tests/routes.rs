//! File routes: the guest's credentials are replaced by the route's secret, only allowed
//! methods and (normalized) paths go out, a missing secret is a marked 503, and a reload picks
//! up a new secret.

mod common;

use std::time::Duration;

use common::{MockHttpApi, PLACEHOLDER, SECRET, Seen, connect, log_entries, proxy, request};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn forge_seen(uri: &str) -> Seen {
    Seen {
        uri: uri.to_owned(),
        authorization: Some(format!("token {SECRET}")),
        api_key: None,
    }
}

#[tokio::test]
async fn routes_replace_the_guests_credentials() {
    let upstream = MockHttpApi::start().await;
    let proxy = proxy(upstream.port, json!({})).await;

    // Origin-form with a Host header (the guest's 127.0.0.1:80 listener), with both of the
    // guest's credential headers.
    let response = request(
        &proxy.socket,
        &format!(
            "POST /api/v1/repos/demo/pulls?draft=1 HTTP/1.1\r\nHost: forge.internal\r\nAuthorization: Bearer {PLACEHOLDER}\r\nX-Api-Key: {PLACEHOLDER}"
        ),
        "hello",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.ends_with("upstream got 5 bytes"), "{response}");
    // Absolute-form (the guest's http_proxy).
    let response = request(
        &proxy.socket,
        "GET http://forge.internal/api/v1/user HTTP/1.1\r\nHost: forge.internal",
        "",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");

    assert_eq!(
        upstream.seen(),
        vec![
            forge_seen("/base/api/v1/repos/demo/pulls?draft=1"),
            forge_seen("/base/api/v1/user"),
        ]
    );

    let entries = log_entries(&proxy.log, 2).await;
    assert_eq!(entries[0]["kind"], "route");
    assert_eq!(entries[0]["route"], "forge");
    assert_eq!(entries[0]["agent"], "agent-alpha");
    assert_eq!(entries[0]["method"], "POST");
    assert_eq!(entries[0]["host"], "forge.internal");
    assert_eq!(entries[0]["port"], 80);
    // The path without its query.
    assert_eq!(entries[0]["path"], "/api/v1/repos/demo/pulls");
    assert_eq!(entries[0]["status"], 200);
    assert_eq!(entries[0]["decision"], "allowed");
    assert_eq!(entries[0]["bytes_up"], 5);
    assert_eq!(entries[0]["bytes_down"], "upstream got 5 bytes".len());
    assert!(entries[0]["duration_ms"].is_u64());
    let log = std::fs::read_to_string(&proxy.log).unwrap();
    assert!(!log.contains(SECRET) && !log.contains("draft"), "{log}");
}

#[tokio::test]
async fn uncredentialed_routes_pass_the_guests_headers() {
    let upstream = MockHttpApi::start().await;
    let proxy = proxy(upstream.port, json!({})).await;
    let response = request(
        &proxy.socket,
        "GET /status HTTP/1.1\r\nHost: api.internal\r\nAuthorization: Bearer guest-own",
        "",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(
        upstream.seen()[0].authorization.as_deref(),
        Some("Bearer guest-own")
    );
}

#[tokio::test]
async fn tunnels_to_a_routes_host_are_served_as_routes_one_level_deep() {
    // Node's env proxy tunnels http:// URLs too.
    let upstream = MockHttpApi::start().await;
    let proxy = proxy(upstream.port, json!({})).await;
    let (mut stream, head) = connect(&proxy.socket, "forge.internal:80").await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    stream
        .write_all(
            b"GET /api/v1/user HTTP/1.1\r\nHost: forge.internal\r\nAuthorization: Bearer x\r\n\r\n",
        )
        .await
        .unwrap();
    let mut response = vec![0; 1024];
    let n = stream.read(&mut response).await.unwrap();
    let response = String::from_utf8_lossy(&response[..n]).to_string();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(upstream.seen(), vec![forge_seen("/base/api/v1/user")]);

    // No tunnel inside the tunnel, to anywhere.
    for target in ["forge.internal:80", "example.com:443"] {
        stream
            .write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut response = vec![0; 1024];
        let n = stream.read(&mut response).await.unwrap();
        let response = String::from_utf8_lossy(&response[..n]).to_string();
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    }
    let entries = log_entries(&proxy.log, 3).await;
    assert_eq!(entries[0]["kind"], "route");
    assert_eq!(entries[0]["path"], "/api/v1/user");
    assert!(entries[1..].iter().all(|e| e["kind"] == "connect"
        && e["reason"] == "a tunnel inside a tunnel is refused"));
}

#[tokio::test]
async fn methods_and_path_rules_are_default_deny() {
    let upstream = MockHttpApi::start().await;
    let proxy = proxy(upstream.port, json!({})).await;
    let refused = [
        // Read-only route.
        (
            "POST /push HTTP/1.1\r\nHost: api.internal",
            "method not allowed",
        ),
        // Not in the forge's rules.
        (
            "GET /api/v2/user HTTP/1.1\r\nHost: forge.internal",
            "path not allowed",
        ),
        (
            "DELETE /api/v1/user HTTP/1.1\r\nHost: forge.internal",
            "path not allowed",
        ),
        (
            "POST /api/v1/repos/a/b/pulls HTTP/1.1\r\nHost: forge.internal",
            "path not allowed",
        ),
        // A `..` that stays inside the base but leaves the rules.
        (
            "GET /api/v1/../../admin HTTP/1.1\r\nHost: forge.internal",
            "path not allowed",
        ),
        (
            "GET /api/v1/%2e%2e/%2E%2E/admin HTTP/1.1\r\nHost: forge.internal",
            "path not allowed",
        ),
        // A `..` that would leave the base, plainly or encoded.
        (
            "GET /api/v1/../../../etc HTTP/1.1\r\nHost: forge.internal",
            "escapes",
        ),
        (
            "GET /%2e%2e/etc HTTP/1.1\r\nHost: forge.internal",
            "escapes",
        ),
        // Encoded separators.
        (
            "GET /api/v1/..%2f..%2fadmin HTTP/1.1\r\nHost: forge.internal",
            "encoded separator",
        ),
        (
            "GET /api/v1/a%5c..%5cb HTTP/1.1\r\nHost: forge.internal",
            "encoded separator",
        ),
    ];
    for (head, reason) in refused {
        let response = request(&proxy.socket, head, "").await;
        assert!(
            response.starts_with("HTTP/1.1 403") || response.starts_with("HTTP/1.1 400"),
            "{head}: {response}"
        );
        assert!(response.contains(reason), "{head}: {response}");
    }
    assert!(upstream.seen().is_empty(), "{:?}", upstream.seen());
    let entries = log_entries(&proxy.log, refused.len()).await;
    assert!(
        entries
            .iter()
            .all(|e| e["decision"] == "denied" && e["kind"] == "route")
    );

    // What goes out is the normalized path, matched as such.
    let response = request(
        &proxy.socket,
        "GET //api/./v1/x/../user HTTP/1.1\r\nHost: forge.internal",
        "",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(upstream.seen(), vec![forge_seen("/base/api/v1/user")]);
}

#[tokio::test]
async fn a_missing_secret_is_a_marked_503_until_a_reload_reads_it() {
    let upstream = MockHttpApi::start().await;
    let proxy = proxy(upstream.port, json!({})).await;
    let user = "GET /api/v1/user HTTP/1.1\r\nHost: forge.internal";

    for broken in [None, Some("  \n")] {
        match broken {
            None => std::fs::remove_file(&proxy.secret).unwrap(),
            Some(empty) => std::fs::write(&proxy.secret, empty).unwrap(),
        }
        proxy.egress.reload_secrets();
        let response = request(&proxy.socket, user, "").await;
        assert!(response.starts_with("HTTP/1.1 503"), "{response}");
        assert!(
            response
                .to_ascii_lowercase()
                .contains("x-controlroom-credential-problem: forge\r\n"),
            "{response}"
        );
        assert!(
            response.ends_with("no credential for forge\n"),
            "{response}"
        );
    }
    assert!(upstream.seen().is_empty());

    std::fs::write(&proxy.secret, "rotated-secret\n").unwrap();
    proxy.egress.reload_secrets();
    let response = request(&proxy.socket, user, "").await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(
        upstream.seen()[0].authorization.as_deref(),
        Some("token rotated-secret")
    );
    let entries = log_entries(&proxy.log, 3).await;
    assert_eq!(entries[0]["status"], 503);
    assert!(
        entries[0]["reason"]
            .as_str()
            .unwrap()
            .starts_with("credential problem:")
    );
}

#[tokio::test]
async fn the_binary_reads_its_secrets_again_on_sighup() {
    let upstream = MockHttpApi::start().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("log")).unwrap();
    let config = dir.path().join("egress.json");
    std::fs::write(
        &config,
        common::config(dir.path(), upstream.port, json!({})).to_string(),
    )
    .unwrap();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_controlroom-egress"))
        .arg("--config")
        .arg(&config)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let socket = dir.path().join("vsock.sock_3128");
    let user = "GET /api/v1/user HTTP/1.1\r\nHost: forge.internal";
    let until = |expected: &'static str| {
        let socket = socket.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if socket.exists() {
                        let response = request(&socket, user, "").await;
                        if response.starts_with(expected) {
                            return response;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("no {expected}"))
        }
    };
    // Started without its secret: a marked 503.
    until("HTTP/1.1 503").await;
    std::fs::write(dir.path().join("forge-token"), format!("{SECRET}\n")).unwrap();
    let pid = rustix::process::Pid::from_raw(child.id().unwrap() as i32).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::HUP).unwrap();
    until("HTTP/1.1 200").await;
    assert_eq!(upstream.seen(), vec![forge_seen("/base/api/v1/user")]);
    child.kill().await.unwrap();
}

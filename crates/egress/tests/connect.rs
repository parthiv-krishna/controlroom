//! CONNECT follows the allowlist and the denied networks (checked on the resolved addresses);
//! everything that isn't a route or an allowed tunnel is refused and logged.

mod common;

use common::{MockHttpApi, connect, echo, log_entries, proxy, request};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn connect_follows_the_allowlist_and_the_denied_networks() {
    let echo_port = echo().await;
    // Loopback is opened for this proxy so that the echo server can stand in for a site.
    let open = proxy(
        1,
        json!({"policy": {"kind": "allowlist", "hosts": [format!("localhost:{echo_port}")]},
               "deny_networks": ["10.0.0.0/8"]}),
    )
    .await;
    let (mut stream, head) = connect(&open.socket, &format!("localhost:{echo_port}")).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    stream.write_all(b"ping").await.unwrap();
    let mut pong = [0; 4];
    stream.read_exact(&mut pong).await.unwrap();
    assert_eq!(&pong, b"ping");
    drop(stream);
    let entries = log_entries(&open.log, 1).await;
    assert_eq!(entries[0]["kind"], "connect");
    assert_eq!(entries[0]["method"], "CONNECT");
    assert_eq!(entries[0]["decision"], "allowed");
    assert_eq!(entries[0]["status"], 200);
    assert_eq!(entries[0]["bytes_up"], 4);
    assert_eq!(entries[0]["bytes_down"], 4);
    assert!(entries[0].get("path").is_none());

    // The same allowlist with the default denied networks: `localhost` resolves to loopback,
    // so it stays closed, by name and by address.
    let guarded = proxy(
        1,
        json!({"policy": {"kind": "allowlist",
            "hosts": [format!("localhost:{echo_port}"), format!("127.0.0.1:{echo_port}")]}}),
    )
    .await;
    for target in [
        format!("localhost:{echo_port}"),
        format!("127.0.0.1:{echo_port}"),
    ] {
        let response = request(
            &guarded.socket,
            &format!("CONNECT {target} HTTP/1.1\r\nHost: {target}"),
            "",
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    }
    let entries = log_entries(&guarded.log, 2).await;
    for entry in entries {
        assert_eq!(entry["decision"], "denied");
        assert!(
            entry["reason"]
                .as_str()
                .unwrap()
                .contains("resolves only to denied networks"),
            "{entry}"
        );
    }
}

#[tokio::test]
async fn everything_else_is_refused_and_logged() {
    let upstream = MockHttpApi::start().await;
    let port = upstream.port;
    let proxy = proxy(
        port,
        json!({"policy": {"kind": "allowlist", "hosts": ["allowed.example.com"]}}),
    )
    .await;
    let cases = [
        // Not on the allowlist.
        "CONNECT blocked.example.com:443 HTTP/1.1\r\nHost: blocked.example.com:443".to_owned(),
        // Allowlisted for 443 only.
        "CONNECT allowed.example.com:22 HTTP/1.1\r\nHost: allowed.example.com:22".to_owned(),
        // Cleartext to anything but a route.
        "GET http://allowed.example.com/ HTTP/1.1\r\nHost: allowed.example.com".to_owned(),
        // A route's host on another port than 80 (no TLS interception).
        "CONNECT forge.internal:443 HTTP/1.1\r\nHost: forge.internal:443".to_owned(),
        "GET http://forge.internal:8080/api/v1/user HTTP/1.1\r\nHost: forge.internal:8080"
            .to_owned(),
        // A host service by address.
        format!("GET http://127.0.0.1:{port}/ HTTP/1.1\r\nHost: 127.0.0.1:{port}"),
        format!("CONNECT 127.0.0.1:{port} HTTP/1.1\r\nHost: 127.0.0.1:{port}"),
    ];
    for head in &cases {
        let response = request(&proxy.socket, head, "").await;
        assert!(response.starts_with("HTTP/1.1 403"), "{head}: {response}");
    }
    assert!(upstream.seen().is_empty());
    let entries = log_entries(&proxy.log, cases.len()).await;
    assert!(entries.iter().all(|e| e["decision"] == "denied"));
    assert_eq!(entries[0]["host"], "blocked.example.com");
    assert_eq!(entries[0]["port"], 443);
    assert_eq!(entries[0]["status"], 403);
    assert!(
        entries[0]["reason"]
            .as_str()
            .unwrap()
            .contains("not on the allowlist")
    );
    assert_eq!(entries[2]["kind"], "http");
}

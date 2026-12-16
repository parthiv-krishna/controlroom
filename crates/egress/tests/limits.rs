//! Caps on connections and tunnels, idle and total timeouts, the log's rotation and its
//! rate-limited denials.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{MockHttpApi, connect, echo, log_entries, proxy, read_log, request};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

/// Reads until the proxy closes the stream (bounded), returning what came.
async fn until_closed(stream: &mut UnixStream) -> Vec<u8> {
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut rest))
        .await
        .expect("the proxy closes the stream")
        .unwrap();
    rest
}

#[tokio::test]
async fn connections_over_the_cap_get_a_503() {
    let upstream = MockHttpApi::start().await;
    let proxy = proxy(upstream.port, json!({"limits": {"max_connections": 1}})).await;
    // One connection, kept open (keep-alive, after a request so it is surely being served).
    let mut held = UnixStream::connect(&proxy.socket).await.unwrap();
    held.write_all(b"GET /a HTTP/1.1\r\nHost: api.internal\r\n\r\n")
        .await
        .unwrap();
    let mut answer = vec![0; 1024];
    let n = held.read(&mut answer).await.unwrap();
    assert!(answer[..n].starts_with(b"HTTP/1.1 200"));

    let mut refused = UnixStream::connect(&proxy.socket).await.unwrap();
    let response = String::from_utf8(until_closed(&mut refused).await).unwrap();
    assert!(response.starts_with("HTTP/1.1 503"), "{response}");
    assert!(response.ends_with("too many connections\n"), "{response}");

    // Once the first one goes, the next is served.
    drop(held);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let response =
                request(&proxy.socket, "GET /b HTTP/1.1\r\nHost: api.internal", "").await;
            if response.starts_with("HTTP/1.1 200") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tunnels_over_the_cap_get_a_503() {
    let echo_port = echo().await;
    let proxy = proxy(
        1,
        json!({"policy": {"kind": "allowlist", "hosts": [format!("localhost:{echo_port}")]},
               "deny_networks": [], "limits": {"max_tunnels": 1}}),
    )
    .await;
    let target = format!("localhost:{echo_port}");
    let (_open, head) = connect(&proxy.socket, &target).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    let (_, head) = connect(&proxy.socket, &target).await;
    assert!(head.starts_with("HTTP/1.1 503"), "{head}");
    // A tunnel to the routes counts too.
    let (_, head) = connect(&proxy.socket, "api.internal:80").await;
    assert!(head.starts_with("HTTP/1.1 503"), "{head}");
    let entries = log_entries(&proxy.log, 2).await;
    assert!(
        entries
            .iter()
            .all(|e| e["reason"] == "too many tunnels" && e["status"] == 503)
    );
}

#[tokio::test]
async fn idle_and_overlong_tunnels_are_closed() {
    let echo_port = echo().await;
    for (limits, reason) in [
        (json!({"idle_timeout_secs": 1}), "closed: idle"),
        (
            json!({"idle_timeout_secs": 60, "max_duration_secs": 1}),
            "closed: too long",
        ),
    ] {
        let proxy = proxy(
            1,
            json!({"policy": {"kind": "allowlist", "hosts": [format!("localhost:{echo_port}")]},
                   "deny_networks": [], "limits": limits}),
        )
        .await;
        let (mut tunnel, head) = connect(&proxy.socket, &format!("localhost:{echo_port}")).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        tunnel.write_all(b"ping").await.unwrap();
        assert_eq!(until_closed(&mut tunnel).await, b"ping");
        let entries = log_entries(&proxy.log, 1).await;
        assert_eq!(entries[0]["reason"], reason);
        assert_eq!(entries[0]["bytes_up"], 4);
    }
}

#[tokio::test]
async fn idle_connections_are_closed() {
    let proxy = proxy(1, json!({"limits": {"idle_timeout_secs": 1}})).await;
    let mut idle = UnixStream::connect(&proxy.socket).await.unwrap();
    assert!(until_closed(&mut idle).await.is_empty());
}

fn numbered(log: &Path, n: u32) -> PathBuf {
    PathBuf::from(format!("{}.{n}", log.display()))
}

#[tokio::test]
async fn the_log_rotates_by_size() {
    let upstream = MockHttpApi::start().await;
    let proxy = common::start(tempfile::tempdir().unwrap(), |dir| {
        common::config(
            dir,
            upstream.port,
            json!({"log": {"path": dir.join("log/egress.jsonl"), "max_bytes": 1000, "keep": 2}}),
        )
    })
    .await;
    for i in 0..30 {
        let response = request(
            &proxy.socket,
            &format!("GET /{i} HTTP/1.1\r\nHost: api.internal"),
            "",
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    }
    tokio::time::timeout(Duration::from_secs(10), async {
        while !read_log(&proxy.log).iter().any(|e| e["path"] == "/29") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let files = [
        proxy.log.clone(),
        numbered(&proxy.log, 1),
        numbered(&proxy.log, 2),
    ];
    for file in &files {
        let size = std::fs::metadata(file).unwrap().len();
        assert!(size > 0 && size <= 1000, "{}: {size}", file.display());
    }
    assert!(!numbered(&proxy.log, 3).exists());
    // Oldest first: .2, .1, then the current file, in request order.
    let paths: Vec<u32> = files
        .iter()
        .rev()
        .flat_map(|file| read_log(file))
        .map(|e| e["path"].as_str().unwrap()[1..].parse().unwrap())
        .collect();
    assert_eq!(paths.last(), Some(&29));
    assert!(paths.windows(2).all(|w| w[1] == w[0] + 1), "{paths:?}");
    assert!(paths.len() < 30, "{paths:?}");
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&proxy.log).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o640);
}

#[tokio::test]
async fn denied_requests_are_rate_limited_and_counted() {
    let proxy = proxy(
        1,
        json!({"limits": {"denied_log_lines": 3, "denied_log_window_secs": 1}}),
    )
    .await;
    for _ in 0..10 {
        let response = request(
            &proxy.socket,
            "CONNECT blocked.example.com:443 HTTP/1.1\r\nHost: blocked.example.com:443",
            "",
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    }
    // At most three lines a window; the rest are counted once the window ends.
    let accounted = |entries: &[serde_json::Value]| {
        let lines = entries.iter().filter(|e| e["kind"] == "connect").count() as u64;
        let counted: u64 = entries
            .iter()
            .filter(|e| e["kind"] == "suppressed")
            .map(|e| e["suppressed"].as_u64().unwrap())
            .sum();
        (lines, counted)
    };
    let entries = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let entries = read_log(&proxy.log);
            let (lines, counted) = accounted(&entries);
            if lines + counted == 10 {
                return entries;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let (lines, counted) = accounted(&entries);
    assert!(lines < 10 && counted > 0, "{entries:?}");
    let summary = entries.iter().find(|e| e["kind"] == "suppressed").unwrap();
    assert_eq!(summary["agent"], "agent-alpha");
    assert_eq!(summary["decision"], "denied");
}

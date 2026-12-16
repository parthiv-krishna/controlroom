//! The credentials socket with a real service behind it: the peer's uid names the agent, which
//! gets only the accounts it declares, and a uid that asks too much is turned away.

use std::sync::Arc;

use controlroom_credentials::AbsPath;
use controlroom_protocol::accounts::{AuthHeader, Gateway, ModelsSetGatewayParams};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::{BURST, CredentialsSocket};
use crate::broker::{Broker, BrokerConfig, Timing};
use crate::dirs::Dirs;
use crate::models::Models;

struct World {
    _tmp: tempfile::TempDir,
    socket: std::path::PathBuf,
}

/// A service with the gateway `gw` and its key, behind a socket whose manifest names this
/// process's user `egress_user`, declaring `accounts`.
async fn world(egress_user: &str, accounts: &[&str]) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = Dirs::new(AbsPath::from_path(&tmp.path().join("state")).unwrap());
    let broker = Broker::new(BrokerConfig {
        helper: None,
        timing: Timing::default(),
    });
    let models = Arc::new(Models::new(dirs, broker, None));
    models
        .set_gateway(ModelsSetGatewayParams {
            provider: "gw".into(),
            gateway: Gateway {
                base_url: "https://gw.example.com/v1".into(),
                models: vec!["m".into()],
                auth_header: AuthHeader::Bearer,
            },
            key: Some("gw-secret".into()),
            by: None,
        })
        .await
        .unwrap();
    let uid = rustix::process::getuid().as_raw();
    let passwd = tmp.path().join("passwd");
    std::fs::write(
        &passwd,
        format!("root:x:0:0::/root:/bin/sh\n{egress_user}:x:{uid}:100::/:/bin/false\n"),
    )
    .unwrap();
    let manifest = tmp.path().join("agents.json");
    let agents = json!({"version": 1, "agents": [{
        "name": "agent-alpha", "vsock_socket": "/run/controlroom-agents/agent-alpha/vsock.sock",
        "vm_unit": "microvm@agent-alpha.service", "vm_state_dir": "/var/lib/microvms/agent-alpha",
        "egress_user": "cr-egress-agent-alpha", "accounts": accounts,
        "egress_log": "/var/log/controlroom-egress/agent-alpha/egress.jsonl",
        "memory": 2048, "vcpus": 2, "routes": [], "egress_allow": []
    }]});
    std::fs::write(&manifest, agents.to_string()).unwrap();
    let socket = tmp.path().join("credentials.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    tokio::spawn(CredentialsSocket::new(models, manifest, passwd).serve(listener));
    World { _tmp: tmp, socket }
}

/// Sends `requests` on one connection; returns the answers.
async fn ask(socket: &std::path::Path, requests: &[Value]) -> Vec<Value> {
    let stream = UnixStream::connect(socket).await.unwrap();
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    let mut answers = Vec::new();
    for request in requests {
        write
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let line = lines.next_line().await.unwrap().unwrap();
        answers.push(serde_json::from_str(&line).unwrap());
    }
    answers
}

#[tokio::test]
async fn an_agent_gets_its_declared_accounts_only() {
    let w = world("cr-egress-agent-alpha", &["gw", "anthropic", "nope"]).await;
    let answers = ask(
        &w.socket,
        &[
            json!({"method": "route", "account": "gw"}),
            json!({"method": "token", "account": "gw", "valid_for_secs": 360}),
            json!({"method": "token", "account": "anthropic", "valid_for_secs": 360}),
            json!({"method": "route", "account": "nope"}),
            json!({"method": "route", "account": "openai"}),
        ],
    )
    .await;
    assert_eq!(
        answers[0],
        json!({"ok": {"upstream": "https://gw.example.com", "header": "authorization",
                      "format": "Bearer {}", "allow": ["POST /v1/chat/completions", "GET /v1/models"],
                      "cache_ttl_secs": 300}})
    );
    assert_eq!(answers[1], json!({"ok": {"token": "gw-secret"}}));
    assert_eq!(answers[2]["error"]["kind"], "signed_out");
    assert_eq!(answers[3]["error"]["kind"], "unknown_account");
    assert_eq!(answers[4]["error"]["kind"], "not_declared");
}

#[tokio::test]
async fn a_user_that_is_no_agents_egress_gets_nothing() {
    let w = world("someone-else", &["gw"]).await;
    let answers = ask(
        &w.socket,
        &[json!({"method": "token", "account": "gw", "valid_for_secs": 1})],
    )
    .await;
    assert_eq!(answers[0]["error"]["kind"], "not_declared");
    assert!(!answers[0].to_string().contains("gw-secret"));
}

#[tokio::test]
async fn too_many_requests_are_turned_away() {
    let w = world("cr-egress-agent-alpha", &["gw"]).await;
    let request = json!({"method": "route", "account": "gw"});
    let requests = vec![request; BURST as usize + 5];
    let answers = ask(&w.socket, &requests).await;
    let refused: Vec<&Value> = answers
        .iter()
        .filter(|a| a.get("error").is_some())
        .collect();
    assert!(!refused.is_empty() && refused.len() <= 5, "{refused:?}");
    assert_eq!(refused[0]["error"]["kind"], "unavailable");
    assert!(answers[0].get("ok").is_some());
}

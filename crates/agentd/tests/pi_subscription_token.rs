//! The real pi request path of the stand-ins `models.configure` gives an agent's pi: the
//! credentials crate builds pi's agent dir (`pi_config`), and pi 1.2.0 (the `controlroom-pi`
//! bundle) runs one prompt on it against local mocks standing in for the accounts' routes. pi
//! must take the code path of the real credential with the stand-in alone: for an Anthropic
//! subscription token, `Authorization: Bearer sk-ant-oat01-controlroom-placeholder` (which the
//! egress replaces with the real token) and Claude Code's `anthropic-beta`, never `x-api-key`.
//! With named accounts, each account is a provider of its own (defined with pi's model
//! definitions from the bundle's models helper), and pi sends each account's stand-in: an API
//! key's, a subscription token's, and a ChatGPT sign-in's synthetic token with that account's
//! id.
//!
//! Needs the bundle, so it is `#[ignore]`d; the flake check `agentd-pi-subscription-token` runs
//! it with `CR_TEST_PI_BUNDLE` set (or: `nix build -o /tmp/pi .#controlroom-pi` and
//! `CR_TEST_PI_BUNDLE=/tmp/pi cargo test -p controlroom-agentd --test pi_subscription_token --
//! --ignored`). pi is killed at the end, pass or fail.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use controlroom_credentials::AbsPath;
use controlroom_credentials::pi_config::{PiBase, pi_files};
use controlroom_credentials::stand_ins::{PLACEHOLDER, stand_in, synthetic_access, unsigned_jwt};
use controlroom_protocol::agentd::{ConfiguredProvider, ModelsConfigureParams};
use serde_json::json;

const TOKEN: &str = "sk-ant-oat01-test-secret-abcd";

/// How long pi may take for one prompt.
const PI_TIMEOUT: Duration = Duration::from_secs(120);

/// One request as the mock received it: the request line and lowercased headers.
struct Received {
    request_line: String,
    headers: Vec<(String, String)>,
}

impl Received {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// A mock of Anthropic's Messages API on loopback: every request gets a streamed "ok"; each is
/// sent to the returned channel. Its thread ends with the test process.
fn mock_anthropic() -> (String, mpsc::Receiver<Received>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let origin = format!("http://{}", listener.local_addr().expect("addr"));
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            if let Some(received) = answer(stream)
                && tx.send(received).is_err()
            {
                return;
            }
        }
    });
    (origin, rx)
}

/// Reads one request and answers it with a minimal Messages API stream.
fn answer(mut stream: TcpStream) -> Option<Received> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).ok()?;
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        headers.push((name.trim().to_lowercase(), value.trim().to_owned()));
    }
    let received = Received {
        request_line: request_line.trim_end().to_owned(),
        headers,
    };
    let length = received
        .header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    let events = [
        (
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_1", "type": "message",
                "role": "assistant", "model": "mock-model", "content": [], "stop_reason": null,
                "usage": {"input_tokens": 1, "output_tokens": 0}}}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 0,
                "content_block": {"type": "text", "text": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "text_delta", "text": "ok"}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        (
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                "usage": {"output_tokens": 1}}),
        ),
        ("message_stop", json!({"type": "message_stop"})),
    ];
    let mut response = String::from(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
    );
    for (event, data) in events {
        response.push_str(&format!("event: {event}\ndata: {data}\n\n"));
    }
    stream.write_all(response.as_bytes()).ok()?;
    Some(received)
}

/// Kills the child when dropped.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// An account as `models.configure` gives it to pi, at `base_url`.
fn provider(id: &str, base_url: &str, stand_in: String) -> ConfiguredProvider {
    ConfiguredProvider {
        id: id.into(),
        label: id.into(),
        sign_in: false,
        api: None,
        base_url: base_url.into(),
        models: Vec::new(),
        headers: BTreeMap::new(),
        stand_in,
    }
}

/// pi's agent dir with `providers`, written under `root`.
fn agent_dir(root: &AbsPath, providers: Vec<ConfiguredProvider>) -> AbsPath {
    let agent = root.join("home/.pi/agent");
    let configured = ModelsConfigureParams {
        providers,
        defaults: Default::default(),
    };
    pi_files(&PiBase::default(), &configured)
        .write(&agent)
        .expect("write the agent dir");
    agent
}

/// pi's model definitions of `providers` from the bundle's models helper, as the accounts
/// service fetches them for added accounts.
fn definitions(bundle: &Path, root: &AbsPath, providers: &[&str]) -> serde_json::Value {
    let dir = root.join("catalog");
    std::fs::create_dir_all(dir.as_path()).expect("mkdir catalog");
    let mut command = Command::new(bundle.join("bin/controlroom-pi-models"));
    command.args(["list", "--agent-dir", dir.as_str()]);
    for provider in providers {
        command.args(["--definitions", provider]);
    }
    let out = command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root.as_str())
        .env("PI_CODING_AGENT_DIR", dir.as_str())
        .env("PI_OFFLINE", "1")
        .output()
        .expect("run controlroom-pi-models");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let list: serde_json::Value = serde_json::from_slice(&out.stdout).expect("list JSON");
    list["definitions"].clone()
}

/// A provider's definitions as an account's models: at the account's base URL.
fn account_models(defs: &serde_json::Value, provider: &str) -> Vec<serde_json::Value> {
    defs[provider]
        .as_array()
        .expect("definitions")
        .iter()
        .map(|model| {
            let mut model = model.clone();
            model.as_object_mut().expect("model").remove("baseUrl");
            model
        })
        .collect()
}

fn first_id(models: &[serde_json::Value]) -> String {
    models[0]["id"].as_str().expect("id").to_owned()
}

/// Runs one prompt with `provider`'s `model`.
fn run_pi_with(
    bundle: &Path,
    agent: &AbsPath,
    root: &Path,
    provider: &str,
    model: &str,
) -> std::process::Output {
    let home = root.join("home");
    std::fs::create_dir_all(&home).expect("mkdir home");
    let mut command = Command::new(bundle.join("bin/controlroom-pi"));
    command
        .args(["--", "-p", "hi", "--provider", provider, "--model", model])
        .arg("--no-session")
        .current_dir(&home)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("PI_CODING_AGENT_DIR", agent.as_str())
        .env("PI_OFFLINE", "1")
        .env("PI_TELEMETRY", "0")
        .env("PI_SKIP_VERSION_CHECK", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = KillOnDrop(command.spawn().expect("run controlroom-pi"));
    let (tx, rx) = mpsc::channel();
    let mut stdout = child.0.stdout.take().expect("stdout");
    let mut stderr = child.0.stderr.take().expect("stderr");
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        let _ = stderr.read_to_end(&mut err);
        let _ = tx.send((out, err));
    });
    let (stdout, stderr) = rx.recv_timeout(PI_TIMEOUT).expect("pi finishes the prompt");
    let status = child.0.wait().expect("wait for pi");
    std::process::Output {
        status,
        stdout,
        stderr,
    }
}

#[test]
#[ignore = "needs the controlroom-pi bundle (CR_TEST_PI_BUNDLE); run by the flake check agentd-pi-subscription-token"]
fn pi_sends_the_stand_in_as_a_subscription_token() {
    let bundle = std::env::var_os("CR_TEST_PI_BUNDLE")
        .expect("CR_TEST_PI_BUNDLE is the controlroom-pi bundle");
    let bundle = Path::new(&bundle);
    let t = tempfile::tempdir().expect("tempdir");
    let root = AbsPath::from_path(t.path()).expect("utf-8 tempdir");
    let model = first_id(&account_models(
        &definitions(bundle, &root, &["anthropic"]),
        "anthropic",
    ));
    let (origin, requests) = mock_anthropic();
    let stand_in = stand_in(TOKEN);
    assert_eq!(stand_in, format!("sk-ant-oat01-{PLACEHOLDER}"));
    let agent = agent_dir(
        &root,
        vec![provider("anthropic", &origin, stand_in.clone())],
    );
    let auth = std::fs::read_to_string(agent.join("auth.json").as_path()).expect("auth.json");
    assert!(auth.contains(&stand_in) && !auth.contains(TOKEN), "{auth}");

    let out = run_pi_with(bundle, &agent, t.path(), "anthropic", &model);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "pi failed: {stderr}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "ok",
        "{stderr}"
    );

    let request = requests.try_recv().expect("pi called the mock");
    assert!(
        request.request_line.starts_with("POST /v1/messages"),
        "{}",
        request.request_line
    );
    assert_eq!(
        request.header("authorization"),
        Some(format!("Bearer {stand_in}").as_str())
    );
    assert_eq!(request.header("x-api-key"), None);
    let beta = request.header("anthropic-beta").unwrap_or_default();
    assert!(
        beta.split(',').any(|f| f.trim() == "oauth-2025-04-20"),
        "{beta}"
    );
    assert!(
        request
            .header("user-agent")
            .is_some_and(|ua| ua.starts_with("claude-cli/")),
        "{:?}",
        request.header("user-agent")
    );
    assert_eq!(request.header("x-app"), Some("cli"));
}

/// Two accounts of Anthropic (the first with an API key, `work` with a pasted subscription
/// token) and a signed-in ChatGPT account `work`, as `models.configure` gives them to pi with
/// pi's own model definitions: each account is a provider of its own for pi, which sends that
/// account's stand-in (the egress swaps in its credential on its route).
#[test]
#[ignore = "needs the controlroom-pi bundle (CR_TEST_PI_BUNDLE); run by the flake check agentd-pi-subscription-token"]
fn pi_sends_each_accounts_stand_in() {
    let bundle = std::env::var_os("CR_TEST_PI_BUNDLE")
        .expect("CR_TEST_PI_BUNDLE is the controlroom-pi bundle");
    let bundle = Path::new(&bundle);
    let t = tempfile::tempdir().expect("tempdir");
    let root = AbsPath::from_path(t.path()).expect("utf-8 tempdir");
    let defs = definitions(bundle, &root, &["anthropic", "openai-codex"]);
    let (anthropic, codex) = (
        account_models(&defs, "anthropic"),
        account_models(&defs, "openai-codex"),
    );
    assert!(!anthropic.is_empty() && !codex.is_empty());
    let claims = json!({"https://api.openai.com/auth": {"chatgpt_account_id": "acct-work"},
                        "email": "alice@example.com"});
    let access = unsigned_jwt(claims.as_object().expect("obj"));

    // Each provider at a mock of its own (a stand-in for its route).
    let (personal_origin, personal) = mock_anthropic();
    let (work_origin, work) = mock_anthropic();
    let (codex_origin, codex_requests) = mock_anthropic();
    let agent = agent_dir(
        &root,
        vec![
            provider(
                "anthropic",
                &personal_origin,
                stand_in("sk-ant-api03-test-personal"),
            ),
            ConfiguredProvider {
                models: anthropic.clone(),
                ..provider("anthropic-work", &work_origin, stand_in(TOKEN))
            },
            ConfiguredProvider {
                models: codex.clone(),
                sign_in: true,
                ..provider(
                    "openai-codex-work",
                    &format!("{codex_origin}/backend-api"),
                    synthetic_access(&access, &["https://api.openai.com/auth".to_owned()]),
                )
            },
        ],
    );

    for provider in ["anthropic", "anthropic-work"] {
        let out = run_pi_with(bundle, &agent, t.path(), provider, &first_id(&anthropic));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{provider}: {stderr}");
    }
    let request = personal
        .try_recv()
        .expect("pi called the first account's mock");
    assert_eq!(request.header("x-api-key"), Some(PLACEHOLDER));
    assert_eq!(request.header("authorization"), None);
    let request = work.try_recv().expect("pi called the work account's mock");
    assert!(request.request_line.starts_with("POST /v1/messages"));
    assert_eq!(
        request.header("authorization"),
        Some(format!("Bearer sk-ant-oat01-{PLACEHOLDER}").as_str())
    );
    assert_eq!(request.header("x-api-key"), None);
    let beta = request.header("anthropic-beta").unwrap_or_default();
    assert!(beta.contains("oauth-2025-04-20"), "{beta}");
    assert_eq!(request.header("x-app"), Some("cli"));

    // The ChatGPT account: its account id from its own stand-in. (The mock doesn't speak the
    // Responses API, so only the request counts.)
    let _ = run_pi_with(
        bundle,
        &agent,
        t.path(),
        "openai-codex-work",
        &first_id(&codex),
    );
    let request = codex_requests
        .try_recv()
        .expect("pi called the ChatGPT account's mock");
    assert!(
        request
            .request_line
            .starts_with("POST /backend-api/codex/responses"),
        "{}",
        request.request_line
    );
    let auth = request.header("authorization").unwrap_or_default();
    assert!(
        auth.starts_with("Bearer ") && !auth.contains(&access) && !auth.contains("alice"),
        "{auth}"
    );
    assert_eq!(request.header("chatgpt-account-id"), Some("acct-work"));
}

/// Sign-ins on pi's own provider ids (Anthropic's and ChatGPT's first accounts), as
/// `models.configure` gives them: pi offers their models (pi takes a ChatGPT sign-in only as an
/// OAuth credential) and sends their stand-ins, never refreshing them.
#[test]
#[ignore = "needs the controlroom-pi bundle (CR_TEST_PI_BUNDLE); run by the flake check agentd-pi-subscription-token"]
fn pi_takes_its_own_providers_sign_ins() {
    let bundle = std::env::var_os("CR_TEST_PI_BUNDLE")
        .expect("CR_TEST_PI_BUNDLE is the controlroom-pi bundle");
    let bundle = Path::new(&bundle);
    let t = tempfile::tempdir().expect("tempdir");
    let root = AbsPath::from_path(t.path()).expect("utf-8 tempdir");
    let claims = json!({"https://api.openai.com/auth": {"chatgpt_account_id": "acct-own"}});
    let access = unsigned_jwt(claims.as_object().expect("obj"));

    let (anthropic_origin, anthropic) = mock_anthropic();
    let (codex_origin, codex) = mock_anthropic();
    let agent = agent_dir(
        &root,
        vec![
            ConfiguredProvider {
                sign_in: true,
                ..provider("anthropic", &anthropic_origin, stand_in(TOKEN))
            },
            ConfiguredProvider {
                sign_in: true,
                ..provider(
                    "openai-codex",
                    &format!("{codex_origin}/backend-api"),
                    synthetic_access(&access, &["https://api.openai.com/auth".to_owned()]),
                )
            },
        ],
    );

    let written = std::fs::read_to_string(agent.join("auth.json").as_path()).expect("auth.json");

    // pi offers both providers' models with these credentials.
    let out = Command::new(bundle.join("bin/controlroom-pi-models"))
        .args(["list", "--agent-dir", agent.as_str()])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root.as_str())
        .env("PI_CODING_AGENT_DIR", agent.as_str())
        .env("PI_OFFLINE", "1")
        .output()
        .expect("run controlroom-pi-models");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let list: serde_json::Value = serde_json::from_slice(&out.stdout).expect("list JSON");
    let first = |provider: &str| {
        list["models"]
            .as_array()
            .expect("models")
            .iter()
            .find(|m| m["provider"] == provider)
            .and_then(|m| m["id"].as_str())
            .unwrap_or_else(|| panic!("pi offers no {provider} model: {list}"))
            .to_owned()
    };
    let (anthropic_model, codex_model) = (first("anthropic"), first("openai-codex"));

    let out = run_pi_with(bundle, &agent, t.path(), "anthropic", &anthropic_model);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "anthropic: {stderr}");
    let request = anthropic.try_recv().expect("pi called Anthropic's mock");
    assert_eq!(
        request.header("authorization"),
        Some(format!("Bearer sk-ant-oat01-{PLACEHOLDER}").as_str())
    );
    assert_eq!(request.header("x-api-key"), None);

    // The mock doesn't speak the Responses API, so only the request counts.
    let _ = run_pi_with(bundle, &agent, t.path(), "openai-codex", &codex_model);
    let request = codex.try_recv().expect("pi called ChatGPT's mock");
    assert!(
        request
            .request_line
            .starts_with("POST /backend-api/codex/responses"),
        "{}",
        request.request_line
    );
    assert_eq!(request.header("chatgpt-account-id"), Some("acct-own"));
    let auth = std::fs::read_to_string(agent.join("auth.json").as_path()).expect("auth.json");
    assert_eq!(auth, written, "pi rewrote its credentials");
}

//! Settings › Models through the controller: every `models.*` method passes through to the
//! accounts service with the calling device filled in, changes are logged with that device, an
//! API key reaches the accounts service once without appearing in a response, an event or the
//! log, the agent's model configuration is pushed on connect and after each change, and the
//! models shown are the agent's own pi's.

mod support;

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use controlroom_controller::test_support::{FakeAccounts, FakeAgentd, wait_until, write_manifest};
use serde_json::json;
use support::{config, ui};

const KEY: &str = "sk-test-very-secret-4f2a";

/// The log, captured.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn models_go_to_the_accounts_service_and_reach_the_agent() {
    let log = Log::default();
    let writer = log.clone();
    tracing_subscriber::fmt()
        .with_env_filter("debug")
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .init();

    let agentd = FakeAgentd::start().await;
    let accounts = FakeAccounts::start().await;
    agentd.answer_with(
        "models.catalog",
        json!({"models": [{"provider": "anthropic", "id": "m", "name": "M", "reasoning": true}],
               "error": null,
               "usage": {"anthropic": {
                   "day": {"tokens": {"input": 1, "output": 2, "cache_read": 0, "cache_write": 0}, "cost": 0.5},
                   "week": {"tokens": {"input": 1, "output": 2, "cache_read": 0, "cache_write": 0}, "cost": 0.5},
                   "total": {"tokens": {"input": 1, "output": 2, "cache_read": 0, "cache_write": 0}, "cost": 0.5}}}}),
    );
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(&dir.path().join("controller.sqlite"), None);
    config.agents_manifest = Some(agentd.manifest());
    config.accounts_socket = Some(accounts.socket().to_owned());
    let controller = controlroom_controller::Controller::start(config).unwrap();
    let mut laptop = ui(&controller, "laptop").await;
    agentd.wait_connected(1).await;

    // On connect, the agent gets the configuration of the accounts it declares.
    let asked = accounts.calls("models.configuration");
    assert_eq!(asked, [json!({"accounts": ["mock"]})]);
    let pushed = agentd.calls("models.configure");
    assert_eq!(pushed.len(), 1);
    assert_eq!(
        pushed[0]["providers"][0]["base_url"],
        "http://mock.models.internal/v1"
    );

    let result = laptop
        .ok(
            "models.set_key",
            json!({"provider": "anthropic", "key": KEY, "by": {"device_id": "evil", "label": "x"}}),
        )
        .await;
    let sent = accounts.calls("models.set_key");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["key"], KEY);
    assert_eq!(sent[0]["by"]["device_id"], "laptop");
    assert!(!result.to_string().contains(KEY));
    assert!(agentd.calls("models.set_key").is_empty());
    // The change reached the agent, and the state shows the agent's models and usage.
    assert_eq!(agentd.calls("models.configure").len(), 2);
    assert_eq!(result["models"][0]["id"], "m");
    assert_eq!(result["providers"][0]["usage"]["day"]["cost"], 0.5);

    for (method, params) in [
        ("models.list", json!({})),
        (
            "models.set_gateway",
            json!({"provider": "gw", "key": KEY,
            "gateway": {"base_url": "https://llm.example.com/v1", "models": ["m"], "auth_header": "bearer"}}),
        ),
        ("models.remove", json!({"provider": "anthropic"})),
        ("models.sign_out", json!({"provider": "openai-codex"})),
        ("models.test", json!({"provider": "gw"})),
        (
            "models.set_defaults",
            json!({"defaults": {"provider": "gw", "model": "m", "thinking": null}}),
        ),
        ("models.login_start", json!({"provider": "anthropic"})),
        (
            "models.login_input",
            json!({"login_id": "01HZY3K6W8Q9X2V4N7B5C1D3EB", "input": "https://id.example.com/cb?code=1"}),
        ),
        (
            "models.login_wait",
            json!({"login_id": "01HZY3K6W8Q9X2V4N7B5C1D3EB", "after": 1}),
        ),
        (
            "models.login_cancel",
            json!({"login_id": "01HZY3K6W8Q9X2V4N7B5C1D3EB"}),
        ),
        (
            "models.add_account",
            json!({"provider": "anthropic", "name": "work"}),
        ),
        (
            "models.rename_account",
            json!({"provider": "anthropic-work", "name": "acme"}),
        ),
        ("models.accounts", json!({})),
    ] {
        laptop.ok(method, params).await;
        let sent = accounts.calls(method);
        assert_eq!(sent.len(), 1, "{method}");
        let filled = sent[0].get("by").map(|by| by["device_id"].clone());
        let expected = (!matches!(
            method,
            "models.list" | "models.login_wait" | "models.accounts"
        ))
        .then(|| json!("laptop"));
        assert_eq!(filled, expected, "{method}");
    }
    // Every change, and the finished sign-in, reached the agent; reads and tests didn't.
    assert_eq!(agentd.calls("models.configure").len(), 2 + 7);

    // Malformed params never reach the accounts service.
    laptop
        .err(
            "models.set_key",
            json!({"provider": "anthropic"}),
            "invalid_params",
        )
        .await;
    assert_eq!(accounts.calls("models.set_key").len(), 1);

    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("Settings › Models change"), "{text}");
    assert!(text.contains("laptop (Firefox on Linux)"), "{text}");
    assert!(!text.contains(KEY), "the key was logged: {text}");
    assert!(
        laptop
            .notifications
            .iter()
            .all(|n| !n.to_string().contains(KEY)),
        "an event carried the key"
    );
}

/// While the agent can't be reached, Settings › Models still answers, without the agent's
/// models; the state feed says the agent isn't reached.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_answer_while_the_agent_is_away() {
    let agentd = FakeAgentd::start().await;
    let accounts = FakeAccounts::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(&dir.path().join("controller.sqlite"), None);
    config.agents_manifest = Some(agentd.manifest());
    config.accounts_socket = Some(accounts.socket().to_owned());
    let controller = controlroom_controller::Controller::start(config).unwrap();
    let mut laptop = ui(&controller, "laptop").await;
    agentd.wait_connected(1).await;
    laptop
        .wait("the agent runs", |m| {
            m.agent_state("agent-alpha") == "running"
        })
        .await;
    agentd.set_down(true);
    laptop
        .wait("the agent is away", |m| {
            m.agent_state("agent-alpha") == "starting"
        })
        .await;
    let state = laptop.ok("models.list", json!({})).await;
    assert_eq!(state["models"], json!([]));
    assert_eq!(state["models_error"], "Can't reach the agent");
}

/// A configuration with only `model` as the default (to tell pushes apart).
fn configuration(model: &str) -> serde_json::Value {
    json!({"providers": [], "defaults": {"provider": null, "model": model, "thinking": null}})
}

/// Pushes of an agent's configuration go one at a time, from the question to the accounts
/// service through the push: a push that got the configuration before a change can't land
/// after the push of the change. (Each agent has its own turn: see
/// `one_agents_stalled_push_doesnt_hold_up_the_others`.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configuration_pushes_land_in_order() {
    let agentd = FakeAgentd::start().await;
    let accounts = FakeAccounts::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(&dir.path().join("controller.sqlite"), None);
    config.agents_manifest = Some(agentd.manifest());
    config.accounts_socket = Some(accounts.socket().to_owned());
    let controller = controlroom_controller::Controller::start(config).unwrap();
    let mut laptop = ui(&controller, "laptop").await;
    let mut phone = ui(&controller, "phone").await;
    agentd.wait_connected(1).await;
    assert_eq!(
        agentd.calls("models.configure").len(),
        1,
        "the push on connect"
    );

    // The laptop's change: its push gets the configuration, then stalls.
    accounts.answer_with("models.configuration", configuration("old"));
    let stalled = accounts.hold("models.configuration");
    let first = laptop
        .send(
            "models.set_key",
            json!({"provider": "anthropic", "key": KEY}),
        )
        .await;
    wait_until("the first push's question", || {
        accounts.calls("models.configuration").len() == 2
    })
    .await;
    // The phone's change, with a newer configuration: its push waits for the first one (a
    // negative check over a moment).
    accounts.answer_with("models.configuration", configuration("new"));
    let second = phone
        .send(
            "models.set_key",
            json!({"provider": "anthropic", "key": KEY}),
        )
        .await;
    wait_until("the second change", || {
        accounts.calls("models.set_key").len() == 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(accounts.calls("models.configuration").len(), 2);
    assert_eq!(agentd.calls("models.configure").len(), 1);

    stalled.release();
    laptop.response(first).await;
    phone.response(second).await;
    let models: Vec<_> = agentd
        .calls("models.configure")
        .iter()
        .map(|c| c["defaults"]["model"].clone())
        .collect();
    assert_eq!(models[1..], [json!("old"), json!("new")]);
}

/// An agent that never answers `models.configure` holds up only its own pushes: the others'
/// land, on a change as on connect.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_agents_stalled_push_doesnt_hold_up_the_others() {
    let alpha = FakeAgentd::named("agent-alpha").await;
    let beta = FakeAgentd::named("agent-beta").await;
    let accounts = FakeAccounts::start().await;
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("agents.json");
    write_manifest(&manifest, &[&alpha, &beta]);
    let mut config = config(&dir.path().join("controller.sqlite"), None);
    config.agents_manifest = Some(manifest);
    config.accounts_socket = Some(accounts.socket().to_owned());
    let call_timeout = config.tuning.call_timeout;
    let controller = controlroom_controller::Controller::start(config).unwrap();
    let mut laptop = ui(&controller, "laptop").await;
    alpha.wait_connected(1).await;
    beta.wait_connected(1).await;

    // Alpha's next push stalls; a change pushes to both.
    let _stalled = alpha.hold("models.configure");
    let asked = Instant::now();
    laptop
        .send(
            "models.set_key",
            json!({"provider": "anthropic", "key": KEY}),
        )
        .await;
    wait_until("beta's push", || beta.calls("models.configure").len() == 2).await;
    assert!(asked.elapsed() < call_timeout / 2, "{:?}", asked.elapsed());
    assert_eq!(alpha.calls("models.configure").len(), 2, "alpha's stalls");

    // Beta reconnects meanwhile: its push on connect doesn't wait for alpha's either.
    let asked = Instant::now();
    beta.drop_connection();
    beta.wait_connected(2).await;
    assert!(asked.elapsed() < call_timeout / 2, "{:?}", asked.elapsed());
}

/// A stalled agent doesn't hold up Settings › Models: without the agent's catalog in time, the
/// state comes without it, saying why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_answer_without_a_stalled_agents_models() {
    let agentd = FakeAgentd::start().await;
    let accounts = FakeAccounts::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(&dir.path().join("controller.sqlite"), None);
    config.agents_manifest = Some(agentd.manifest());
    config.accounts_socket = Some(accounts.socket().to_owned());
    config.tuning.catalog_timeout = Duration::from_millis(200);
    let call_timeout = config.tuning.call_timeout;
    let controller = controlroom_controller::Controller::start(config).unwrap();
    let mut laptop = ui(&controller, "laptop").await;
    agentd.wait_connected(1).await;

    let _stalled = agentd.hold("models.catalog");
    let asked = Instant::now();
    let state = laptop.ok("models.list", json!({})).await;
    assert!(asked.elapsed() < call_timeout / 2, "{:?}", asked.elapsed());
    assert_eq!(agentd.calls("models.catalog").len(), 1);
    assert_eq!(state["providers"][0]["id"], "anthropic");
    assert_eq!(state["models"], json!([]));
    let error = state["models_error"].as_str().unwrap();
    assert!(
        error.starts_with("the agent's models: no answer"),
        "{error}"
    );
}

/// A stalled periodic push doesn't keep the controller from seeing the agent go away, and it is
/// dropped with the connection, so the push on reconnect doesn't wait for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_periodic_push_doesnt_hold_up_the_agent_link() {
    let agentd = FakeAgentd::start().await;
    let accounts = FakeAccounts::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(&dir.path().join("controller.sqlite"), None);
    config.agents_manifest = Some(agentd.manifest());
    config.accounts_socket = Some(accounts.socket().to_owned());
    config.tuning.configure_every = Duration::from_millis(50);
    let call_timeout = config.tuning.call_timeout;
    let controller = controlroom_controller::Controller::start(config).unwrap();
    let mut laptop = ui(&controller, "laptop").await;
    agentd.wait_connected(1).await;
    let _stalled = accounts.hold("models.configuration");
    let asked = accounts.calls("models.configuration").len();
    wait_until("a periodic push", || {
        accounts.calls("models.configuration").len() > asked
    })
    .await;

    let since = Instant::now();
    agentd.set_down(true);
    laptop
        .wait("the agent is away", |m| {
            m.agent_state("agent-alpha") == "starting"
        })
        .await;
    agentd.set_down(false);
    agentd.wait_connected(2).await;
    assert!(since.elapsed() < call_timeout / 2, "{:?}", since.elapsed());
}

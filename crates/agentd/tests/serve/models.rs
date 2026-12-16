//! `models.configure` and `models.catalog`: the controller's configuration becomes pi's agent
//! dir (the agent's own pi settings and AGENTS.md, providers at their routes with stand-ins),
//! agents launched before a change are replaced at their next run, and pushing the same
//! configuration again (every reconnect) changes nothing.

use controlroom_transcript::Body;
use serde_json::{Value, json};

use crate::harness::{Env, texts};

fn configuration(stand_in: &str) -> Value {
    json!({
        "providers": [{
            "id": "mock", "label": "mock", "sign_in": false, "api": "openai-completions",
            "base_url": "http://mock.models.internal/v1", "models": [{"id": "mock-model"}],
            "headers": {}, "stand_in": stand_in
        }],
        "defaults": {"provider": "mock", "model": "mock-model", "thinking": null}
    })
}

/// How many times the session's agent was launched (its transcript's meta records).
fn launches(env: &Env, session: &str) -> usize {
    env.records(session)
        .into_iter()
        .filter(|r| matches!(r.body, Body::Meta(_)))
        .count()
}

#[test]
fn the_configuration_becomes_pis_agent_dir_and_recycles_only_on_change() {
    let env = Env::with(texts(&["one", "two", "three", "four", "five"]));
    let client = env.client();
    client.watch_sessions();
    let id = client.create();
    client.wait_idle(&id);
    // A first run, so the agent's session is on disk to resume.
    let mark = client.turn_mark(&id);
    client.prompt(&id, "go");
    client.wait_turn(&id, mark);
    let catalog = client.call("models.catalog", json!({}));
    assert_eq!(catalog["models"], json!([]));
    assert!(catalog["error"].is_string(), "{catalog}");

    client.call("models.configure", configuration("controlroom-placeholder"));
    let agent = env.path().join(".pi/agent");
    let read = |name: &str| -> Value {
        serde_json::from_slice(&std::fs::read(agent.join(name)).unwrap()).unwrap()
    };
    assert_eq!(
        read("models.json")["providers"]["mock"]["baseUrl"],
        "http://mock.models.internal/v1"
    );
    assert_eq!(read("auth.json")["mock"]["key"], "controlroom-placeholder");
    let settings = read("settings.json");
    assert_eq!(
        (
            &settings["defaultProvider"],
            &settings["transport"],
            &settings["quietStartup"]
        ),
        (&json!("mock"), &json!("sse"), &json!(true))
    );
    assert_eq!(
        std::fs::read_to_string(agent.join("AGENTS.md")).unwrap(),
        "Work in ~/work."
    );
    let catalog = client.call("models.catalog", json!({}));
    assert_eq!(catalog["models"][0]["id"], "mock-model", "{catalog}");
    assert_eq!(catalog["error"], Value::Null);

    // The agent launched before the change is replaced before its next run.
    assert_eq!(launches(&env, &id), 1);
    let mark = client.turn_mark(&id);
    client.prompt(&id, "go");
    client.wait_turn(&id, mark);
    assert_eq!(launches(&env, &id), 2);

    // The same configuration again changes nothing; a new stand-in does.
    client.call("models.configure", configuration("controlroom-placeholder"));
    let mark = client.turn_mark(&id);
    client.prompt(&id, "go");
    client.wait_turn(&id, mark);
    assert_eq!(launches(&env, &id), 2);
    client.call(
        "models.configure",
        configuration("sk-ant-oat01-controlroom-placeholder"),
    );
    let mark = client.turn_mark(&id);
    client.prompt(&id, "go");
    client.wait_turn(&id, mark);
    assert_eq!(launches(&env, &id), 3);
}

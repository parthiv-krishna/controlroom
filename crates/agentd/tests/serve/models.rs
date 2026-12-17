//! `models.configure` and `models.catalog`: the controller's configuration becomes pi's agent
//! dir (the agent's own pi settings and AGENTS.md, providers at their routes with stand-ins),
//! agents launched before a change are replaced at their next run, and pushing the same
//! configuration again (every reconnect) changes nothing. The catalog is listed ahead, as soon as
//! the configuration is written, without holding up the next configuration; the calls meanwhile
//! share that listing, and only a successful one is kept.

use controlroom_transcript::Body;
use serde_json::{Value, json};

use crate::harness::{Env, texts, wait_until};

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

/// The same configuration still repairs pi's agent dir, without replacing any agent: when its
/// files are gone, and at the first push after the daemon starts (the agent's home is its own
/// volume, which may have been reset).
#[test]
fn the_same_configuration_restores_a_lost_agent_dir_without_replacing_agents() {
    let mut env = Env::with(texts(&["one", "two", "three"]));
    let client = env.client();
    client.call("models.configure", configuration("controlroom-placeholder"));
    client.watch_sessions();
    let id = client.create();
    client.wait_idle(&id);
    let agent = env.path().join(".pi/agent");
    let models = agent.join("models.json");
    let settings = agent.join("settings.json");
    let written = std::fs::read(&models).unwrap();
    let reply = |client: &crate::harness::Client| {
        let mark = client.turn_mark(&id);
        client.prompt(&id, "go");
        client.wait_turn(&id, mark);
    };
    reply(&client);
    assert_eq!(launches(&env, &id), 1);

    // Its files are gone: the next push writes them again.
    std::fs::remove_file(&models).unwrap();
    client.call("models.configure", configuration("controlroom-placeholder"));
    assert_eq!(std::fs::read(&models).unwrap(), written);
    reply(&client);
    assert_eq!(launches(&env, &id), 1, "no agent was replaced");

    // The first push after a restart writes them again, even when they seem to be there.
    let pis = std::fs::read(&settings).unwrap();
    std::fs::write(&settings, "{}").unwrap();
    drop(client);
    env.kill_daemon();
    env.start();
    let client = env.client();
    client.watch_sessions();
    client.wait_idle(&id);
    client.call("models.configure", configuration("controlroom-placeholder"));
    assert_eq!(std::fs::read(&settings).unwrap(), pis);
    reply(&client);
    assert_eq!(launches(&env, &id), 1, "no agent was replaced");
}

/// How many times the models helper ran.
fn helper_runs(env: &Env) -> usize {
    std::fs::read_to_string(env.path().join("models-helper.runs"))
        .map_or(0, |runs| runs.lines().count())
}

/// The catalog is listed as soon as the configuration is written, before anyone asks, and
/// kept; a failed listing isn't kept.
#[test]
fn the_catalog_is_listed_ahead_and_only_a_listing_is_kept() {
    let env = Env::with(texts(&[]));
    let client = env.client();
    client.call("models.configure", configuration("controlroom-placeholder"));
    wait_until("the catalog listed ahead", || helper_runs(&env) == 1);
    let catalog = client.call("models.catalog", json!({}));
    assert_eq!(catalog["models"][0]["id"], "mock-model", "{catalog}");
    assert_eq!(helper_runs(&env), 1, "the listing was kept");

    // A change while the helper fails: the failure is reported, and asked again next time.
    let fail = env.path().join("models-helper.fail");
    std::fs::write(&fail, "").unwrap();
    client.call(
        "models.configure",
        configuration("sk-ant-oat01-controlroom-placeholder"),
    );
    wait_until("the failed listing ahead", || helper_runs(&env) == 2);
    let catalog = client.call("models.catalog", json!({}));
    assert_eq!(catalog["models"], json!([]));
    assert_eq!(catalog["error"], "the models helper failed");
    std::fs::remove_file(&fail).unwrap();
    let catalog = client.call("models.catalog", json!({}));
    assert_eq!(catalog["models"][0]["id"], "mock-model", "{catalog}");
    assert_eq!(catalog["error"], Value::Null);
    let runs = helper_runs(&env);
    client.call("models.catalog", json!({}));
    assert_eq!(helper_runs(&env), runs, "the listing was kept");
}

/// `models.configure` never waits for a listing, and the catalog calls meanwhile share one.
#[test]
fn a_slow_listing_holds_up_no_configuration() {
    let env = Env::with(texts(&[]));
    let client = env.client();
    let hold = env.path().join("models-helper.hold");
    std::fs::write(&hold, "").unwrap();
    client.call("models.configure", configuration("controlroom-placeholder"));
    wait_until("the listing ahead", || helper_runs(&env) == 1);

    // While the helper lists: a change is taken at once, and two calls wait for its listing.
    client.call(
        "models.configure",
        configuration("sk-ant-oat01-controlroom-placeholder"),
    );
    wait_until("the listing of the change", || helper_runs(&env) == 2);
    let calls = [
        client.send("models.catalog", json!({})),
        client.send("models.catalog", json!({})),
    ];
    std::fs::remove_file(&hold).unwrap();
    for id in calls {
        let catalog = &client.response(id)["result"];
        assert_eq!(catalog["models"][0]["id"], "mock-model", "{catalog}");
    }
    assert_eq!(helper_runs(&env), 2);
}

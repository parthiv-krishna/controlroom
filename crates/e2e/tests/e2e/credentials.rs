//! An account set up after the agent started: the agent keeps its launch's agent dir, without the
//! provider, so its model requests fail at the connection level ("Connection error.") and the
//! summary says the model is unreachable. The key added in Settings › Models goes to the accounts
//! service; the controller pushes the agent's new configuration, whose agent dir differs, so the
//! agent daemon replaces the running agent by itself before its next run (no
//! `session.restart`): the agent has the provider, the request gets through, and the problem
//! ends.

use controlroom_e2e::world::World;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_account_set_up_after_the_launch_reaches_a_replaced_agent() {
    let mut world = World::start().await;
    world.agentd.scenario(&json!({
        "models": [{"id": "mock-model", "name": "Mock", "provider": "anthropic"}],
        "max_retries": 0,
        "needs_credentials": true,
    }));
    let id = world.create_session(json!({})).await;

    // No key yet: the request fails at the connection level. A fresh agent failing isn't
    // restarted; the summary carries the problem.
    let mark = world.turn_mark(&id);
    world.send_prompt(&id, "hello").await;
    let failed = world
        .wait_session(&id, "the failed turn", |s| {
            s["last_turn_end_seq"].as_u64() > Some(mark)
                && s["state"] != "working"
                && s["model_unreachable"].is_object()
        })
        .await;
    assert_eq!(failed["last_error"], "Connection error.", "{failed}");
    assert_eq!(failed["model_unreachable"]["error"], "Connection error.");

    // The key arrives through Settings › Models: the next prompt goes to a new agent, launched
    // with the provider in its agent dir (a stand-in, never the key).
    world
        .ui
        .ok(
            "models.set_key",
            json!({"provider": "anthropic", "key": "sk-ant-api03-fake-0000"}),
        )
        .await;
    let mark = world.turn_mark(&id);
    world.send_prompt(&id, "hello again").await;
    let done = world
        .wait_session(&id, "the second turn", |s| {
            s["last_turn_end_seq"].as_u64() > Some(mark) && s["state"] != "working"
        })
        .await;
    assert_eq!(done["last_outcome"], "completed", "{done}");
    assert!(done.get("model_unreachable").is_none(), "{done}");
    let auth = std::fs::read_to_string(world.agentd.path().join(".pi/agent/auth.json")).unwrap();
    assert!(auth.contains("controlroom-placeholder"), "{auth}");
    assert!(
        !auth.contains("sk-ant-api03-fake"),
        "the key reached the agent: {auth}"
    );
}

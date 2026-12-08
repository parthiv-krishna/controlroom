//! A credential added after the agent started: the agent keeps its launch's credential routes,
//! so its model requests fail at the connection level ("Connection error.", as when nono's proxy
//! has no route for the provider) and the summary says the model is unreachable. The key added
//! in Settings › Models makes the running agent stale, so the agent daemon replaces it by itself
//! (no `session.restart`): the next request gets through, and the problem ends.

use controlroom_e2e::world::World;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_added_after_the_launch_reaches_a_replaced_agent() {
    let mut world = World::start().await;
    world.agentd.scenario(&json!({
        "models": [{"id": "mock-model", "name": "Mock", "provider": "anthropic"}],
        "max_retries": 0,
        "needs_credentials": true,
    }));
    let devbox = world.devbox.id.clone();
    let id = world
        .create_session(&[(&devbox, "~/work")], json!({}))
        .await;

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

    // The key arrives through Settings › Models: the idle agent is replaced with a launch that
    // has it.
    let launched = world.session(&id)["updated_at"].clone();
    world
        .ui
        .ok(
            "models.set_key",
            json!({"provider": "anthropic", "key": "sk-ant-api03-fake-0000"}),
        )
        .await;
    world
        .wait_session(&id, "the replaced agent", |s| {
            s["agent_live"] == true && s["state"] != "starting" && s["updated_at"] != launched
        })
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
}

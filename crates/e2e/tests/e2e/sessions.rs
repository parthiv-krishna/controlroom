//! Sessions through the UI with the real agent daemon: a question the agent asks reaches the UI
//! and its answer wakes the agent once; a run survives an agent daemon restart, and a
//! controller restart only reconnects.

use controlroom_controller::test_support::op;
use controlroom_e2e::script::{gate, say, scenario, tool};
use controlroom_e2e::world::World;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_reaches_the_ui_and_its_answer_wakes_the_agent() {
    let mut world = World::start().await;
    let question = json!({"call_id": "c_ask", "questions": [{
        "text": "Which branch?",
        "options": [{"label": "main", "description": null}],
        "multi": false,
        "free_text": false
    }]});
    world.agentd.scenario(&scenario(vec![
        tool("c_ask", "ask_user", &[("question.ask", question)]),
        say("Asked."),
        say("On main."),
    ]));
    let id = world.create_session(json!({"name": "triage"})).await;
    world.prompt(&id, "start").await;
    let s = world
        .wait_session(&id, "the question", |s| {
            s["requests"].as_array().is_some_and(|r| !r.is_empty())
        })
        .await;
    let request = s["requests"][0].clone();
    assert_eq!(request["kind"], "question", "{request}");
    assert_eq!(s["attention"], "question");

    let mark = world.turn_mark(&id);
    world
        .ui
        .ok(
            "request.respond",
            json!({"op_id": op(), "id": id, "request_id": request["id"],
                   "response": {"kind": "answers",
                                "answers": [{"question_id": "q1", "selected": ["main"]}]}}),
        )
        .await;
    let done = world.wait_turn(&id, mark).await;
    assert_eq!(done["preview"], "On main.", "{done}");
    assert_eq!(done["requests"], json!([]));
    let mut timeline = world.timeline(&id).await;
    world
        .until(&mut timeline, "the answer's run", |t| {
            !t.injected_runs("answer").is_empty()
        })
        .await;
    assert_eq!(timeline.injected_runs("answer").len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_survives_restarts_of_the_agent_daemon_and_the_controller() {
    let mut world = World::start().await;
    world
        .agentd
        .scenario(&scenario(vec![gate("hold", "Built."), say("Again.")]));
    let id = world.create_session(json!({})).await;

    // The agent keeps running while its agent daemon restarts; its reply arrives once.
    let mark = world.turn_mark(&id);
    world.send_prompt(&id, "build").await;
    world.agentd.wait_gate("hold").await;
    world.restart_agentd().await;
    world.agentd.release("hold");
    let done = world.wait_turn(&id, mark).await;
    assert_eq!(done["preview"], "Built.", "{done}");
    let mut timeline = world.timeline(&id).await;
    world
        .until(&mut timeline, "the prompt", |t| !t.user_texts().is_empty())
        .await;
    assert_eq!(timeline.user_texts(), ["build"]);

    // A controller restart reconnects; the session carries on.
    world.restart_controller().await;
    world
        .wait_session(&id, "back in the feed", |s| s["state"] == "idle")
        .await;
    world.prompt(&id, "again").await;
    assert_eq!(world.session(&id)["preview"], "Again.");
}

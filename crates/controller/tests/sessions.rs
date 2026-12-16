//! The UI API's sessions against a fake agent daemon: sessions in the state feed, session
//! creation and pass-through, shared session subscriptions, and schedules on sessions.

mod support;

use controlroom_controller::test_support::{FakeAgentd, op, session_summary, text};
use controlroom_protocol::UnixMillis;
use controlroom_protocol::ids::SessionId;
use controlroom_protocol::session::SessionState;
use serde_json::{Value, json};
use support::{controller_with_agentd, ui};

fn s(id: SessionId) -> String {
    id.to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_feed_shows_the_agent_daemons_sessions() {
    let agentd = FakeAgentd::start().await;
    let setup = controller_with_agentd(&agentd.manifest());
    let mut next = ui(&setup.controller, "laptop").await;
    let mut phone = ui(&setup.controller, "phone").await;
    agentd.wait_connected(1).await;

    let (a, b, c) = (
        SessionId::generate(),
        SessionId::generate(),
        SessionId::generate(),
    );
    let mut first = session_summary(a);
    first.created_at = UnixMillis(1);
    let mut second = session_summary(b);
    second.created_at = UnixMillis(2);
    agentd.upsert_session(first);
    agentd.upsert_session(second.clone());
    agentd.upsert_session(session_summary(c));
    next.wait("three sessions", |m| m.sessions.len() == 3).await;

    // Linking a task shows on the task.
    let task = next.ok("tasks.create", json!({"title": "ship"})).await;
    let linked = next
        .ok(
            "tasks.link",
            json!({"task_id": task["id"], "session_id": a}),
        )
        .await;
    let link = json!([{"agent": "agent-alpha", "session_id": a}]);
    assert_eq!(linked["links"], link);

    // Another tab sees the same sessions and tasks.
    phone
        .wait("the other tab sees the sessions and the task", |m| {
            m.sessions.len() == 3
                && m.tasks
                    .get(task["id"].as_str().unwrap())
                    .is_some_and(|t| t["links"] == link)
        })
        .await;

    // A closed session stays in the feed; deleting one removes it.
    second.state = SessionState::Closed;
    agentd.upsert_session(second);
    next.wait("b is closed", |m| m.sessions[&s(b)]["state"] == "closed")
        .await;
    agentd.remove_session(c);
    next.wait("c is gone", |m| !m.sessions.contains_key(&s(c)))
        .await;

    // A reconnecting agent daemon resumes the feed (no snapshot needed: nothing changed).
    agentd.drop_connection();
    agentd.wait_connected(2).await;
    agentd.upsert_session(session_summary(c));
    next.wait("c is back", |m| m.sessions.contains_key(&s(c)))
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sessions_are_created_and_driven_through_the_agent_daemon() {
    let agentd = FakeAgentd::start().await;
    let setup = controller_with_agentd(&agentd.manifest());
    let mut next = ui(&setup.controller, "laptop").await;
    agentd.wait_connected(1).await;
    let task = next.ok("tasks.create", json!({"title": "ship"})).await;

    // The controller fills the prompt's origin, then links the task.
    let params = json!({
        "op_id": op(),
        "agent": "agent-alpha",
        "name": "triage",
        "prompt": {"content": text("hi"), "origin": {"kind": "user", "device": {"device_id": "evil", "label": "x"}}},
        "task_ids": [task["id"]],
    });
    let created = next.ok("session.create", params.clone()).await;
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    let sent = &agentd.calls("session.create")[0];
    assert_eq!(sent["name"], "triage");
    assert_eq!(sent["prompt"]["origin"]["device"]["device_id"], "laptop");
    assert!(sent.get("task_ids").is_none() && sent.get("agent").is_none());
    next.wait("the task is linked and in progress", |m| {
        let t = &m.tasks[task["id"].as_str().unwrap()];
        t["links"] == json!([{"agent": "agent-alpha", "session_id": session}])
            && t["status"] == "doing"
    })
    .await;
    next.wait("the session is in the feed", |m| {
        m.sessions.contains_key(&session)
    })
    .await;
    // A retry is the same session.
    let again = next.ok("session.create", params).await;
    assert_eq!(again["session"]["id"], json!(session));

    // Pass-through: the controller's attribution replaces the client's.
    next.ok(
        "session.prompt",
        json!({"op_id": op(), "id": session, "content": text("more"),
               "origin": {"kind": "user", "device": null}}),
    )
    .await;
    let prompt = &agentd.calls("session.prompt")[0];
    assert_eq!(prompt["origin"]["device"]["device_id"], "laptop");
    next.ok(
        "request.respond",
        json!({"op_id": op(), "id": session, "request_id": "r1",
               "response": {"kind": "dismiss"}, "by": {"device_id": "evil", "label": "x"}}),
    )
    .await;
    assert_eq!(
        agentd.calls("request.respond")[0]["by"]["device_id"],
        "laptop"
    );
    next.ok(
        "notice.dismiss",
        json!({"op_id": op(), "id": session, "item_id": "notice-1",
               "by": {"device_id": "evil", "label": "x"}}),
    )
    .await;
    assert_eq!(
        agentd.calls("notice.dismiss")[0]["by"]["device_id"],
        "laptop"
    );

    // Two tabs share one agent daemon subscription; text arrives once per tab.
    let mut tab = ui(&setup.controller, "phone").await;
    let first = next
        .ok(
            "session.subscribe",
            json!({"id": session, "since_seq": 0, "timeline": true}),
        )
        .await;
    tab.ok(
        "session.subscribe",
        json!({"id": session, "since_seq": 0, "timeline": true}),
    )
    .await;
    assert_eq!(agentd.calls("session.subscribe").len(), 1);
    let id: SessionId = session.parse().unwrap();
    agentd.append_text(id, 1, "hello");
    for ui in [&mut next, &mut tab] {
        let events = ui
            .notification("session.events", |n| n["method"] == "session.events")
            .await;
        assert_eq!(events["params"]["ops"][0]["text"], "hello");
    }
    assert!(first["detail"].is_object());

    // Schedules wake sessions through the agent daemon.
    let schedule = next
        .ok(
            "schedules.create",
            json!({"session_id": session, "name": "inbox", "spec": {"kind": "interval", "every_s": 3600},
                   "timezone": "UTC", "message": "check"}),
        )
        .await;
    next.ok("schedules.run_now", json!({"schedule_id": schedule["id"]}))
        .await;
    let fired = agentd
        .calls("session.prompt")
        .into_iter()
        .find(|p| p["origin"]["kind"] == "schedule")
        .unwrap();
    assert_eq!(fired["origin"]["schedule_id"], schedule["id"]);
    assert!(
        fired["op_id"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{}:", schedule["id"].as_str().unwrap()))
    );

    // Without the agent daemon, pass-through calls time out at once.
    drop(agentd);
    let error = next
        .err(
            "session.cancel",
            json!({"op_id": op(), "id": session}),
            "timeout",
        )
        .await;
    assert_eq!(error["data"]["kind"], Value::from("timeout"));
}

//! Idle stop and start on demand against a fake agent daemon and a fake `systemctl`, on a manual
//! clock: an agent idle for its window is stopped and sleeps (also across a controller restart);
//! each idle condition keeps it awake; a call to it starts it and is held until it is back,
//! within a deadline and a bound; a due schedule wakes it; a read mark waits for it without
//! waking it; a stopped or failed agent is never started by a call.
#![cfg(unix)]

mod support;

use std::path::Path;
use std::time::Duration;

use controlroom_controller::test_support::{
    FakeAccounts, FakeAgentd, FakeSystemctl, UiDriver, op, session_summary, text, wait_until,
    write_manifest,
};
use controlroom_controller::{Clock, Controller, ControllerConfig, Identity, ManualClock, Tuning};
use controlroom_protocol::UnixMillis;
use controlroom_protocol::agentd::Terminal;
use controlroom_protocol::ids::{AgentId, RemotePath, SessionId, TerminalId};
use controlroom_protocol::session::SessionState;
use serde_json::{Value, json};
use support::{config, ui};

const ALPHA: &str = "agent-alpha";
const UNIT: &str = "microvm@agent-alpha.service";
/// Monday 2025-01-06 08:00 UTC.
const T0: i64 = 1_736_150_400_000;
/// The idle window the tests declare.
const WINDOW: Duration = Duration::from_secs(600);

/// An agent stopped after [`WINDOW`] idle, running, with its unit active.
async fn idle_agent() -> (FakeAgentd, FakeSystemctl) {
    let alpha = FakeAgentd::named(ALPHA).await;
    alpha.set_idle_stop(u32::try_from(WINDOW.as_secs()).unwrap());
    let systemctl = FakeSystemctl::new();
    systemctl.set(UNIT, "active");
    (alpha, systemctl)
}

/// A controller on `agent` and `systemctl` with the store `dir`/controller.sqlite, looking at
/// the agents often, on `clock`.
fn start(
    dir: &Path,
    agent: &FakeAgentd,
    systemctl: &FakeSystemctl,
    clock: &Clock,
    tuning: Tuning,
) -> Controller {
    Controller::start(configured(dir, agent, systemctl, clock, tuning)).unwrap()
}

/// The configuration [`start`] starts.
fn configured(
    dir: &Path,
    agent: &FakeAgentd,
    systemctl: &FakeSystemctl,
    clock: &Clock,
    tuning: Tuning,
) -> ControllerConfig {
    let manifest = dir.join("agents.json");
    write_manifest(&manifest, &[agent]);
    let mut config = config(&dir.join("controller.sqlite"), None);
    config.agents_manifest = Some(manifest);
    config.systemctl = Some(systemctl.program());
    config.tuning = Tuning {
        agent_poll: Duration::from_millis(50),
        clock: clock.clone(),
        ..tuning
    };
    config
}

fn manual() -> (Clock, ManualClock) {
    Clock::manual(UnixMillis(T0))
}

/// A session in `state` on the agent daemon (made before the controller starts, so its
/// snapshot has it).
fn session(agentd: &FakeAgentd, state: SessionState) -> SessionId {
    let id = SessionId::generate();
    let mut s = session_summary(id);
    s.state = state;
    agentd.upsert_session(s);
    id
}

async fn wait_state(ui: &mut UiDriver, state: &str) {
    ui.wait(&format!("{ALPHA} {state}"), |m| {
        m.agent_state(ALPHA) == state
    })
    .await;
}

/// Waits until the agent manager looked at the agents twice more: whatever it saw before has
/// been acted on.
async fn two_looks(systemctl: &FakeSystemctl) {
    let seen = systemctl.shows();
    wait_until("two looks at the agents", || systemctl.shows() >= seen + 2).await;
}

/// How often the VM unit was stopped.
fn stops(systemctl: &FakeSystemctl) -> usize {
    let stop = format!("stop {UNIT}");
    systemctl.calls().iter().filter(|c| **c == stop).count()
}

fn stopped(systemctl: &FakeSystemctl) -> bool {
    stops(systemctl) > 0
}

fn started(systemctl: &FakeSystemctl) -> bool {
    systemctl.calls().contains(&format!("start {UNIT}"))
}

/// The idle window passes without the agent being stopped (`why` it stays awake).
async fn stays_awake(clock: &ManualClock, systemctl: &FakeSystemctl, why: &str) {
    two_looks(systemctl).await;
    clock.advance(WINDOW * 2);
    two_looks(systemctl).await;
    assert!(!stopped(systemctl), "stopped although {why}");
}

/// The agent sleeps (once the idle window passed): its unit is stopped, and its daemon goes
/// down with its VM.
async fn falls_asleep(
    ui: &mut UiDriver,
    clock: &ManualClock,
    systemctl: &FakeSystemctl,
    alpha: &FakeAgentd,
) {
    let before = stops(systemctl);
    two_looks(systemctl).await;
    clock.advance(WINDOW);
    wait_until("the idle stop", || stops(systemctl) > before).await;
    alpha.set_down(true);
    wait_state(ui, "sleeping").await;
}

/// The test's `systemctl` started the VM: its daemon comes up.
async fn boots(systemctl: &FakeSystemctl, alpha: &FakeAgentd) {
    wait_until("the wake", || started(systemctl)).await;
    alpha.set_down(false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_idle_agent_sleeps_and_a_prompt_wakes_it_and_waits_for_it() {
    let (alpha, systemctl) = idle_agent().await;
    let (clock, time) = manual();
    let dir = tempfile::tempdir().unwrap();
    let id = session(&alpha, SessionState::Idle);
    let controller = start(dir.path(), &alpha, &systemctl, &clock, support::tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, "running").await;
    laptop
        .wait("the session", |m| m.sessions.contains_key(&id.to_string()))
        .await;
    assert_eq!(
        laptop.mirror.agents[ALPHA]["declaration"]["idle_stop_s"],
        600
    );

    // Not before its window has passed.
    two_looks(&systemctl).await;
    time.advance(WINDOW - Duration::from_secs(1));
    two_looks(&systemctl).await;
    assert!(!stopped(&systemctl), "stopped before its window passed");
    time.advance(Duration::from_secs(1));
    wait_until("the idle stop", || stopped(&systemctl)).await;
    alpha.set_down(true);
    wait_state(&mut laptop, "sleeping").await;
    assert!(
        laptop.mirror.sessions.contains_key(&id.to_string()),
        "its sessions stay"
    );
    two_looks(&systemctl).await;
    assert_eq!(
        systemctl.calls(),
        [format!("stop {UNIT}")],
        "asleep: nothing else"
    );

    // A prompt wakes it and waits for it.
    let prompt = laptop
        .send(
            "session.prompt",
            json!({"op_id": op(), "id": id, "content": text("still there?")}),
        )
        .await;
    wait_state(&mut laptop, "waking").await;
    boots(&systemctl, &alpha).await;
    let answer = laptop.response(prompt).await;
    assert!(answer.get("error").is_none(), "{answer}");
    assert_eq!(alpha.prompts().len(), 1);
    wait_state(&mut laptop, "running").await;
    assert_eq!(
        systemctl.calls(),
        [format!("stop {UNIT}"), format!("start {UNIT}")]
    );

    // It sleeps again after a whole window idle.
    falls_asleep(&mut laptop, &time, &systemctl, &alpha).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whatever_runs_or_is_about_to_keeps_an_agent_awake() {
    let (alpha, systemctl) = idle_agent().await;
    let (clock, time) = manual();
    let dir = tempfile::tempdir().unwrap();
    let id = session(&alpha, SessionState::Working);
    let controller = start(dir.path(), &alpha, &systemctl, &clock, support::tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, "running").await;
    laptop
        .wait("working", |m| {
            m.session(&id.to_string())["state"] == "working"
        })
        .await;
    stays_awake(&time, &systemctl, "a session works").await;

    for state in [
        SessionState::Starting,
        SessionState::AwaitingPermission,
        SessionState::AwaitingInput,
    ] {
        let mut s = session_summary(id);
        s.state = state;
        alpha.upsert_session(s);
        let shown = serde_json::to_value(state).unwrap();
        laptop
            .wait("the state", |m| {
                m.session(&id.to_string())["state"] == shown
            })
            .await;
        stays_awake(&time, &systemctl, &format!("a session is {shown}")).await;
    }

    let mut queued = session_summary(id);
    queued.queue.len = 1;
    alpha.upsert_session(queued);
    laptop
        .wait("queued", |m| {
            m.session(&id.to_string())["queue"]["len"] == 1
        })
        .await;
    stays_awake(&time, &systemctl, "something is queued").await;
    alpha.upsert_session(session_summary(id));
    laptop
        .wait("idle", |m| m.session(&id.to_string())["queue"]["len"] == 0)
        .await;

    // A terminal stream into its VM.
    let terminal = TerminalId::generate();
    alpha.terminals().add(Terminal {
        id: terminal,
        name: "work".into(),
        cwd: RemotePath::new("~"),
        created_at: UnixMillis(1),
    });
    let principal = controller.resolve(&Identity::DevToken).unwrap();
    let stream = controller
        .open_trusted_terminal(principal.clone(), AgentId::new(ALPHA), terminal)
        .await
        .unwrap();
    wait_until("the stream", || {
        controller.terminal_streams(&principal.owner) == 1
    })
    .await;
    stays_awake(&time, &systemctl, "a terminal stream is open").await;
    drop(stream);
    wait_until("the stream ends", || {
        controller.terminal_streams(&principal.owner) == 0
    })
    .await;

    // A schedule due within the window (also one due again and again), but not one after it.
    let schedule = laptop
        .ok(
            "schedules.create",
            json!({"session_id": id, "name": "inbox", "spec": {"kind": "interval", "every_s": 300},
                   "timezone": "UTC", "message": "check"}),
        )
        .await;
    stays_awake(&time, &systemctl, "a schedule is due within the window").await;
    laptop
        .ok(
            "schedules.update",
            json!({"schedule_id": schedule["id"], "spec": {"kind": "interval", "every_s": 3600}}),
        )
        .await;
    // Calls to it are activity: each starts its window over.
    for _ in 0..3 {
        two_looks(&systemctl).await;
        time.advance(WINDOW / 2);
        laptop
            .ok(
                "session.prompt",
                json!({"op_id": op(), "id": id, "content": text("hi")}),
            )
            .await;
    }
    two_looks(&systemctl).await;
    assert!(!stopped(&systemctl), "stopped right after a call");

    // Nothing left: it sleeps.
    falls_asleep(&mut laptop, &time, &systemctl, &alpha).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sleeping_agent_still_sleeps_after_a_controller_restart_and_wakes_on_demand() {
    let (alpha, systemctl) = idle_agent().await;
    let (clock, time) = manual();
    let dir = tempfile::tempdir().unwrap();
    let id = session(&alpha, SessionState::Idle);
    let controller = start(dir.path(), &alpha, &systemctl, &clock, support::tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, "running").await;
    laptop
        .wait("the session", |m| m.sessions.contains_key(&id.to_string()))
        .await;
    falls_asleep(&mut laptop, &time, &systemctl, &alpha).await;
    drop(laptop);
    controller.shutdown().await;

    let controller = start(dir.path(), &alpha, &systemctl, &clock, support::tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, "sleeping").await;
    assert!(
        laptop.mirror.sessions.contains_key(&id.to_string()),
        "its saved sessions"
    );
    // Opening its session wakes it: the transcript is in its VM.
    let subscribe = laptop
        .send(
            "session.subscribe",
            json!({"id": id, "since_seq": 0, "timeline": true}),
        )
        .await;
    boots(&systemctl, &alpha).await;
    let answer = laptop.response(subscribe).await;
    assert!(answer.get("error").is_none(), "{answer}");
    wait_state(&mut laptop, "running").await;

    // Stopped by the user, it stays stopped across a restart.
    laptop.ok("agent.stop", json!({"agent": ALPHA})).await;
    alpha.set_down(true);
    wait_state(&mut laptop, "stopped").await;
    drop(laptop);
    controller.shutdown().await;
    let controller = start(dir.path(), &alpha, &systemctl, &clock, support::tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, "stopped").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_call_fails_after_the_deadline_and_beyond_the_bound() {
    let (alpha, systemctl) = idle_agent().await;
    let (clock, time) = manual();
    let dir = tempfile::tempdir().unwrap();
    let tuning = Tuning {
        wake_deadline: Duration::from_millis(500),
        max_held_calls: 1,
        ..support::tuning()
    };
    let id = session(&alpha, SessionState::Idle);
    let controller = start(dir.path(), &alpha, &systemctl, &clock, tuning);
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, "running").await;
    laptop
        .wait("the session", |m| m.sessions.contains_key(&id.to_string()))
        .await;
    falls_asleep(&mut laptop, &time, &systemctl, &alpha).await;

    // Its VM starts, but its daemon never comes up. The wake follows the held call, so the
    // next call is one too many.
    let prompt = |text_: &str| json!({"op_id": op(), "id": id, "content": text(text_)});
    let held = laptop.send("session.prompt", prompt("one")).await;
    wait_until("the wake", || started(&systemctl)).await;
    let refused = laptop
        .err(
            "session.create",
            json!({"op_id": op(), "agent": ALPHA}),
            "busy",
        )
        .await;
    assert!(
        refused["message"].as_str().unwrap().contains("wake"),
        "{refused}"
    );
    let answer = laptop.response(held).await;
    assert_eq!(
        answer["error"]["data"],
        json!({"kind": "agent_starting", "agent": ALPHA}),
        "{answer}"
    );
    // It failed to wake, and says so; nothing reached it.
    wait_state(&mut laptop, "failed").await;
    assert_eq!(
        laptop.mirror.agents[ALPHA]["error"],
        "it didn't wake in time"
    );
    assert!(alpha.prompts().is_empty());
    assert!(alpha.calls("session.create").is_empty());
    // A call now fails at once, like one to any failed agent.
    laptop
        .err("session.prompt", prompt("two"), "agent_failed")
        .await;
    // Back after all: it runs.
    alpha.set_down(false);
    wait_state(&mut laptop, "running").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_or_failed_agent_is_never_started_by_a_call() {
    let (alpha, systemctl) = idle_agent().await;
    let (clock, _time) = manual();
    let dir = tempfile::tempdir().unwrap();
    let id = session(&alpha, SessionState::Idle);
    let controller = start(dir.path(), &alpha, &systemctl, &clock, support::tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, "running").await;
    laptop
        .wait("the session", |m| m.sessions.contains_key(&id.to_string()))
        .await;

    laptop.ok("agent.stop", json!({"agent": ALPHA})).await;
    alpha.set_down(true);
    wait_state(&mut laptop, "stopped").await;
    let prompt = json!({"op_id": op(), "id": id, "content": text("hi")});
    laptop
        .err("session.prompt", prompt.clone(), "agent_stopped")
        .await;
    laptop
        .err(
            "session.subscribe",
            json!({"id": id, "since_seq": 0, "timeline": true}),
            "agent_stopped",
        )
        .await;
    systemctl.set(UNIT, "failed");
    wait_state(&mut laptop, "failed").await;
    laptop.err("session.prompt", prompt, "agent_failed").await;
    two_looks(&systemctl).await;
    assert_eq!(
        systemctl.calls(),
        [format!("stop {UNIT}")],
        "nothing started it"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_due_schedule_wakes_a_sleeping_agent() {
    let (alpha, systemctl) = idle_agent().await;
    let (clock, time) = manual();
    let dir = tempfile::tempdir().unwrap();
    let id = session(&alpha, SessionState::Idle);
    let controller = start(dir.path(), &alpha, &systemctl, &clock, support::tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, "running").await;
    laptop
        .wait("the session", |m| m.sessions.contains_key(&id.to_string()))
        .await;
    // Due after the window: it doesn't keep the agent awake.
    let schedule = laptop
        .ok(
            "schedules.create",
            json!({"session_id": id, "name": "inbox", "spec": {"kind": "interval", "every_s": 3600},
                   "timezone": "UTC", "message": "check"}),
        )
        .await;
    falls_asleep(&mut laptop, &time, &systemctl, &alpha).await;

    // Due: the delivery wakes the agent and waits for it.
    time.set(UnixMillis(schedule["next_run"].as_i64().unwrap()));
    boots(&systemctl, &alpha).await;
    let sid = schedule["id"].as_str().unwrap().to_owned();
    laptop
        .wait("the run", |m| {
            m.schedules[&sid]["recent_runs"][0]["outcome"] == "fired"
        })
        .await;
    let prompts = alpha.prompts();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0]["origin"]["kind"], "schedule");
    assert_eq!(laptop.mirror.agent_state(ALPHA), "running");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_read_mark_waits_for_a_sleeping_agent_without_waking_it() {
    let (alpha, systemctl) = idle_agent().await;
    let (clock, time) = manual();
    let dir = tempfile::tempdir().unwrap();
    let id = SessionId::generate();
    let mut finished = session_summary(id);
    finished.last_turn_end_seq = controlroom_protocol::Seq(7);
    finished.unread = true;
    alpha.upsert_session(finished);
    let controller = start(dir.path(), &alpha, &systemctl, &clock, support::tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, "running").await;
    laptop
        .wait("unread", |m| m.session(&id.to_string())["unread"] == true)
        .await;
    falls_asleep(&mut laptop, &time, &systemctl, &alpha).await;

    // Answered at once, shown read, and nothing woke.
    let cursor = laptop
        .ok(
            "session.mark_read",
            json!({"op_id": op(), "id": id, "seq": 7}),
        )
        .await;
    assert_eq!(cursor, json!({"read_seq": 7, "unread": false}));
    laptop
        .wait("read", |m| m.session(&id.to_string())["unread"] == false)
        .await;
    two_looks(&systemctl).await;
    assert!(!started(&systemctl));
    assert_eq!(laptop.mirror.agent_state(ALPHA), "sleeping");

    // Delivered once it is back (woken by the user), before anything else.
    laptop.ok("agent.start", json!({"agent": ALPHA})).await;
    assert_eq!(laptop.mirror.agent_state(ALPHA), "waking");
    boots(&systemctl, &alpha).await;
    wait_until("the read mark", || {
        !alpha.calls("session.mark_read").is_empty()
    })
    .await;
    let marks: Vec<Value> = alpha.calls("session.mark_read");
    assert_eq!((marks.len(), &marks[0]["seq"]), (1, &json!(7)));
    wait_state(&mut laptop, "running").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settings_models_show_a_sleeping_agents_last_catalog_without_waking_it() {
    let (alpha, systemctl) = idle_agent().await;
    alpha.answer_with(
        "models.catalog",
        json!({"models": [{"provider": "mock", "id": "m", "name": "M", "reasoning": false}],
               "error": null, "usage": {}}),
    );
    let accounts = FakeAccounts::start().await;
    let (clock, time) = manual();
    let dir = tempfile::tempdir().unwrap();
    let mut config = configured(dir.path(), &alpha, &systemctl, &clock, support::tuning());
    config.accounts_socket = Some(accounts.socket().to_owned());
    let controller = Controller::start(config).unwrap();
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, "running").await;
    let models = json!([{"provider": "mock", "id": "m", "name": "M", "reasoning": false}]);
    assert_eq!(laptop.ok("models.list", json!({})).await["models"], models);
    falls_asleep(&mut laptop, &time, &systemctl, &alpha).await;

    let state = laptop.ok("models.list", json!({})).await;
    assert_eq!(
        (&state["models"], &state["models_error"]),
        (&models, &Value::Null)
    );
    two_looks(&systemctl).await;
    assert!(!started(&systemctl), "asking for its models woke it");
}

//! Several agents: the agent manager against fake agent daemons and a fake `systemctl`.
//! Sessions are keyed by the agent whose link reported them; calls go to that agent only; an
//! agent is started, stopped and restarted through `systemctl`; a changed configuration
//! restarts an agent at a safe point, an incompatible one at once; one agent's flood of
//! summaries is coalesced and capped while the others carry on.
#![cfg(unix)]

mod support;

use std::path::Path;
use std::time::Duration;

use controlroom_controller::test_support::{
    FakeAgentd, FakeSystemctl, UiDriver, op, session_summary, text, wait_until, write_manifest,
};
use controlroom_controller::{Controller, Rate, Tuning};
use controlroom_protocol::ids::SessionId;
use controlroom_protocol::session::SessionState;
use controlroom_protocol::{ErrorData, ProtocolVersion, RpcError};
use serde_json::json;
use support::{config, ui};

const ALPHA: &str = "agent-alpha";
const BETA: &str = "agent-beta";

/// Two agents, both up.
async fn two_agents() -> (FakeAgentd, FakeAgentd) {
    (
        FakeAgentd::named(ALPHA).await,
        FakeAgentd::named(BETA).await,
    )
}

/// A controller on `agents` (and `systemctl`, if given), with fast looks at the agents.
fn start(
    dir: &Path,
    agents: &[&FakeAgentd],
    systemctl: Option<&FakeSystemctl>,
    tuning: Tuning,
) -> Controller {
    let manifest = dir.join("agents.json");
    write_manifest(&manifest, agents);
    let mut config = config(&dir.join("controller.sqlite"), None);
    config.agents_manifest = Some(manifest);
    config.systemctl = systemctl.map(FakeSystemctl::program);
    config.tuning = Tuning {
        agent_poll: Duration::from_millis(50),
        ..tuning
    };
    Controller::start(config).unwrap()
}

fn tuning() -> Tuning {
    support::tuning()
}

/// A session of `agentd` in `state`.
fn session(agentd: &FakeAgentd, state: SessionState) -> SessionId {
    let id = SessionId::generate();
    let mut s = session_summary(id);
    s.state = state;
    agentd.upsert_session(s);
    id
}

async fn wait_state(ui: &mut UiDriver, agent: &str, state: &str) {
    ui.wait(&format!("{agent} {state}"), |m| {
        m.agent_state(agent) == state
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_agent_has_its_own_sessions_and_calls_go_to_it_only() {
    let (alpha, beta) = two_agents().await;
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha, &beta], None, tuning());
    let mut laptop = ui(&controller, "laptop").await;
    alpha.wait_connected(1).await;
    beta.wait_connected(1).await;
    wait_state(&mut laptop, ALPHA, "running").await;
    wait_state(&mut laptop, BETA, "running").await;

    let a = session(&alpha, SessionState::Idle);
    let b = session(&beta, SessionState::Idle);
    laptop
        .wait("both sessions, each with its agent", |m| {
            m.session(&a.to_string())["agent"] == ALPHA
                && m.session(&b.to_string())["agent"] == BETA
        })
        .await;

    // Calls about a session go to its agent's daemon only.
    laptop
        .ok(
            "session.prompt",
            json!({"op_id": op(), "id": b, "content": text("hi beta")}),
        )
        .await;
    laptop
        .ok(
            "session.subscribe",
            json!({"id": a, "since_seq": 0, "timeline": true}),
        )
        .await;
    assert_eq!(beta.calls("session.prompt").len(), 1);
    assert!(alpha.calls("session.prompt").is_empty());
    assert_eq!(alpha.calls("session.subscribe").len(), 1);
    assert!(beta.calls("session.subscribe").is_empty());
    laptop.ok("settings.get", json!({"agent": BETA})).await;
    assert_eq!(beta.calls("settings.get"), [json!({})], "without the agent");
    assert!(alpha.calls("settings.get").is_empty());
    laptop
        .err(
            "settings.get",
            json!({"agent": "agent-gamma"}),
            "invalid_params",
        )
        .await;

    // Beta reports alpha's session id: refused, and alpha's session stays alpha's.
    let mut forged = session_summary(a);
    forged.preview = "beta's".into();
    beta.upsert_session(forged);
    let later = session(&beta, SessionState::Idle);
    laptop
        .wait("beta's next session", |m| {
            m.sessions.contains_key(&later.to_string())
        })
        .await;
    let shown = laptop.mirror.session(&a.to_string());
    assert_eq!(
        (shown["agent"].as_str(), shown["preview"].as_str()),
        (Some(ALPHA), Some(""))
    );
    laptop
        .ok("session.cancel", json!({"op_id": op(), "id": a}))
        .await;
    assert_eq!(alpha.calls("session.cancel").len(), 1);
    assert!(beta.calls("session.cancel").is_empty());

    // A subagent runs on its parent's agent: contact never crosses agents.
    laptop
        .err(
            "session.create",
            json!({"op_id": op(), "agent": BETA, "parent_id": a}),
            "invalid_params",
        )
        .await;
    assert!(beta.calls("session.create").is_empty());

    // A task links sessions of both agents, each with its agent.
    let task = laptop.ok("tasks.create", json!({"title": "ship"})).await;
    for s in [a, b] {
        laptop
            .ok(
                "tasks.link",
                json!({"task_id": task["id"], "session_id": s}),
            )
            .await;
    }
    laptop
        .wait("the task links name the agents", |m| {
            m.tasks[task["id"].as_str().unwrap()]["links"]
                == json!([{"agent": ALPHA, "session_id": a}, {"agent": BETA, "session_id": b}])
        })
        .await;
    laptop
        .err(
            "tasks.link",
            json!({"task_id": task["id"], "session_id": SessionId::generate()}),
            "unknown_session",
        )
        .await;

    // Schedules wake their session on its agent.
    let schedule = laptop
        .ok(
            "schedules.create",
            json!({"session_id": b, "name": "inbox", "spec": {"kind": "interval", "every_s": 3600},
                   "timezone": "UTC", "message": "check"}),
        )
        .await;
    assert_eq!(schedule["agent"], BETA);
    laptop
        .ok("schedules.run_now", json!({"schedule_id": schedule["id"]}))
        .await;
    assert_eq!(beta.calls("session.prompt").len(), 2);
    assert!(alpha.calls("session.prompt").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_agent_says_so_and_the_others_keep_working() {
    let (alpha, beta) = two_agents().await;
    let systemctl = FakeSystemctl::new();
    for agent in [ALPHA, BETA] {
        systemctl.set(&format!("microvm@{agent}.service"), "active");
    }
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha, &beta], Some(&systemctl), tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, ALPHA, "running").await;
    wait_state(&mut laptop, BETA, "running").await;
    let a = session(&alpha, SessionState::Idle);
    let b = session(&beta, SessionState::Idle);
    laptop
        .wait("both sessions", |m| {
            m.sessions.contains_key(&a.to_string()) && m.sessions.contains_key(&b.to_string())
        })
        .await;

    // The user stops beta: systemctl stops its VM, which takes its daemon down.
    laptop.ok("agent.stop", json!({"agent": BETA})).await;
    assert_eq!(systemctl.calls(), ["stop microvm@agent-beta.service"]);
    beta.set_down(true);
    wait_state(&mut laptop, BETA, "stopped").await;
    assert!(
        laptop.mirror.sessions.contains_key(&b.to_string()),
        "its sessions stay"
    );
    let error = laptop
        .err(
            "session.prompt",
            json!({"op_id": op(), "id": b, "content": text("hi")}),
            "agent_stopped",
        )
        .await;
    assert_eq!(error["data"]["agent"], BETA);
    laptop
        .err(
            "session.create",
            json!({"op_id": op(), "agent": BETA}),
            "agent_stopped",
        )
        .await;
    // Alpha works.
    laptop
        .ok(
            "session.prompt",
            json!({"op_id": op(), "id": a, "content": text("hi alpha")}),
        )
        .await;
    laptop
        .ok("session.create", json!({"op_id": op(), "agent": ALPHA}))
        .await;

    // Started again, beta answers again.
    laptop.ok("agent.start", json!({"agent": BETA})).await;
    beta.set_down(false);
    wait_state(&mut laptop, BETA, "running").await;
    laptop
        .ok(
            "session.prompt",
            json!({"op_id": op(), "id": b, "content": text("hi again")}),
        )
        .await;
    assert_eq!(beta.calls("session.prompt").len(), 1);
    laptop.ok("agent.restart", json!({"agent": ALPHA})).await;
    assert_eq!(
        systemctl.calls(),
        [
            "stop microvm@agent-beta.service",
            "start microvm@agent-beta.service",
            "restart microvm@agent-alpha.service"
        ]
    );
    laptop
        .err(
            "agent.start",
            json!({"agent": "agent-gamma"}),
            "invalid_params",
        )
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_systemctl_the_agents_lifecycle_isnt_the_controllers() {
    let alpha = FakeAgentd::named(ALPHA).await;
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha], None, tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, ALPHA, "running").await;
    laptop
        .err("agent.stop", json!({"agent": ALPHA}), "unsupported")
        .await;
}

/// Points the agent's `current` and `booted` links at `current` and `booted`.
fn links(agentd: &FakeAgentd, current: &str, booted: &str) {
    let dir = agentd.vm_state_dir();
    for (name, target) in [("current", current), ("booted", booted)] {
        let link = dir.join(name);
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(target, link).unwrap();
    }
}

/// Waits until the agent manager looked at the agents twice more: whatever it saw before has
/// been acted on.
async fn two_looks(systemctl: &FakeSystemctl) {
    let seen = systemctl.shows();
    wait_until("two looks at the agents", || systemctl.shows() >= seen + 2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_changed_configuration_restarts_the_agent_at_a_safe_point() {
    let (alpha, beta) = two_agents().await;
    let systemctl = FakeSystemctl::new();
    for agent in [ALPHA, BETA] {
        systemctl.set(&format!("microvm@{agent}.service"), "active");
    }
    links(&alpha, "/nix/store/one", "/nix/store/one");
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha, &beta], Some(&systemctl), tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, ALPHA, "running").await;
    let id = session(&alpha, SessionState::Working);
    session(&beta, SessionState::Idle);
    laptop
        .wait("the working session", |m| {
            m.session(&id.to_string())["state"] == "working"
        })
        .await;

    // A host switch declares a new configuration; the VM keeps the one it booted.
    links(&alpha, "/nix/store/two", "/nix/store/one");
    laptop
        .wait("the configuration changed", |m| {
            m.agents[ALPHA]["config_changed"] == true
        })
        .await;
    two_looks(&systemctl).await;
    assert!(systemctl.calls().is_empty(), "a session is busy");

    // Idle, but something is queued: still not.
    let mut queued = session_summary(id);
    queued.queue.len = 1;
    alpha.upsert_session(queued.clone());
    laptop
        .wait("queued", |m| {
            m.session(&id.to_string())["queue"]["len"] == 1
        })
        .await;
    two_looks(&systemctl).await;
    assert!(systemctl.calls().is_empty(), "something is queued");

    // Nothing busy: restarted once, for that configuration.
    queued.queue.len = 0;
    alpha.upsert_session(queued);
    wait_until("the restart", || !systemctl.calls().is_empty()).await;
    two_looks(&systemctl).await;
    assert_eq!(systemctl.calls(), ["restart microvm@agent-alpha.service"]);
    // The VM boots the new configuration.
    links(&alpha, "/nix/store/two", "/nix/store/two");
    laptop
        .wait("the configuration is the declared one", |m| {
            m.agents[ALPHA]["config_changed"] == false
        })
        .await;
    assert_eq!(laptop.mirror.agents[BETA]["config_changed"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agent_daemon_of_another_protocol_restarts_its_agent_at_once_for_a_new_configuration() {
    let alpha = FakeAgentd::named(ALPHA).await;
    alpha.refuse(
        "hello",
        RpcError::new(
            ErrorData::IncompatibleVersion {
                protocol_version: ProtocolVersion { major: 2, minor: 0 },
                // A guest's string: cut to a bounded length.
                version: format!("9.9.9{}", "-x".repeat(50_000)),
            },
            "another protocol",
        ),
    );
    let systemctl = FakeSystemctl::new();
    systemctl.set("microvm@agent-alpha.service", "active");
    links(&alpha, "/nix/store/one", "/nix/store/one");
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha], Some(&systemctl), tuning());
    let mut laptop = ui(&controller, "laptop").await;

    // The same configuration would boot the same daemon: failed, with both versions.
    wait_state(&mut laptop, ALPHA, "failed").await;
    let error = laptop.mirror.agents[ALPHA]["error"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        error.contains("9.9.9") && error.contains("2.0") && error.contains("1.0"),
        "{error}"
    );
    assert!(error.len() < 200, "{} bytes", error.len());
    // Calls say why, and offer nothing to start: its unit runs.
    let refused = laptop
        .err(
            "session.create",
            json!({"op_id": op(), "agent": ALPHA}),
            "agent_failed",
        )
        .await;
    assert_eq!(refused["data"]["reason"], error.as_str());
    two_looks(&systemctl).await;
    assert!(systemctl.calls().is_empty());

    // A new configuration waits: restarted at once.
    links(&alpha, "/nix/store/two", "/nix/store/one");
    wait_until("the restart", || !systemctl.calls().is_empty()).await;
    assert_eq!(systemctl.calls(), ["restart microvm@agent-alpha.service"]);
    alpha.accept("hello");
    links(&alpha, "/nix/store/two", "/nix/store/two");
    wait_state(&mut laptop, ALPHA, "running").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_agents_flood_is_coalesced_and_capped_while_the_others_carry_on() {
    let (alpha, beta) = two_agents().await;
    let dir = tempfile::tempdir().unwrap();
    let tuning = Tuning {
        feed_rate: Rate {
            burst: 5,
            per_second: 50.0,
        },
        max_sessions_per_agent: 20,
        ..tuning()
    };
    let controller = start(dir.path(), &[&alpha, &beta], None, tuning);
    let mut laptop = ui(&controller, "laptop").await;
    alpha.wait_connected(1).await;
    beta.wait_connected(1).await;

    // Alpha floods: 500 summaries of one session, and 100 new sessions.
    let busy = SessionId::generate();
    for n in 0..500 {
        let mut s = session_summary(busy);
        s.preview = n.to_string();
        alpha.upsert_session(s);
    }
    for _ in 0..100 {
        session(&alpha, SessionState::Idle);
    }
    let b = session(&beta, SessionState::Idle);
    laptop
        .wait("alpha's last summary and beta's session", |m| {
            m.session(&busy.to_string())["preview"] == "499"
                && m.sessions.contains_key(&b.to_string())
        })
        .await;
    let upserts = laptop.mirror.upserts[&busy.to_string()];
    assert!(upserts < 50, "coalesced: {upserts} upserts of 500");
    laptop
        .wait("alpha's sessions, capped", |m| {
            m.sessions.values().filter(|s| s["agent"] == ALPHA).count() == 20
        })
        .await;
    assert!(
        laptop
            .mirror
            .sessions
            .values()
            .filter(|s| s["agent"] == BETA)
            .count()
            == 1
    );
}

/// Upgrades after a controller restart: the agent's saved summaries say every session is idle,
/// but its newest session started working meanwhile. Nothing is restarted before the agent's
/// own feed is in, and then nothing is restarted while that session works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_waits_until_the_agents_feed_is_in_sync() {
    let alpha = FakeAgentd::named(ALPHA).await;
    let systemctl = FakeSystemctl::new();
    systemctl.set("microvm@agent-alpha.service", "active");
    links(&alpha, "/nix/store/one", "/nix/store/one");
    let tuning = || Tuning {
        feed_rate: Rate {
            burst: 20,
            per_second: 200.0,
        },
        ..tuning()
    };
    let ids: Vec<SessionId> = (0..300)
        .map(|_| session(&alpha, SessionState::Idle))
        .collect();
    // The feed applies sessions in id order: the newest comes last.
    let newest = *ids.iter().max().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha], Some(&systemctl), tuning());
    let mut laptop = ui(&controller, "laptop").await;
    laptop
        .wait("every session", |m| m.sessions.len() == ids.len())
        .await;
    controller.shutdown().await;
    drop((laptop, controller));

    // While the controller is down, the newest session starts working and a host switch
    // declares a new configuration.
    let mut working = alpha.session(newest).unwrap();
    working.state = SessionState::Working;
    alpha.upsert_session(working.clone());
    links(&alpha, "/nix/store/two", "/nix/store/one");
    let controller = start(dir.path(), &[&alpha], Some(&systemctl), tuning());
    let mut laptop = ui(&controller, "laptop").await;
    laptop
        .wait("the working session, from the agent", |m| {
            m.session(&newest.to_string())["state"] == "working"
        })
        .await;
    two_looks(&systemctl).await;
    assert!(systemctl.calls().is_empty(), "a session is busy");

    // Once it is idle, the agent restarts.
    working.state = SessionState::Idle;
    alpha.upsert_session(working);
    wait_until("the restart", || !systemctl.calls().is_empty()).await;
    assert_eq!(systemctl.calls(), ["restart microvm@agent-alpha.service"]);
}

/// After a controller restart, a stopped agent's sessions are listed as they were last seen;
/// once the agent runs again, its feed replaces them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_agents_sessions_are_listed_after_a_controller_restart() {
    let (alpha, beta) = two_agents().await;
    let systemctl = FakeSystemctl::new();
    for agent in [ALPHA, BETA] {
        systemctl.set(&format!("microvm@{agent}.service"), "active");
    }
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha, &beta], Some(&systemctl), tuning());
    let mut laptop = ui(&controller, "laptop").await;
    let a = session(&alpha, SessionState::Idle);
    let (kept, deleted) = (
        session(&beta, SessionState::Idle),
        session(&beta, SessionState::Idle),
    );
    let mut named = beta.session(kept).unwrap();
    named.name = Some("inbox".into());
    beta.upsert_session(named);
    laptop
        .wait("every session", |m| {
            m.sessions.len() == 3 && m.session(&kept.to_string())["name"] == "inbox"
        })
        .await;
    laptop.ok("agent.stop", json!({"agent": BETA})).await;
    beta.set_down(true);
    wait_state(&mut laptop, BETA, "stopped").await;
    controller.shutdown().await;
    drop((laptop, controller));

    let controller = start(dir.path(), &[&alpha, &beta], Some(&systemctl), tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, BETA, "stopped").await;
    laptop
        .wait("beta's sessions, as they were", |m| {
            let shown = m.session(&kept.to_string());
            shown["agent"] == BETA
                && shown["name"] == "inbox"
                && m.sessions.contains_key(&deleted.to_string())
                && m.sessions.contains_key(&a.to_string())
        })
        .await;
    laptop
        .err(
            "session.prompt",
            json!({"op_id": op(), "id": kept, "content": text("hi")}),
            "agent_stopped",
        )
        .await;

    // Beta deleted a session before it stopped: its feed says so once it runs again.
    beta.remove_session(deleted);
    laptop.ok("agent.start", json!({"agent": BETA})).await;
    beta.set_down(false);
    laptop
        .wait("beta's feed replaced them", |m| {
            !m.sessions.contains_key(&deleted.to_string())
                && m.sessions.contains_key(&kept.to_string())
        })
        .await;
}

/// A session the agent deleted while the controller was down (and whose summary the
/// controller never saved) is released by the agent's next snapshot: no call reaches the agent
/// for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sessions_deleted_while_the_controller_was_down_are_released() {
    let alpha = FakeAgentd::named(ALPHA).await;
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha], None, tuning());
    let mut laptop = ui(&controller, "laptop").await;
    let (kept, deleted) = (
        session(&alpha, SessionState::Idle),
        session(&alpha, SessionState::Idle),
    );
    laptop
        .wait("both sessions", |m| m.sessions.len() == 2)
        .await;
    // The controller dies: nothing is saved.
    drop((laptop, controller));
    alpha.set_down(true);
    alpha.remove_session(deleted);
    alpha.set_down(false);

    let controller = start(dir.path(), &[&alpha], None, tuning());
    let mut laptop = ui(&controller, "laptop").await;
    laptop
        .wait("the session left", |m| {
            m.sessions.contains_key(&kept.to_string())
        })
        .await;
    laptop
        .err(
            "session.prompt",
            json!({"op_id": op(), "id": deleted, "content": text("hi")}),
            "unknown_session",
        )
        .await;
    assert!(alpha.calls("session.prompt").is_empty());
}

/// A daemon that never answers `session.subscribe` holds up only its own agent's timelines.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_agents_hung_subscription_doesnt_hold_up_anothers() {
    let (alpha, beta) = two_agents().await;
    let dir = tempfile::tempdir().unwrap();
    let tuning = tuning();
    let call_timeout = tuning.call_timeout;
    let controller = start(dir.path(), &[&alpha, &beta], None, tuning);
    let mut laptop = ui(&controller, "laptop").await;
    let mut phone = ui(&controller, "phone").await;
    let a = session(&alpha, SessionState::Idle);
    let b = session(&beta, SessionState::Idle);
    laptop
        .wait("both sessions", |m| m.sessions.len() == 2)
        .await;

    let _hung = beta.hold("session.subscribe");
    laptop
        .send(
            "session.subscribe",
            json!({"id": b, "since_seq": 0, "timeline": true}),
        )
        .await;
    wait_until("beta's subscribe", || {
        beta.calls("session.subscribe").len() == 1
    })
    .await;
    let asked = std::time::Instant::now();
    phone
        .ok(
            "session.subscribe",
            json!({"id": a, "since_seq": 0, "timeline": true}),
        )
        .await;
    assert!(asked.elapsed() < call_timeout / 2, "{:?}", asked.elapsed());
}

/// When an agent's socket moves, its old connection goes with the old link: the agent isn't
/// shown running on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relinking_an_agent_drops_its_old_connection() {
    let alpha = FakeAgentd::named(ALPHA).await;
    let moved = FakeAgentd::named(ALPHA).await;
    moved.set_down(true);
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha], None, tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, ALPHA, "running").await;

    write_manifest(&dir.path().join("agents.json"), &[&moved]);
    wait_state(&mut laptop, ALPHA, "starting").await;
    moved.set_down(false);
    moved.wait_connected(1).await;
    wait_state(&mut laptop, ALPHA, "running").await;
}

/// A sessions snapshot over the link's line limit can't be taken: the agent is failed, saying
/// why, and calls say so too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agent_whose_sessions_feed_is_too_large_is_failed() {
    let alpha = FakeAgentd::named(ALPHA).await;
    let mut huge = session_summary(SessionId::generate());
    huge.preview = "x".repeat(17 << 20);
    alpha.upsert_session(huge);
    let dir = tempfile::tempdir().unwrap();
    let tuning = Tuning {
        call_timeout: Duration::from_millis(500),
        ..tuning()
    };
    let controller = start(dir.path(), &[&alpha], None, tuning);
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, ALPHA, "failed").await;
    assert_eq!(
        laptop.mirror.agents[ALPHA]["error"],
        "its sessions feed is too large"
    );
    let refused = laptop
        .err(
            "session.create",
            json!({"op_id": op(), "agent": ALPHA}),
            "agent_failed",
        )
        .await;
    assert_eq!(refused["data"]["reason"], "its sessions feed is too large");
    assert!(alpha.calls("session.create").is_empty());
}

/// The Agent page: an agent's declaration in the feed, and its egress log a page at a time,
/// read on the host whether the agent runs or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agents_declaration_and_egress_log_reach_the_ui() {
    let alpha = FakeAgentd::named(ALPHA).await;
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha], None, tuning());
    let mut laptop = ui(&controller, "laptop").await;
    wait_state(&mut laptop, ALPHA, "running").await;
    assert_eq!(
        laptop.mirror.agents[ALPHA]["declaration"],
        json!({"memory": 2048, "vcpus": 2, "accounts": ["mock"],
               "routes": [{"name": "forge", "host": "forge.internal"}],
               "egress_allow": ["*.example.org"], "idle_stop_s": null})
    );

    let page = |before: Option<i64>| json!({"agent": ALPHA, "before": before, "limit": 2});
    let empty = laptop.ok("agent.egress_log", page(None)).await;
    assert_eq!(
        empty,
        json!({"entries": [], "next_before": null}),
        "no log yet"
    );
    let line = |ts: i64, host: &str, decision: &str| {
        json!({"ts": ts, "agent": ALPHA, "kind": "connect", "method": "CONNECT", "host": host,
               "port": 443, "status": if decision == "denied" { 403 } else { 200 },
               "decision": decision, "bytes_up": 0, "bytes_down": 0, "duration_ms": 3})
        .to_string()
    };
    let mut rotated = alpha.egress_log().into_os_string();
    rotated.push(".1");
    std::fs::write(
        &rotated,
        format!("{}\n", line(1, "a.example.org", "allowed")),
    )
    .unwrap();
    std::fs::write(
        alpha.egress_log(),
        format!(
            "{}\nnot a line\n{}\n",
            line(2, "example.net", "denied"),
            line(3, "b.example.org", "allowed")
        ),
    )
    .unwrap();
    let first = laptop.ok("agent.egress_log", page(None)).await;
    let hosts = |page: &serde_json::Value| -> Vec<String> {
        page["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["host"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(hosts(&first), ["b.example.org", "example.net"]);
    assert_eq!(first["next_before"], 2);
    let second = laptop.ok("agent.egress_log", page(Some(2))).await;
    assert_eq!(hosts(&second), ["a.example.org"]);
    assert_eq!(second["next_before"], json!(null));
    let denied = laptop
        .ok(
            "agent.egress_log",
            json!({"agent": ALPHA, "limit": 50, "filter": "denied"}),
        )
        .await;
    assert_eq!(hosts(&denied), ["example.net"]);
    assert_eq!(denied["entries"][0]["decision"], "denied");

    // The log is the host's: it reads while the agent is down too.
    alpha.set_down(true);
    wait_state(&mut laptop, ALPHA, "starting").await;
    let down = laptop.ok("agent.egress_log", page(None)).await;
    assert_eq!(hosts(&down), ["b.example.org", "example.net"]);
    laptop
        .err(
            "agent.egress_log",
            json!({"agent": "agent-gamma", "limit": 10}),
            "invalid_params",
        )
        .await;
}

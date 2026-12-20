//! Users and sharing against fake agent daemons: alice may use agent-alpha (by subject), bob
//! agent-beta (by group), and only admins agent-gamma (no access list); root is an admin and a
//! member of neither listed agent. Each user's feed holds their agents only; every call about
//! another agent, its sessions, schedules, terminals or egress log is refused like an unknown
//! one, and never reaches it; Settings › Models is the admins'; a shared agent has one link
//! whose sessions every member sees live, with their own read marks; access follows the
//! manifest and a new sign-in's groups.
#![cfg(unix)]

mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use controlroom_controller::test_support::{
    FakeAccounts, FakeAgentd, TIMEOUT, UiDriver, op, session_summary, text, wait_until,
    write_manifest,
};
use controlroom_controller::{
    AuthPolicy, CloseReason, Controller, Identity, OwnerId, PushConfig, Tuning,
};
use controlroom_protocol::agentd::Terminal;
use controlroom_protocol::ids::{AgentId, QueueId, RemotePath, SessionId, TerminalId, UnixMillis};
use controlroom_protocol::session::{Attention, RunOutcome};
use controlroom_protocol::ui::AuthMode;
use controlroom_protocol::{ErrorData, Seq};
use serde_json::{Value, json};
use support::config;

const ALPHA: &str = "agent-alpha";
const BETA: &str = "agent-beta";
const GAMMA: &str = "agent-gamma";

/// The agents, each declared with its access, and the accounts service.
struct Agents {
    alpha: FakeAgentd,
    beta: FakeAgentd,
    gamma: FakeAgentd,
    accounts: FakeAccounts,
}

impl Agents {
    async fn start() -> Self {
        let agents = Self {
            alpha: FakeAgentd::named(ALPHA).await,
            beta: FakeAgentd::named(BETA).await,
            gamma: FakeAgentd::named(GAMMA).await,
            accounts: FakeAccounts::start().await,
        };
        agents.alpha.set_access(&["alice"], &[]);
        agents.beta.set_access(&[], &["staff"]);
        agents
    }

    /// Writes the manifest (again: its access may have changed).
    fn declare(&self, dir: &Path) {
        write_manifest(
            &dir.join("agents.json"),
            &[&self.alpha, &self.beta, &self.gamma],
        );
    }
}

/// Users through the group `users`, admins through `admins`.
fn users_policy() -> AuthPolicy {
    AuthPolicy {
        mode: AuthMode::Oidc,
        allowed_subjects: vec![],
        allowed_groups: vec!["users".into()],
        admin_subjects: vec![],
        admin_groups: vec!["admins".into()],
    }
}

/// A controller on OIDC ([`users_policy`]) and the agents.
fn start(dir: &Path, agents: &Agents) -> Controller {
    start_with(dir, agents, users_policy(), None)
}

/// A controller on `auth`, with `push`, and the agents.
fn start_with(
    dir: &Path,
    agents: &Agents,
    auth: AuthPolicy,
    push: Option<PushConfig>,
) -> Controller {
    agents.declare(dir);
    let mut config = config(&dir.join("controller.sqlite"), push);
    config.auth = auth;
    config.agents_manifest = Some(dir.join("agents.json"));
    config.accounts_socket = Some(agents.accounts.socket().to_owned());
    config.tuning = Tuning {
        agent_poll: Duration::from_millis(50),
        ..support::tuning()
    };
    Controller::start(config).unwrap()
}

fn identity(subject: &str, groups: &[&str]) -> Identity {
    Identity::Oidc {
        subject: subject.into(),
        groups: groups.iter().map(|g| (*g).into()).collect(),
        name: None,
        email: None,
    }
}

/// A UI connection of `subject` (in `groups`), handshaken, with the state feed mirrored.
async fn user(controller: &Controller, subject: &str, groups: &[&str]) -> UiDriver {
    let principal = controller.resolve(&identity(subject, groups)).unwrap();
    let mut ui = UiDriver::new(controller.open_trusted_client(principal).unwrap());
    let device = format!("{subject}-laptop");
    let hello = ui.hello(&device, &format!("{subject}'s laptop")).await;
    assert_eq!(hello["user"]["id"], subject);
    ui.subscribe_state().await;
    ui
}

fn agents_of(ui: &UiDriver) -> Vec<String> {
    let mut names: Vec<String> = ui.mirror.agents.keys().cloned().collect();
    names.sort();
    names
}

async fn wait_agents(ui: &mut UiDriver, agents: &[&str]) {
    let want: Vec<String> = agents.iter().map(|a| (*a).to_owned()).collect();
    ui.wait(&format!("the agents {want:?}"), |m| {
        let mut names: Vec<String> = m.agents.keys().cloned().collect();
        names.sort();
        names == want && m.agents.values().all(|a| a["state"] == "running")
    })
    .await;
}

/// A session of `agentd`, idle.
fn session(agentd: &FakeAgentd) -> SessionId {
    let id = SessionId::generate();
    agentd.upsert_session(session_summary(id));
    id
}

/// Every session-scoped call, about `id` (each well-formed: only the access check refuses it).
fn session_calls(id: SessionId) -> Vec<(&'static str, Value)> {
    let queue = QueueId::generate();
    let todo = controlroom_protocol::ids::TodoId::generate();
    vec![
        (
            "session.subscribe",
            json!({"id": id, "since_seq": 0, "timeline": true}),
        ),
        (
            "session.prompt",
            json!({"op_id": op(), "id": id, "content": text("hi")}),
        ),
        ("session.cancel", json!({"op_id": op(), "id": id})),
        ("session.close", json!({"op_id": op(), "id": id})),
        ("session.reopen", json!({"op_id": op(), "id": id})),
        ("session.resume", json!({"op_id": op(), "id": id})),
        (
            "session.start_fresh",
            json!({"op_id": op(), "id": id, "include_history": false}),
        ),
        ("session.restart", json!({"op_id": op(), "id": id})),
        ("session.delete", json!({"op_id": op(), "id": id})),
        (
            "session.update",
            json!({"op_id": op(), "id": id, "name": "x"}),
        ),
        (
            "session.mark_read",
            json!({"op_id": op(), "id": id, "seq": 1}),
        ),
        ("session.mark_unread", json!({"op_id": op(), "id": id})),
        (
            "session.set_option",
            json!({"op_id": op(), "id": id, "option_id": "model", "value": "m"}),
        ),
        (
            "queue.send_now",
            json!({"op_id": op(), "id": id, "queue_id": queue}),
        ),
        (
            "queue.edit",
            json!({"op_id": op(), "id": id, "queue_id": queue, "content": text("x")}),
        ),
        (
            "queue.remove",
            json!({"op_id": op(), "id": id, "queue_id": queue}),
        ),
        (
            "queue.reorder",
            json!({"op_id": op(), "id": id, "queue_id": queue, "to_index": 0}),
        ),
        ("queue.resume", json!({"op_id": op(), "id": id})),
        (
            "request.respond",
            json!({"op_id": op(), "id": id, "request_id": "r1",
                   "response": {"kind": "choice", "option_id": "allow"}}),
        ),
        (
            "notice.dismiss",
            json!({"op_id": op(), "id": id, "item_id": "n1"}),
        ),
        ("todo.add", json!({"op_id": op(), "id": id, "texts": ["x"]})),
        (
            "todo.update",
            json!({"op_id": op(), "id": id, "todo_id": todo, "text": "y"}),
        ),
        (
            "todo.remove",
            json!({"op_id": op(), "id": id, "todo_id": todo}),
        ),
        (
            "todo.reorder",
            json!({"op_id": op(), "id": id, "todo_id": todo, "to_index": 0}),
        ),
        (
            "schedules.create",
            json!({"session_id": id, "name": "inbox", "spec": {"kind": "interval", "every_s": 3600},
                   "timezone": "Etc/UTC", "message": "check"}),
        ),
        ("tasks.create", json!({"title": "t", "links": [id]})),
    ]
}

/// Every call addressed to agent `agent`.
fn agent_calls(agent: &str) -> Vec<(&'static str, Value)> {
    let terminal = TerminalId::generate();
    vec![
        (
            "session.create",
            json!({"agent": agent, "op_id": op(), "name": "x"}),
        ),
        ("agent.start", json!({"agent": agent})),
        ("agent.stop", json!({"agent": agent})),
        ("agent.restart", json!({"agent": agent})),
        ("agent.egress_log", json!({"agent": agent, "limit": 10})),
        ("agents.list", json!({"agent": agent})),
        ("settings.get", json!({"agent": agent})),
        (
            "settings.set",
            json!({"agent": agent, "op_id": op(), "idle_timeout_h": 1}),
        ),
        ("doctor.report", json!({"agent": agent})),
        ("terminal.open", json!({"agent": agent, "cwd": "~"})),
        ("terminal.list", json!({"agent": agent})),
        ("terminal.close", json!({"agent": agent, "id": terminal})),
    ]
}

/// The methods `agentd` received, but the link's own.
fn reached(agentd: &FakeAgentd) -> Vec<String> {
    let ours = [
        "hello",
        "sessions.subscribe",
        "models.configure",
        "models.catalog",
    ];
    let mut methods = Vec::new();
    for (method, _) in session_calls(SessionId::generate())
        .into_iter()
        .chain(agent_calls("x"))
    {
        let method = match method {
            "agent.start" | "agent.stop" | "agent.restart" | "agent.egress_log" => continue,
            "schedules.create" | "tasks.create" => continue,
            other => other,
        };
        if !ours.contains(&method) && !agentd.calls(method).is_empty() {
            methods.push(method.to_owned());
        }
    }
    methods
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_user_reaches_their_agents_only_and_the_others_are_unknown() {
    let agents = Agents::start().await;
    let (a, b, g) = (
        session(&agents.alpha),
        session(&agents.beta),
        session(&agents.gamma),
    );
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &agents);
    let mut alice = user(&controller, "alice", &["users"]).await;
    let mut bob = user(&controller, "bob", &["users", "staff"]).await;
    let mut root = user(&controller, "root", &["admins"]).await;
    wait_agents(&mut alice, &[ALPHA]).await;
    wait_agents(&mut bob, &[BETA]).await;
    wait_agents(&mut root, &[GAMMA]).await;

    // The feed: each user's agents with their sessions, nothing else.
    for (ui, own) in [(&mut alice, a), (&mut bob, b), (&mut root, g)] {
        ui.wait("the user's session", |m| {
            m.sessions.contains_key(&own.to_string())
        })
        .await;
        assert_eq!(
            ui.mirror.sessions.len(),
            1,
            "{:?}",
            ui.mirror.sessions.keys()
        );
    }
    assert_eq!(
        agents_of(&root),
        [GAMMA],
        "an admin isn't a member of a listed agent"
    );
    assert_eq!(
        alice.mirror.agents[ALPHA]["declaration"]["access"],
        json!({"users": ["alice"], "groups": []})
    );

    // Every call about beta's session is refused as about a session no agent has, and none
    // reaches beta.
    let nobodys = SessionId::generate();
    for ((method, params), (_, unknown)) in session_calls(b).into_iter().zip(session_calls(nobodys))
    {
        let refused = alice.err(method, params, "unknown_session").await;
        let missing = alice.err(method, unknown, "unknown_session").await;
        assert_eq!(refused["data"]["id"], b.to_string(), "{method}");
        assert_eq!(
            refused["message"]
                .as_str()
                .unwrap()
                .replace(&b.to_string(), "S"),
            missing["message"]
                .as_str()
                .unwrap()
                .replace(&nobodys.to_string(), "S"),
            "{method}"
        );
    }
    // Every call addressed to beta is refused as one to an agent that isn't declared.
    for ((method, params), (_, undeclared)) in agent_calls(BETA)
        .into_iter()
        .zip(agent_calls("agent-delta"))
    {
        let refused = alice.err(method, params, "invalid_params").await;
        let missing = alice.err(method, undeclared, "invalid_params").await;
        assert_eq!(
            refused["message"].as_str().unwrap().replace(BETA, "A"),
            missing["message"]
                .as_str()
                .unwrap()
                .replace("agent-delta", "A"),
            "{method}"
        );
    }
    assert_eq!(reached(&agents.beta), Vec::<String>::new());

    // A terminal stream into beta is as unknown as one that doesn't exist.
    let terminal = TerminalId::generate();
    agents.beta.terminals().add(Terminal {
        id: terminal,
        name: "work".into(),
        cwd: RemotePath::new("~"),
        created_at: UnixMillis(1),
    });
    let principal = controller.resolve(&identity("alice", &["users"])).unwrap();
    let refused = controller
        .open_trusted_terminal(principal, AgentId::new(BETA), terminal)
        .await
        .err()
        .unwrap();
    assert!(
        matches!(refused.data, Some(ErrorData::NotFound { .. })),
        "{refused:?}"
    );

    // A schedule is its agent's: bob's on beta is his feed's only, and unknown to alice.
    let schedule = bob
        .ok(
            "schedules.create",
            json!({"session_id": b, "name": "inbox", "spec": {"kind": "interval", "every_s": 3600},
                   "timezone": "Etc/UTC", "message": "check", "enabled": false}),
        )
        .await;
    assert_eq!(schedule["created_by"], "bob");
    let id = schedule["id"].clone();
    for (method, params) in [
        (
            "schedules.update",
            json!({"schedule_id": id, "name": "mine"}),
        ),
        ("schedules.delete", json!({"schedule_id": id})),
        ("schedules.run_now", json!({"schedule_id": id})),
    ] {
        alice.err(method, params, "not_found").await;
    }
    bob.wait("bob's schedule", |m| {
        m.schedules.contains_key(id.as_str().unwrap())
    })
    .await;
    root.ok("ping", json!({})).await;
    assert!(alice.mirror.schedules.is_empty() && root.mirror.schedules.is_empty());

    // Settings › Models is the admins'; the models of one's agents are anyone's.
    agents.alpha.answer_with(
        "models.catalog",
        json!({"models": [{"provider": "mock", "id": "alpha-m", "name": "A", "reasoning": false}],
               "error": null, "usage": {}}),
    );
    agents.beta.answer_with(
        "models.catalog",
        json!({"models": [{"provider": "mock", "id": "beta-m", "name": "B", "reasoning": false}],
               "error": null, "usage": {}}),
    );
    for method in ["models.list", "models.accounts"] {
        let refused = alice.err(method, json!({}), "forbidden").await;
        assert_eq!(refused["code"], -32101);
    }
    alice
        .err(
            "models.set_key",
            json!({"provider": "anthropic", "key": "sk-x"}),
            "forbidden",
        )
        .await;
    assert!(agents.accounts.calls("models.set_key").is_empty());
    let catalog = alice.ok("models.catalog", json!({})).await;
    assert_eq!(catalog["models"][0]["id"], "alpha-m");
    assert_eq!(
        catalog["models"].as_array().unwrap().len(),
        1,
        "alice's agent's only"
    );
    let state = root.ok("models.list", json!({})).await;
    assert_eq!(state["providers"][0]["id"], "anthropic");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shared_agent_has_one_link_and_its_members_see_it_live_with_their_own_read_marks() {
    let agents = Agents::start().await;
    agents.alpha.set_access(&["alice", "bob"], &[]);
    let a = session(&agents.alpha);
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &agents);
    let mut alice = user(&controller, "alice", &["users"]).await;
    let mut bob = user(&controller, "bob", &["users", "staff"]).await;
    wait_agents(&mut alice, &[ALPHA]).await;
    wait_agents(&mut bob, &[ALPHA, BETA]).await;
    // One link per agent, whose model configuration is pushed once, for every member.
    assert_eq!(agents.alpha.hellos(), 1);
    assert_eq!(agents.alpha.calls("models.configure").len(), 1);
    assert_eq!(
        agents.accounts.calls("models.configuration"),
        [
            json!({"accounts": ["mock"]}),
            json!({"accounts": ["mock"]}),
            json!({"accounts": ["mock"]})
        ],
        "once per agent"
    );

    // A change on the link reaches both members' feeds.
    let mut done = session_summary(a);
    done.preview = "all done".into();
    done.last_turn_end_seq = Seq(4);
    done.unread = true;
    done.attention = Some(Attention::Unread);
    agents.alpha.upsert_session(done);
    for ui in [&mut alice, &mut bob] {
        ui.wait("the finished run", |m| {
            m.session(&a.to_string())["preview"] == "all done"
        })
        .await;
        assert_eq!(ui.mirror.session(&a.to_string())["unread"], true);
    }
    // A prompt by alice goes over the one link, and bob sees what it does.
    alice
        .ok(
            "session.prompt",
            json!({"op_id": op(), "id": a, "content": text("next")}),
        )
        .await;
    assert_eq!(agents.alpha.calls("session.prompt").len(), 1);

    // Each reads on their own: alice's mark is hers.
    let cursor = alice
        .ok(
            "session.mark_read",
            json!({"op_id": op(), "id": a, "seq": 4}),
        )
        .await;
    assert_eq!(cursor, json!({"read_seq": 4, "unread": false}));
    alice
        .wait("read", |m| m.session(&a.to_string())["unread"] == false)
        .await;
    assert_eq!(
        alice.mirror.session(&a.to_string())["attention"],
        Value::Null
    );
    bob.ok("ping", json!({})).await;
    assert_eq!(bob.mirror.session(&a.to_string())["unread"], true);
    assert_eq!(bob.mirror.session(&a.to_string())["attention"], "unread");
    assert!(
        agents.alpha.calls("session.mark_read").is_empty(),
        "never the agent's"
    );

    // A schedule alice makes is the agent's: bob sees it, made by alice, and may change it.
    let schedule = alice
        .ok(
            "schedules.create",
            json!({"session_id": a, "name": "inbox", "spec": {"kind": "interval", "every_s": 3600},
                   "timezone": "Etc/UTC", "message": "check", "enabled": false}),
        )
        .await;
    let id = schedule["id"].as_str().unwrap().to_owned();
    bob.wait("alice's schedule", |m| {
        m.schedules
            .get(&id)
            .is_some_and(|s| s["created_by"] == "alice")
    })
    .await;
    bob.ok(
        "schedules.update",
        json!({"schedule_id": id, "name": "bob's now"}),
    )
    .await;
    alice
        .wait("bob's change", |m| m.schedules[&id]["name"] == "bob's now")
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn access_follows_the_manifest_and_a_new_sign_ins_groups_live() {
    let agents = Agents::start().await;
    let a = session(&agents.alpha);
    let terminal = TerminalId::generate();
    agents.alpha.terminals().add(Terminal {
        id: terminal,
        name: "work".into(),
        cwd: RemotePath::new("~"),
        created_at: UnixMillis(1),
    });
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &agents);
    let mut alice = user(&controller, "alice", &["users"]).await;
    let mut bob = user(&controller, "bob", &["users", "staff"]).await;
    wait_agents(&mut alice, &[ALPHA]).await;
    wait_agents(&mut bob, &[BETA]).await;
    let principal = controller.resolve(&identity("alice", &["users"])).unwrap();
    let stream = controller
        .open_trusted_terminal(principal, AgentId::new(ALPHA), terminal)
        .await
        .unwrap();
    let (_input, mut output) = stream.split();

    // The manifest shares agent-alpha with bob instead: bob gains it with its session, alice
    // loses it, its session and her terminal stream.
    agents.alpha.set_access(&["bob"], &[]);
    agents.declare(dir.path());
    wait_agents(&mut bob, &[ALPHA, BETA]).await;
    bob.wait("alpha's session", |m| {
        m.sessions.contains_key(&a.to_string())
    })
    .await;
    alice
        .wait("alpha gone", |m| {
            m.agents.is_empty() && m.sessions.is_empty()
        })
        .await;
    alice
        .err(
            "session.prompt",
            json!({"op_id": op(), "id": a, "content": text("still mine?")}),
            "unknown_session",
        )
        .await;
    let ended =
        tokio::time::timeout(TIMEOUT, async { while output.recv().await.is_some() {} }).await;
    assert!(ended.is_ok(), "the stream ended");
    assert_eq!(output.close_reason(), Some(CloseReason::Unauthenticated));

    // Agent-beta is the group staff's: carol, signed in without it, has nothing; signed in
    // again with it, her first connection's feed gains agent-beta at once.
    let mut carol = user(&controller, "carol", &["users"]).await;
    carol.ok("ping", json!({})).await;
    assert!(carol.mirror.agents.is_empty());
    let again = controller
        .resolve(&identity("carol", &["users", "staff"]))
        .unwrap();
    controller.create_login(&again, None).unwrap();
    wait_agents(&mut carol, &[BETA]).await;
}

/// A catalog offering `model`, with `error`, and `cost` used on the account `anthropic`.
fn catalog(model: &str, error: Option<&str>, cost: f64) -> Value {
    let used = json!({"tokens": {"input": 1, "output": 1, "cache_read": 0, "cache_write": 0},
                      "cost": cost});
    json!({"models": [{"provider": "anthropic", "id": model, "name": model, "reasoning": false}],
           "error": error,
           "usage": {"anthropic": {"day": used, "week": used, "total": used}}})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_admins_settings_models_name_only_their_agents_and_count_every_agents_usage() {
    let agents = Agents::start().await;
    agents
        .alpha
        .answer_with("models.catalog", catalog("alpha-m", None, 1.0));
    agents.beta.answer_with(
        "models.catalog",
        catalog("beta-m", Some("pi has no models"), 2.0),
    );
    agents
        .gamma
        .answer_with("models.catalog", catalog("gamma-m", Some("pi is old"), 4.0));
    // Root, an admin, may use agent-alpha (the group admins') and agent-gamma, not agent-beta.
    agents.alpha.set_access(&[], &["admins"]);
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &agents);
    let mut root = user(&controller, "root", &["admins"]).await;
    let mut bob = user(&controller, "bob", &["users", "staff"]).await;
    wait_agents(&mut root, &[ALPHA, GAMMA]).await;
    wait_agents(&mut bob, &[BETA]).await;

    let state = root.ok("models.list", json!({})).await;
    let mut models: Vec<&str> = state["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    models.sort_unstable();
    assert_eq!(models, ["alpha-m", "gamma-m"], "the admin's agents' models");
    assert_eq!(
        state["models_error"], "agent-gamma: pi is old",
        "never agent-beta"
    );
    // The account is the deployment's: its usage counts on every agent, beta's too.
    assert_eq!(state["providers"][0]["id"], "anthropic");
    assert_eq!(state["providers"][0]["usage"]["total"]["cost"], 7.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_admin_who_signs_in_again_without_the_admin_group_is_no_admin_on_older_logins() {
    let agents = Agents::start().await;
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &agents);
    let admin = controller.resolve(&identity("root", &["admins"])).unwrap();
    let login = controller.create_login(&admin, None).unwrap();
    let auth = controller.authenticate(&login.token).unwrap();
    let mut old = UiDriver::new(controller.open_client(&auth).unwrap());
    assert_eq!(
        old.hello("root-laptop", "root's laptop").await["user"]["admin"],
        true
    );
    old.ok("models.list", json!({})).await;

    // Root signs in again, a user now: their older login still authenticates (its own
    // groups), but is no admin.
    let user = controller.resolve(&identity("root", &["users"])).unwrap();
    controller.create_login(&user, None).unwrap();
    assert!(controller.authenticate(&login.token).is_ok());
    old.err(
        "models.set_key",
        json!({"provider": "anthropic", "key": "sk-x"}),
        "forbidden",
    )
    .await;
    assert!(agents.accounts.calls("models.set_key").is_empty());
    let auth = controller.authenticate(&login.token).unwrap();
    let mut again = UiDriver::new(controller.open_client(&auth).unwrap());
    assert_eq!(
        again.hello("root-phone", "root's phone").await["user"]["admin"],
        false
    );
    again.err("models.list", json!({}), "forbidden").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_user_taken_off_the_sign_in_lists_gets_nothing_of_their_agents() {
    let agents = Agents::start().await;
    agents.alpha.set_access(&["alice", "bob"], &[]);
    let a = session(&agents.alpha);
    let push = Arc::new(support::RecordingPush::default());
    let dir = tempfile::tempdir().unwrap();
    let controller = start_with(dir.path(), &agents, users_policy(), Some(push.config()));
    for (n, subject) in [(1, "alice"), (2, "bob")] {
        let mut ui = user(&controller, subject, &["users"]).await;
        wait_agents(&mut ui, &[ALPHA]).await;
        let device = format!("{subject}-laptop");
        ui.ok(
            "notifications.subscribe",
            json!({"device_id": device, "subscription": support::browser_subscription(n)}),
        )
        .await;
        ui.ok(
            "notifications.set_preferences",
            json!({"turn_end": true, "delay_s": 0, "hold_while_active": false}),
        )
        .await;
    }
    controller.shutdown().await;

    // Restarted with alice off the lists: her hub stays (her devices), with no agent.
    let policy = AuthPolicy {
        allowed_subjects: vec!["bob".into()],
        allowed_groups: vec![],
        ..users_policy()
    };
    let controller = start_with(dir.path(), &agents, policy, Some(push.config()));
    let mut bob = user(&controller, "bob", &["users"]).await;
    wait_agents(&mut bob, &[ALPHA]).await;
    assert_eq!(controller.usable_agents(&OwnerId::new("alice")).unwrap(), 0);
    assert!(controller.resolve(&identity("alice", &["users"])).is_err());

    // A run on agent-alpha finishes (once the agent's feed is live): bob's laptop is told,
    // alice's isn't.
    let mut working = session_summary(a);
    working.preview = "on it".into();
    agents.alpha.upsert_session(working);
    bob.wait("the agent's live feed", |m| {
        m.session(&a.to_string())["preview"] == "on it"
    })
    .await;
    drop(bob);
    let mut done = session_summary(a);
    done.last_turn_end_seq = Seq(4);
    done.unread = true;
    done.last_outcome = Some(RunOutcome::Completed);
    agents.alpha.upsert_session(done);
    wait_until("bob's push", || !push.sent().is_empty()).await;
    let devices: Vec<String> = push.sent().into_iter().map(|(d, _)| d).collect();
    assert_eq!(devices, ["bob-laptop"]);
}

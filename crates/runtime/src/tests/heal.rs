//! Agents never need a manual restart (`heal`):
//!
//! - **recycling**: an agent past its maximum age (its launch's label, or the runtime's default
//!   for agents launched without one) is replaced silently at the tick's safe point (never
//!   while busy, blocked or with live work); a stale one (too old, or launched before a
//!   credential or policy change) right before a prompt or a wake would start a run on it; a
//!   replacement keeps the agent's model and thinking level;
//! - **self-healing**: a run that fails at the connection level restarts the agent once and
//!   sends its prompt again (a user's, a schedule's, a job wake), with one notice; a fresh agent
//!   failing the same way, or a second failure within the rate limit, shows one problem
//!   instead, until a run completes or the user restarts the agent.

use std::time::Duration;

use controlroom_drivers::fake::{FakeScript, FakeStep};
use controlroom_protocol::agentd::{
    IfBusy, ModelDefaults, ModelPolicy, OptionValue, ProfilePolicy, RequestRespondParams,
    SessionCreateParams, SessionPromptParams, SessionRestartParams, SessionSetOptionParams,
};
use controlroom_protocol::ids::{OpId, ProfileId, ScheduleId, SessionId};
use controlroom_protocol::session::{
    OptionChoice, OptionControl, PromptOrigin, RequestKind, Response, RunOutcome, SessionOption,
    SessionState, StartedBy,
};
use controlroom_protocol::timeline::{ItemBody, RunTrigger};

use super::host::FakeAgents;
use super::{Harness, caps, text};

const MINUTE: i64 = 60 * 1000;
/// The maximum age the fake launches record.
const MAX_AGE: i64 = 60 * MINUTE;
const UNREACHABLE: &str = "Connection error.";

/// Launches that record [`MAX_AGE`].
fn aging() -> FakeAgents {
    FakeAgents {
        capabilities: caps(),
        max_age_ms: Some(MAX_AGE),
    }
}

/// "build" holds at its gate, "ask" raises a permission request; everything else answers "ok".
fn script() -> FakeScript {
    FakeScript::default()
        .turn(
            "build",
            [
                FakeStep::Gate("build".into()),
                FakeStep::Text("built".into()),
            ],
        )
        .turn(
            "ask",
            [
                FakeStep::Request {
                    kind: RequestKind::Permission,
                    title: "rm -rf build".into(),
                },
                FakeStep::Text("asked".into()),
            ],
        )
}

/// Every run fails as if the model provider were unreachable.
fn unreachable() -> FakeScript {
    FakeScript::default().default_turn([FakeStep::Fail(UNREACHABLE.into())])
}

/// Waits until the session's agent was launched `n` times and is ready again.
async fn launched(h: &mut Harness, id: SessionId, n: usize) {
    let host = h.host.clone();
    host.wait("the launch", |host| host.launches(id) >= n).await;
    h.wait(id, "the ready agent", |s| s.agent_live).await;
    assert_eq!(h.host.launches(id), n);
}

/// Waits until the agent is idle after a run that settled after `ends`.
async fn settled(h: &mut Harness, id: SessionId, ends: controlroom_protocol::Seq) {
    h.wait(id, "the run's end", |s| {
        s.last_turn_end_seq > ends && matches!(s.state, SessionState::Idle | SessionState::Failed)
    })
    .await;
}

/// The daemon's notices: (text, detail).
async fn notices(h: &Harness, id: SessionId) -> Vec<(String, Option<String>)> {
    h.timeline(id)
        .await
        .into_iter()
        .filter_map(|i| match i.body {
            ItemBody::Notice { text, detail, .. } => Some((text, detail)),
            _ => None,
        })
        .collect()
}

/// The outcomes of the session's runs, in order.
async fn outcomes(h: &Harness, id: SessionId) -> Vec<Option<RunOutcome>> {
    h.timeline(id)
        .await
        .into_iter()
        .filter_map(|i| match i.body {
            ItemBody::Run { outcome, .. } => Some(outcome),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn an_old_idle_agent_is_replaced_silently() {
    let mut h = Harness::with_agents(script(), aging(), None).await;
    let id = h.create().await;
    h.clock.advance(MAX_AGE - 1);
    h.rt.tick();
    assert_eq!(h.host.launches(id), 1, "not yet");
    h.clock.advance(1);
    h.rt.tick();
    launched(&mut h, id, 2).await;
    let s = h.wait_state(id, SessionState::Idle).await;
    assert_eq!(s.model_unreachable, None);
    let detail = h.detail(id).await;
    assert_eq!(
        detail.agent_sessions.last().unwrap().started_by,
        StartedBy::Resume
    );
    assert!(notices(&h, id).await.is_empty(), "silent");
    // The new agent is young again.
    h.rt.tick();
    assert_eq!(h.host.launches(id), 2);
}

#[tokio::test]
async fn replacement_waits_for_a_safe_point() {
    let mut h = Harness::with_agents(script(), aging(), None).await;
    let id = h.create().await;

    // A running run.
    h.prompt(id, "build").await;
    h.wait_state(id, SessionState::Working).await;
    h.clock.advance(MAX_AGE);
    h.rt.tick();
    assert_eq!(h.host.launches(id), 1, "busy");
    h.host.release(id, "build");
    h.wait_state(id, SessionState::Idle).await;
    h.rt.tick();
    launched(&mut h, id, 2).await;

    // A pending approval.
    h.prompt(id, "ask").await;
    h.wait_state(id, SessionState::AwaitingPermission).await;
    h.clock.advance(MAX_AGE);
    h.rt.tick();
    assert_eq!(h.host.launches(id), 2, "blocked");
    let request = h.summary(id).requests[0].id.clone();
    h.rt.respond(RequestRespondParams {
        op_id: OpId::generate(),
        id,
        request_id: request,
        response: Response::Choice {
            option_id: "allow-once".into(),
            reason: None,
        },
        then: None,
        by: None,
    })
    .await
    .unwrap();
    h.wait_state(id, SessionState::Idle).await;
    h.rt.tick();
    launched(&mut h, id, 3).await;

    // A running job (live work).
    let job = super::jobs::start(&h, id, "deploy").await;
    h.clock.advance(MAX_AGE);
    h.rt.tick();
    assert_eq!(h.host.launches(id), 3, "live work");
    // Its exit wake goes to a fresh agent.
    h.machines.job_exit(h.devbox, job, 0);
    launched(&mut h, id, 4).await;
    h.wait(id, "the wake's run", |s| {
        s.state == SessionState::Idle && s.preview == "ok"
    })
    .await;
    let prompts = h.host.prompts(id);
    assert!(prompts.last().unwrap().starts_with("[controlroom] Job"));
}

#[tokio::test]
async fn a_prompt_to_an_old_agent_goes_to_a_fresh_one() {
    let mut h = Harness::with_agents(script(), aging(), None).await;
    let id = h.create().await;
    h.clock.advance(MAX_AGE);
    // No tick: the prompt itself finds the agent stale.
    h.prompt(id, "hello").await;
    launched(&mut h, id, 2).await;
    h.wait(id, "the reply", |s| {
        s.state == SessionState::Idle && s.preview == "ok"
    })
    .await;
    // The prompt reached only the new agent.
    let transcript = h.host.transcript(id);
    let second = transcript
        .iter()
        .rposition(|r| matches!(r.body, controlroom_transcript::Body::Meta(_)))
        .unwrap();
    let prompted_at = transcript
        .iter()
        .position(
            |r| matches!(&r.body, controlroom_transcript::Body::In(l) if l.raw.contains("hello")),
        )
        .unwrap();
    assert!(prompted_at > second);
    assert_eq!(outcomes(&h, id).await, [Some(RunOutcome::Completed)]);
}

#[tokio::test]
async fn agents_launched_before_a_credential_or_policy_change_are_replaced_before_their_next_run() {
    let mut h = Harness::new(script()).await;
    let garden = ProfileId::generate();
    let policy = |accounts: &[&str]| ProfilePolicy {
        profile_id: garden,
        models: ModelPolicy::Only {
            accounts: accounts.iter().map(|a| (*a).to_owned()).collect(),
        },
        model_defaults: ModelDefaults::default(),
        private: false,
    };
    h.rt.profiles_report(vec![policy(&["anthropic"])]).unwrap();
    h.machines.set_profiles(h.devbox, vec![garden]);
    let params = SessionCreateParams {
        profile_id: Some(garden),
        ..h.create_params(&[(h.devbox, "~/src/app")])
    };
    let id = h.rt.create(params).await.unwrap().session.id;
    h.wait_state(id, SessionState::Idle).await;

    // Nothing changed: the prompt goes to the agent.
    reply(&mut h, id).await;
    assert_eq!(h.host.launches(id), 1);

    // A credential change: the idle agent is left alone, its next run goes to a new one.
    h.clock.advance(1_000);
    h.rt.credentials_changed(vec!["openai".into()]).unwrap();
    h.rt.tick();
    assert_eq!(h.host.launches(id), 1, "no relaunch while idle");
    reply(&mut h, id).await;
    assert_eq!(h.host.launches(id), 2);
    reply(&mut h, id).await;
    assert_eq!(h.host.launches(id), 2, "the new agent has the change");

    // So does a change of the profile's policy.
    h.clock.advance(1_000);
    h.rt.profiles_report(vec![policy(&["anthropic", "openai"])])
        .unwrap();
    reply(&mut h, id).await;
    assert_eq!(h.host.launches(id), 3);
    assert_eq!(
        h.host.launch_models(id)[2].0,
        policy(&["anthropic", "openai"]).models
    );
}

/// An agent daemon upgrade: agents launched by the previous one recorded no maximum age, and the
/// new one replaces those older than its default at once.
#[tokio::test]
async fn agents_without_a_recorded_age_get_the_default_after_an_upgrade() {
    let mut h = Harness::new(script()).await;
    let id = h.create().await;
    h.clock.advance(25 * 60 * MINUTE);
    h.rt.tick();
    assert_eq!(h.host.launches(id), 1, "no limit before");
    let mut h = h.upgrade(Some(Duration::from_secs(18 * 3600))).await;
    h.wait(id, "the reattached agent", |s| s.agent_live).await;
    // The tick replaces it once the reattached agent is writable (its barrier has returned).
    tokio::time::timeout(Duration::from_secs(10), async {
        while h.host.launches(id) < 2 {
            h.rt.tick();
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the replacement");
    launched(&mut h, id, 2).await;
}

#[tokio::test]
async fn a_connection_failure_restarts_the_agent_once_and_sends_the_prompt_again() {
    let mut h = Harness::new(unreachable()).await;
    let id = h.create().await;
    h.host
        .set_proxy_log("WARN tls_intercept: handshake failed for example.com:443");
    h.clock.advance(6 * MINUTE);
    // The new agent reaches the model.
    h.host.set_script(script());
    let ends = h.summary(id).last_turn_end_seq;
    h.prompt(id, "check the backups").await;
    launched(&mut h, id, 2).await;
    settled(&mut h, id, ends).await;
    let s = h
        .wait(id, "the reply", |s| {
            s.state == SessionState::Idle && s.preview == "ok"
        })
        .await;
    assert_eq!(s.model_unreachable, None);
    assert_eq!(s.last_outcome, Some(RunOutcome::Completed));
    assert_eq!(
        outcomes(&h, id).await,
        [Some(RunOutcome::Failed), Some(RunOutcome::Completed)]
    );
    // The same trigger, twice.
    let triggers = h.run_triggers(id).await;
    assert_eq!(triggers.len(), 2);
    assert_eq!(triggers[0], triggers[1]);
    assert!(matches!(triggers[0], RunTrigger::User { .. }));
    let prompts = h.host.prompts(id);
    assert_eq!(prompts, ["check the backups", "check the backups"]);
    // One notice, with the proxy's warning in its detail (read after the restart).
    let notices = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let notices = notices(&h, id).await;
            if notices
                .first()
                .and_then(|n| n.1.as_ref())
                .is_some_and(|d| d.contains("handshake failed"))
            {
                break notices;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the notice's detail");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].0, "Agent restarted: the model was unreachable");
}

#[tokio::test]
async fn a_schedule_and_a_job_wake_are_sent_again_with_their_triggers() {
    let mut h = Harness::new(unreachable()).await;
    let id = h.create().await;
    h.clock.advance(6 * MINUTE);
    h.host.set_script(script());
    let schedule = ScheduleId::generate();
    h.rt.prompt(SessionPromptParams {
        op_id: OpId::generate(),
        id,
        content: text("check the backups"),
        origin: PromptOrigin::Schedule {
            schedule_id: schedule,
            name: "backups".into(),
        },
        if_busy: IfBusy::Queue,
    })
    .await
    .unwrap();
    launched(&mut h, id, 2).await;
    h.wait(id, "the reply", |s| {
        s.state == SessionState::Idle && s.preview == "ok"
    })
    .await;
    let triggers = h.run_triggers(id).await;
    let backups = RunTrigger::Schedule {
        schedule_id: schedule,
        name: "backups".into(),
    };
    assert_eq!(triggers, [backups.clone(), backups]);

    // A job's exit wake (an injection) on an agent whose model became unreachable.
    h.clock.advance(31 * MINUTE);
    h.host.set_script(unreachable());
    h.rt.restart(SessionRestartParams {
        op_id: OpId::generate(),
        id,
        sandbox: None,
    })
    .await
    .unwrap();
    launched(&mut h, id, 3).await;
    let job = super::jobs::start(&h, id, "deploy").await;
    h.clock.advance(6 * MINUTE);
    h.host.set_script(script());
    h.machines.job_exit(h.devbox, job, 0);
    launched(&mut h, id, 4).await;
    h.wait(id, "the wake's reply", |s| {
        s.state == SessionState::Idle && s.preview == "ok"
    })
    .await;
    let triggers = h.run_triggers(id).await;
    let wakes: Vec<_> = triggers[2..].to_vec();
    assert_eq!(wakes.len(), 2, "{triggers:?}");
    assert_eq!(wakes[0], wakes[1]);
    assert!(matches!(wakes[0], RunTrigger::Inject { .. }), "{wakes:?}");
    assert_eq!(notices(&h, id).await.len(), 2);
}

#[tokio::test]
async fn a_fresh_agent_failing_the_same_way_shows_one_problem() {
    let mut h = Harness::new(unreachable()).await;
    let id = h.create().await;
    h.host
        .set_proxy_log("WARN tls_intercept: handshake failed for example.com:443");
    h.clock.advance(6 * MINUTE);
    h.prompt(id, "check the backups").await;
    launched(&mut h, id, 2).await;
    let s = h
        .wait(id, "the problem", |s| {
            s.model_unreachable
                .as_ref()
                .is_some_and(|p| p.proxy_log.is_some())
        })
        .await;
    assert_eq!(s.state, SessionState::Failed);
    let problem = s.model_unreachable.unwrap();
    assert_eq!(problem.error, UNREACHABLE);
    assert!(problem.proxy_log.unwrap().contains("handshake failed"));
    // No loop: the fresh agent is left alone.
    for _ in 0..3 {
        h.rt.tick();
    }
    assert_eq!(h.host.launches(id), 2);
    assert_eq!(h.host.prompts(id).len(), 2);
    assert_eq!(notices(&h, id).await.len(), 1);

    // Within the rate limit (and across a daemon restart), an old agent isn't restarted again.
    let mut h = h.restart().await;
    h.wait(id, "the reattached agent", |s| s.agent_live).await;
    h.clock.advance(10 * MINUTE);
    let ends = h.summary(id).last_turn_end_seq;
    h.prompt(id, "again").await;
    settled(&mut h, id, ends).await;
    h.rt.tick();
    assert_eq!(h.host.launches(id), 2);
    assert!(h.summary(id).model_unreachable.is_some());

    // After it, one more automatic restart.
    h.clock.advance(30 * MINUTE);
    h.host.set_script(script());
    h.prompt(id, "once more").await;
    launched(&mut h, id, 3).await;
    let s = h
        .wait(id, "the reply", |s| {
            s.state == SessionState::Idle && s.preview == "ok"
        })
        .await;
    assert_eq!(s.model_unreachable, None, "a completed run ends it");
    assert_eq!(notices(&h, id).await.len(), 2);
}

#[tokio::test]
async fn a_restart_by_the_user_ends_the_problem() {
    let mut h = Harness::new(unreachable()).await;
    let id = h.create().await;
    let ends = h.summary(id).last_turn_end_seq;
    h.prompt(id, "hello").await;
    settled(&mut h, id, ends).await;
    let s = h
        .wait(id, "the problem", |s| s.model_unreachable.is_some())
        .await;
    assert_eq!(h.host.launches(id), 1, "a young agent isn't restarted");
    assert_eq!(s.state, SessionState::Failed);
    h.rt.restart(SessionRestartParams {
        op_id: OpId::generate(),
        id,
        sandbox: None,
    })
    .await
    .unwrap();
    launched(&mut h, id, 2).await;
    assert_eq!(h.summary(id).model_unreachable, None);
}

#[tokio::test]
async fn other_failures_are_not_healed() {
    let script =
        FakeScript::default().default_turn([FakeStep::Fail("401 invalid x-api-key".into())]);
    let mut h = Harness::new(script).await;
    let id = h.create().await;
    h.clock.advance(6 * MINUTE);
    let ends = h.summary(id).last_turn_end_seq;
    h.prompt(id, "hello").await;
    settled(&mut h, id, ends).await;
    h.rt.tick();
    let s = h.summary(id);
    assert_eq!(s.state, SessionState::Failed);
    assert_eq!(s.model_unreachable, None);
    assert_eq!(h.host.launches(id), 1);
    assert!(notices(&h, id).await.is_empty());
}

/// Agents that live minutes (tests' short proxy CAs) count as fresh for a quarter of it.
#[tokio::test]
async fn a_short_lived_agent_is_fresh_for_a_quarter_of_its_age() {
    let agents = FakeAgents {
        capabilities: caps(),
        max_age_ms: Some(8 * MINUTE),
    };
    let mut h = Harness::with_agents(unreachable(), agents, None).await;
    let id = h.create().await;
    h.clock.advance(MINUTE);
    let ends = h.summary(id).last_turn_end_seq;
    h.prompt(id, "hello").await;
    settled(&mut h, id, ends).await;
    h.wait(id, "the problem", |s| s.model_unreachable.is_some())
        .await;
    assert_eq!(h.host.launches(id), 1, "fresh");

    h.clock.advance(2 * MINUTE);
    h.host.set_script(script());
    h.prompt(id, "hello").await;
    launched(&mut h, id, 2).await;
    h.wait(id, "the reply", |s| {
        s.state == SessionState::Idle && s.preview == "ok"
    })
    .await;
}

/// A replacement keeps the agent's model and thinking level: its launch starts with them (pi
/// resumes only choices the session has used).
#[tokio::test]
async fn a_replaced_agent_keeps_its_model_and_thinking_level() {
    let select = |id: &str, value: &str, choices: &[&str]| SessionOption {
        id: id.into(),
        label: id.into(),
        control: OptionControl::Select {
            value: value.into(),
            choices: choices
                .iter()
                .map(|v| OptionChoice {
                    value: (*v).into(),
                    label: (*v).into(),
                })
                .collect(),
        },
    };
    let script = script().options(vec![
        select("model", "anthropic/m", &["anthropic/m", "local/x/y"]),
        select("thinking", "off", &["off", "high"]),
    ]);
    let mut h = Harness::with_agents(script, aging(), None).await;
    let id = h.create().await;
    h.wait(id, "the options", |s| !s.options.is_empty()).await;
    for (option, value) in [("model", "local/x/y"), ("thinking", "high")] {
        h.rt.set_option(SessionSetOptionParams {
            op_id: OpId::generate(),
            id,
            option_id: option.into(),
            value: OptionValue::Choice(value.into()),
        })
        .await
        .unwrap();
    }
    h.wait(id, "the choices", |s| {
        s.options.iter().all(|o| {
            matches!(&o.control, OptionControl::Select { value, .. } if value == "local/x/y" || value == "high")
        })
    })
    .await;
    h.clock.advance(MAX_AGE);
    h.rt.tick();
    launched(&mut h, id, 2).await;
    let launches = h.host.launch_models(id);
    assert_eq!(launches[0].1, ModelDefaults::default());
    assert_eq!(
        launches[1].1,
        ModelDefaults {
            provider: Some("local".into()),
            model: Some("x/y".into()),
            thinking: Some("high".into()),
        }
    );
}

/// Prompts "hello" and waits for the reply.
async fn reply(h: &mut Harness, id: SessionId) {
    let ends = h.summary(id).last_turn_end_seq;
    h.prompt(id, "hello").await;
    h.wait(id, "the reply", |s| {
        s.last_turn_end_seq > ends && s.state == SessionState::Idle && s.preview == "ok"
    })
    .await;
}

//! Agents never need a manual restart (`heal`):
//!
//! - **recycling**: an agent launched before pi's agent dir changed is replaced right before a
//!   prompt or a wake would start a run on it; a replacement keeps the agent's model and
//!   thinking level;
//! - **self-healing**: a run that fails at the connection level restarts the agent once and
//!   sends its prompt again (a user's, a schedule's, an answer's injection), with one notice; a fresh agent
//!   failing the same way, or a second failure within the rate limit, shows one problem
//!   instead, until a run completes or the user restarts the agent;
//! - **credential problems**: a run the egress refused for want of a credential restarts
//!   nothing and shows the problem until a run completes.

use controlroom_drivers::fake::{FakeScript, FakeStep};
use controlroom_protocol::accounts::ModelDefaults;
use controlroom_protocol::agentd::{
    IfBusy, OptionValue, SessionPromptParams, SessionRestartParams, SessionSetOptionParams,
};
use controlroom_protocol::ids::{OpId, ScheduleId, SessionId};
use controlroom_protocol::session::{
    OptionChoice, OptionControl, PromptOrigin, RequestKind, RunOutcome, SessionOption, SessionState,
};
use controlroom_protocol::timeline::{ItemBody, RunTrigger};

use super::agent::{answer, ask};
use super::{Harness, text};
use crate::heal::HEAL_MIN_AGE_MS;

const MINUTE: i64 = 60 * 1000;
const UNREACHABLE: &str = "Connection error.";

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
async fn agents_launched_before_the_agent_dir_changed_are_replaced_before_their_next_run() {
    let mut h = Harness::new(script()).await;
    let id = h.create().await;

    // Nothing changed: the prompt goes to the agent.
    reply(&mut h, id).await;
    assert_eq!(h.host.launches(id), 1);

    // A new agent dir: the idle agent is left alone, its next run goes to a new one.
    h.clock.advance(1_000);
    h.rt.agent_dir_changed().unwrap();
    h.rt.tick();
    assert_eq!(h.host.launches(id), 1, "no relaunch while idle");
    reply(&mut h, id).await;
    assert_eq!(h.host.launches(id), 2);
    reply(&mut h, id).await;
    assert_eq!(h.host.launches(id), 2, "the new agent has the change");
}

#[tokio::test]
async fn a_connection_failure_restarts_the_agent_once_and_sends_the_prompt_again() {
    let mut h = Harness::new(unreachable()).await;
    let id = h.create().await;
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
    // One notice, with the run's error in its detail.
    let notices = notices(&h, id).await;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].0, "Agent restarted: the model was unreachable");
    assert!(
        notices[0]
            .1
            .as_ref()
            .is_some_and(|d| d.contains(UNREACHABLE))
    );
}

#[tokio::test]
async fn a_schedule_and_an_answer_are_sent_again_with_their_triggers() {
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

    // An answer (a waking injection) on an agent whose model became unreachable.
    h.clock.advance(31 * MINUTE);
    h.host.set_script(unreachable());
    h.rt.restart(SessionRestartParams {
        op_id: OpId::generate(),
        id,
    })
    .await
    .unwrap();
    launched(&mut h, id, 3).await;
    let question = ask(&h, id, "c1", "Which database?").await;
    h.clock.advance(6 * MINUTE);
    h.host.set_script(script());
    h.rt.respond(answer(id, &question, "Postgres"))
        .await
        .unwrap();
    launched(&mut h, id, 4).await;
    h.wait(id, "the answer's reply", |s| {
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
    h.clock.advance(6 * MINUTE);
    h.prompt(id, "check the backups").await;
    launched(&mut h, id, 2).await;
    let s = h
        .wait(id, "the problem", |s| s.model_unreachable.is_some())
        .await;
    assert_eq!(s.state, SessionState::Failed);
    assert_eq!(s.model_unreachable.unwrap().error, UNREACHABLE);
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
    // The model is its value only, as pi's driver reports it; the thinking level is a select.
    let model = SessionOption {
        id: "model".into(),
        label: "Model".into(),
        control: OptionControl::Model {
            value: "anthropic/m".into(),
        },
    };
    let script = script().options(vec![model, select("thinking", "off", &["off", "high"])]);
    let mut h = Harness::new(script).await;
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
            matches!(&o.control, OptionControl::Model { value } if value == "local/x/y")
                || matches!(&o.control, OptionControl::Select { value, .. } if value == "high")
        })
    })
    .await;
    h.clock.advance(1_000);
    h.rt.agent_dir_changed().unwrap();
    reply(&mut h, id).await;
    launched(&mut h, id, 2).await;
    let launches = h.host.launch_models(id);
    assert_eq!(launches[0], ModelDefaults::default());
    assert_eq!(
        launches[1],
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

/// The egress answered a model request with its credential problem (an expired sign-in that
/// can't be refreshed): pi's error names it. Its text even says "fetch failed", and the agent is
/// old enough for a heal restart ([`HEAL_MIN_AGE_MS`]), but nothing is restarted: the session
/// shows the problem until a run completes. (The VM end-to-end test's session is too young for
/// a restart, so this is the check that a credential problem never causes one.)
#[tokio::test]
async fn a_credential_problem_shows_without_a_restart_until_a_run_completes() {
    let error = "503 {\"error\":{\"type\":\"credential_problem\",\"message\":\"controlroom egress: \
                 no credential for openai-codex: the OAuth token of provider openai-codex could \
                 not be refreshed: fetch failed\"}}";
    let mut h = Harness::new(
        FakeScript::default()
            .turn("go", [FakeStep::Fail(error.into())])
            .turn("later", [FakeStep::Text("ok".into())]),
    )
    .await;
    let id = h.create().await;
    h.clock.advance(HEAL_MIN_AGE_MS + MINUTE);
    let ends = h.summary(id).last_turn_end_seq;
    h.prompt(id, "go").await;
    settled(&mut h, id, ends).await;
    let s = h
        .wait(id, "the credential problem", |s| {
            s.credential_problem.is_some()
        })
        .await;
    for _ in 0..3 {
        h.rt.tick();
    }
    let problem = s.credential_problem.unwrap();
    assert_eq!(
        (
            problem.provider.as_str(),
            problem.label.as_str(),
            problem.sign_in
        ),
        ("openai-codex", "ChatGPT (Codex)", true)
    );
    assert_eq!(
        problem.reason,
        "the OAuth token of provider openai-codex could not be refreshed: fetch failed"
    );
    assert!(s.model_unreachable.is_none());
    assert_eq!(h.host.launches(id), 1, "no restart");
    assert!(notices(&h, id).await.is_empty(), "no restart notice");

    // A completed run ends it.
    let ends = h.summary(id).last_turn_end_seq;
    h.prompt(id, "later").await;
    settled(&mut h, id, ends).await;
    h.wait(id, "the problem's end", |s| s.credential_problem.is_none())
        .await;
    assert_eq!(h.host.launches(id), 1);
}

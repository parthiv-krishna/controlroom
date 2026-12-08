//! `session.restart`: a live agent relaunches resumed with a fresh launch (the profile's current
//! policy), a running run stops with it, a stopped agent starts, op ids dedup, and it is refused
//! while the agent is starting and for closed sessions. `credential_problem`: the token broker's
//! report, until it serves that provider again. (Restarts the runtime does by itself are in
//! `heal`.)

use controlroom_drivers::fake::{FakeScript, FakeStep};
use controlroom_protocol::ErrorData;
use controlroom_protocol::agentd::{
    ModelDefaults, ModelPolicy, ProfilePolicy, SessionCreateParams, SessionRestartParams,
};
use controlroom_protocol::ids::UnixMillis;
use controlroom_protocol::ids::{OpId, ProfileId, SessionId};
use controlroom_protocol::session::{
    CredentialProblem, OptionChoice, OptionControl, SessionOption, SessionState, StartedBy,
};

use super::Harness;

fn restart(id: SessionId) -> SessionRestartParams {
    SessionRestartParams {
        op_id: OpId::generate(),
        id,
        sandbox: None,
    }
}

fn only(profile_id: ProfileId, accounts: &[&str]) -> ProfilePolicy {
    ProfilePolicy {
        profile_id,
        models: ModelPolicy::Only {
            accounts: accounts.iter().map(|a| (*a).to_owned()).collect(),
        },
        model_defaults: ModelDefaults::default(),
        private: false,
    }
}

/// An agent on `anthropic/m` whose "go" fails with `error`, and whose "build" runs until its
/// gate is released.
fn script(error: &str) -> FakeScript {
    FakeScript::default()
        .options(vec![SessionOption {
            id: "model".into(),
            label: "Model".into(),
            control: OptionControl::Select {
                value: "anthropic/m".into(),
                choices: vec![OptionChoice {
                    value: "anthropic/m".into(),
                    label: "m".into(),
                }],
            },
        }])
        .turn("go", [FakeStep::Fail(error.into())])
        .turn("fine", [FakeStep::Text("ok".into())])
        .turn(
            "build",
            [
                FakeStep::Gate("build".into()),
                FakeStep::Text("built".into()),
            ],
        )
}

/// Creates a session in `profile` and waits until its agent is idle with its options.
async fn create_in(h: &mut Harness, profile: ProfileId) -> SessionId {
    h.machines.set_profiles(h.devbox, vec![profile]);
    let params = SessionCreateParams {
        profile_id: Some(profile),
        ..h.create_params(&[(h.devbox, "~/src/app")])
    };
    let id = h.rt.create(params).await.unwrap().session.id;
    h.wait(id, "the idle agent", |s| {
        s.state == SessionState::Idle && !s.options.is_empty()
    })
    .await;
    id
}

/// Waits for the `n`th launch and the agent it brings up.
async fn relaunched(h: &mut Harness, id: SessionId, n: usize) {
    let host = h.host.clone();
    host.wait("the relaunch", |host| host.launch_models(id).len() == n)
        .await;
    h.wait(id, "the resumed agent", |s| s.agent_live).await;
}

#[tokio::test]
async fn a_live_agent_restarts_resumed_with_a_fresh_launch() {
    let mut h = Harness::new(script("x")).await;
    let garden = ProfileId::generate();
    h.rt.profiles_report(vec![only(garden, &["local"])])
        .unwrap();
    let id = create_in(&mut h, garden).await;

    // A policy reported after the launch reaches the agent only with a restart.
    h.rt.profiles_report(vec![only(garden, &["local", "anthropic"])])
        .unwrap();
    let params = restart(id);
    h.rt.restart(params.clone()).await.unwrap();
    h.rt.restart(params).await.unwrap();
    relaunched(&mut h, id, 2).await;
    let launches = h.host.launch_models(id);
    assert_eq!(launches.len(), 2, "the op id dedups");
    assert_eq!(launches[1].0, only(garden, &["local", "anthropic"]).models);
    let detail = h.detail(id).await;
    assert_eq!(detail.agent_sessions.len(), 2);
    assert_eq!(detail.agent_sessions[1].started_by, StartedBy::Resume);
    assert_eq!(
        detail.agent_sessions[0].native_id,
        detail.agent_sessions[1].native_id
    );
}

#[tokio::test]
async fn a_running_run_stops_and_a_stopped_agent_starts() {
    let mut h = Harness::new(script("x")).await;
    let garden = ProfileId::generate();
    h.rt.profiles_report(vec![only(garden, &["local"])])
        .unwrap();
    let id = create_in(&mut h, garden).await;

    h.prompt(id, "build").await;
    h.wait_state(id, SessionState::Working).await;
    h.rt.restart(restart(id)).await.unwrap();
    relaunched(&mut h, id, 2).await;
    let s = h.summary(id);
    assert!(s.last_error.is_some(), "the run was cut off: {s:?}");

    h.host.kill_agent(id);
    h.wait_state(id, SessionState::Dormant).await;
    h.rt.restart(restart(id)).await.unwrap();
    relaunched(&mut h, id, 3).await;
    assert_eq!(
        h.detail(id).await.agent_sessions.last().unwrap().started_by,
        StartedBy::Resume
    );
}

#[tokio::test]
async fn refused_while_starting_and_when_closed() {
    let mut h = Harness::new(script("x")).await;
    let garden = ProfileId::generate();
    h.rt.profiles_report(vec![only(garden, &["local"])])
        .unwrap();
    h.machines.set_profiles(h.devbox, vec![garden]);
    let params = SessionCreateParams {
        profile_id: Some(garden),
        ..h.create_params(&[(h.devbox, "~/src/app")])
    };
    let id = h.rt.create(params).await.unwrap().session.id;
    // The agent never hears from the daemon: it stays starting.
    h.host.hold_writes(id, true);
    let err = h.rt.restart(restart(id)).await.unwrap_err();
    assert_eq!(err.data, Some(ErrorData::Busy), "{err:?}");
    h.host.release_writes(id);
    h.wait_state(id, SessionState::Idle).await;

    h.rt.close(h.op(id)).await.unwrap();
    h.wait_state(id, SessionState::Closed).await;
    let err = h.rt.restart(restart(id)).await.unwrap_err();
    assert!(
        matches!(
            err.data,
            Some(ErrorData::InvalidState {
                state: SessionState::Closed
            })
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_credential_problem_shows_until_its_provider_is_served_again() {
    let mut h = Harness::new(script("503 Service Unavailable")).await;
    let garden = ProfileId::generate();
    h.rt.profiles_report(vec![only(garden, &["anthropic"])])
        .unwrap();
    let id = create_in(&mut h, garden).await;
    assert_eq!(h.summary(id).credential_problem, None);

    let problem = CredentialProblem {
        provider: "anthropic".into(),
        label: "Anthropic".into(),
        sign_in: true,
        reason: "refreshing anthropic failed: invalid_grant".into(),
        at: UnixMillis(5),
    };
    h.rt.credential_served(id, "anthropic", Some(problem.clone()))
        .unwrap();
    h.wait(id, "the credential problem", |s| {
        s.credential_problem.as_ref() == Some(&problem)
    })
    .await;
    // Another provider served says nothing about this one.
    h.rt.credential_served(id, "openai", None).unwrap();
    assert_eq!(h.summary(id).credential_problem, Some(problem));
    h.rt.credential_served(id, "anthropic", None).unwrap();
    h.wait(id, "the problem's end", |s| s.credential_problem.is_none())
        .await;
    // Unknown sessions are ignored.
    h.rt.credential_served(SessionId::generate(), "anthropic", None)
        .unwrap();
}

//! `session.restart`: a live agent relaunches resumed with a fresh launch, a running run stops
//! with it, a stopped agent starts, op ids dedup, and it is refused
//! while the agent is starting and for closed sessions. (Restarts the runtime does by itself are in
//! `heal`.)

use controlroom_drivers::fake::{FakeScript, FakeStep};
use controlroom_protocol::ErrorData;
use controlroom_protocol::agentd::SessionRestartParams;
use controlroom_protocol::ids::{OpId, SessionId};
use controlroom_protocol::session::{
    OptionChoice, OptionControl, SessionOption, SessionState, StartedBy,
};

use super::{Harness, create_params};

fn restart(id: SessionId) -> SessionRestartParams {
    SessionRestartParams {
        op_id: OpId::generate(),
        id,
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

/// Creates a session and waits until its agent is idle with its options.
async fn create_with_options(h: &mut Harness) -> SessionId {
    let id = h.rt.create(create_params()).await.unwrap().session.id;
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
    let id = create_with_options(&mut h).await;

    let params = restart(id);
    h.rt.restart(params.clone()).await.unwrap();
    h.rt.restart(params).await.unwrap();
    relaunched(&mut h, id, 2).await;
    let launches = h.host.launch_models(id);
    assert_eq!(launches.len(), 2, "the op id dedups");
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
    let id = create_with_options(&mut h).await;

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
    let id = h.rt.create(create_params()).await.unwrap().session.id;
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

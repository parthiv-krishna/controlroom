//! The hub's sessions keyed by (agent, session): a session is its link's agent's, an id another
//! agent has is refused, an agent's sessions are capped and bounded, and credential problems
//! spread over an agent's sessions on the account only.

use std::sync::Arc;

use controlroom_protocol::UnixMillis;
use controlroom_protocol::ids::{AgentId, SessionId};
use controlroom_protocol::manifest::ManifestAgent;
use controlroom_protocol::session::{
    CredentialProblem, OptionControl, SessionOption, SessionSummary,
};
use controlroom_protocol::ui::{AuthMode, StateEvent};

use super::{Hub, SessionChange};
use crate::attention::tests::summary;
use crate::auth::AuthPolicy;
use crate::config::{Services, Tuning};
use crate::limits::BoundedSummary;
use crate::store::{OwnerId, Store};

/// A declared agent `name` (no VM: nothing runs it).
pub(crate) fn agent(name: &str) -> ManifestAgent {
    ManifestAgent {
        name: AgentId::new(name),
        vm_unit: format!("microvm@{name}.service"),
        vm_state_dir: format!("/nonexistent/{name}"),
        vsock_socket: format!("/nonexistent/{name}/vsock.sock"),
        egress_user: format!("cr-egress-{name}"),
        egress_log: format!("/nonexistent/{name}/egress.jsonl"),
        accounts: vec!["codex".into(), "work".into()],
        memory: 2048,
        vcpus: 2,
        routes: Vec::new(),
        egress_allow: Vec::new(),
        idle_stop_s: None,
    }
}

/// A hub on a fresh in-memory store, without links.
pub(crate) fn hub(tuning: Tuning) -> Arc<Hub> {
    let store = Store::open_in_memory().unwrap();
    let services = Arc::new(Services {
        controller_id: store.controller_id().unwrap(),
        store,
        server_version: "0.0.0-test".into(),
        auth: AuthPolicy {
            mode: AuthMode::DevToken,
            allowed_subjects: vec![],
            allowed_groups: vec![],
        },
        push: None,
        agents_manifest: None,
        systemctl: None,
        accounts: None,
        tuning,
    });
    Hub::start(services, OwnerId::local()).unwrap()
}

/// `name`'s daemon reports `session` (declaring the agent first if needed).
pub(crate) fn report(hub: &Hub, name: &str, session: &SessionSummary) {
    let agent = AgentId::new(name);
    {
        let mut st = hub.lock();
        if !st.agents.contains_key(&agent) {
            let mut declared: Vec<ManifestAgent> =
                st.agents.values().map(|a| a.manifest.clone()).collect();
            declared.push(self::agent(name));
            st.set_agents(&hub.repo(), declared, UnixMillis(0));
        }
    }
    let bounded = BoundedSummary::new(session.clone()).expect("within the bounds");
    let change = SessionChange::Upsert(Box::new(bounded));
    hub.apply_sessions(&agent, vec![(session.id, change)]);
}

/// `agent-alpha`'s daemon reports `session`.
pub(crate) fn upsert(hub: &Hub, session: &SessionSummary) {
    report(hub, "agent-alpha", session);
}

fn session(id: SessionId, preview: &str) -> SessionSummary {
    let mut s = summary();
    s.id = id;
    s.preview = preview.into();
    s
}

fn feed_agent(hub: &Hub, id: SessionId) -> Option<(String, String)> {
    let st = hub.lock();
    st.sessions
        .feed()
        .into_iter()
        .find(|s| s.summary.id == id)
        .map(|s| (s.agent.to_string(), s.summary.preview))
}

#[tokio::test]
async fn a_session_is_its_links_agents_and_another_agent_cant_take_its_id() {
    let hub = hub(Tuning::default());
    let (alpha, beta) = (AgentId::new("agent-alpha"), AgentId::new("agent-beta"));
    let s = SessionId::generate();
    report(&hub, "agent-alpha", &session(s, "alpha's"));
    report(
        &hub,
        "agent-beta",
        &session(SessionId::generate(), "beta's own"),
    );
    assert_eq!(hub.session_agent(s).unwrap(), alpha);

    // Beta claims alpha's session id: refused, alpha's session stays as it was.
    report(&hub, "agent-beta", &session(s, "beta's claim"));
    assert_eq!(
        feed_agent(&hub, s),
        Some(("agent-alpha".into(), "alpha's".into()))
    );
    assert_eq!(hub.session_agent(s).unwrap(), alpha);
    hub.apply_sessions(&beta, vec![(s, SessionChange::Remove)]);
    assert!(feed_agent(&hub, s).is_some(), "beta can't delete it either");

    // Calls about the session go to alpha: alpha isn't connected, so they can't go anywhere.
    let err = hub.session_ready(s).await.unwrap_err();
    assert!(err.message.contains("agent-alpha"), "{err:?}");

    // Once alpha deleted it, the id is free.
    hub.apply_sessions(&alpha, vec![(s, SessionChange::Remove)]);
    assert_eq!(feed_agent(&hub, s), None);
    report(&hub, "agent-beta", &session(s, "beta's now"));
    assert_eq!(hub.session_agent(s).unwrap(), beta);
}

#[tokio::test]
async fn an_agent_has_at_most_its_share_of_sessions_with_bounded_summaries() {
    let hub = hub(Tuning {
        max_sessions_per_agent: 2,
        ..Tuning::default()
    });
    let ids: Vec<SessionId> = (0..3).map(|_| SessionId::generate()).collect();
    for id in &ids {
        report(&hub, "agent-alpha", &session(*id, &"x".repeat(10_000)));
    }
    report(&hub, "agent-beta", &session(SessionId::generate(), "beta"));
    let feed = hub.lock().sessions.feed();
    let alphas: Vec<_> = feed
        .iter()
        .filter(|s| s.agent.as_str() == "agent-alpha")
        .collect();
    assert_eq!(alphas.len(), 2, "the third is refused");
    assert!(alphas.iter().all(|s| s.summary.preview.len() == 200));
    assert_eq!(feed.len(), 3, "the other agent is unaffected");
    assert!(hub.session_agent(ids[2]).is_err());
}

fn on_account(id: SessionId, account: &str) -> SessionSummary {
    let mut s = session(id, "");
    let model = format!("{account}/m1");
    s.options = vec![SessionOption {
        id: "model".into(),
        label: "Model".into(),
        control: OptionControl::Model { value: model },
    }];
    s
}

#[tokio::test]
async fn a_credential_problem_shows_on_the_agents_sessions_on_its_account() {
    let hub = hub(Tuning::default());
    let (failing, other, elsewhere, beta) = (
        SessionId::generate(),
        SessionId::generate(),
        SessionId::generate(),
        SessionId::generate(),
    );
    report(&hub, "agent-alpha", &on_account(other, "codex"));
    report(&hub, "agent-alpha", &on_account(elsewhere, "work"));
    report(&hub, "agent-beta", &on_account(beta, "codex"));
    let cursor = hub.lock().feed.cursor();
    let mut s = on_account(failing, "codex");
    s.credential_problem = Some(CredentialProblem {
        provider: "codex".into(),
        label: "ChatGPT (Codex)".into(),
        sign_in: true,
        reason: "refresh failed".into(),
        at: UnixMillis(10),
    });
    report(&hub, "agent-alpha", &s);

    let shown = |id| {
        hub.lock()
            .sessions
            .feed()
            .into_iter()
            .find(|s| s.summary.id == id)
            .unwrap()
            .summary
            .credential_problem
    };
    assert!(shown(failing).is_some());
    assert!(
        shown(other).is_some(),
        "the agent's other session on the account"
    );
    assert!(shown(elsewhere).is_none(), "another account");
    assert!(shown(beta).is_none(), "another agent");
    // The other session was sent again with the problem.
    let changes = hub.lock().feed.changes_since(Some(cursor)).unwrap();
    let upserted: Vec<SessionId> = changes
        .iter()
        .filter_map(|c| match &c.event {
            StateEvent::SessionUpserted { session } => Some(session.summary.id),
            _ => None,
        })
        .collect();
    assert_eq!(upserted, [failing, other]);
}

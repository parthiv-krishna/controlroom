//! The fleet's sessions keyed by (agent, session): a session is its link's agent's, an id
//! another agent has is refused, an agent's sessions are capped and bounded, and credential
//! problems spread over an agent's sessions on the account only. And its users: each hub sees
//! the agents its user may use, follows a change of access live, and reads on its own.

use std::sync::Arc;

use controlroom_protocol::UnixMillis;
use controlroom_protocol::ids::{AgentId, SessionId};
use controlroom_protocol::manifest::ManifestAgent;
use controlroom_protocol::session::{
    Attention, CredentialProblem, OptionControl, SessionOption, SessionSummary,
};
use controlroom_protocol::ui::{AgentAccess, AuthMode, StateEvent, Task};
use controlroom_protocol::{ErrorData, Seq};

use super::{Fleet, SessionChange, Viewer};
use crate::attention::tests::summary;
use crate::auth::AuthPolicy;
use crate::config::{Services, Tuning};
use crate::hub::Hub;
use crate::limits::BoundedSummary;
use crate::notify::PushConfig;
use crate::store::{NewTask, OwnerId, Store};

/// A declared agent `name` (no VM: nothing runs it), without an access list.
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
        access: AgentAccess::default(),
    }
}

/// A declared agent `name` that `users` and the members of `groups` may use.
pub(crate) fn shared(name: &str, users: &[&str], groups: &[&str]) -> ManifestAgent {
    ManifestAgent {
        access: AgentAccess {
            users: users.iter().map(|u| (*u).into()).collect(),
            groups: groups.iter().map(|g| (*g).into()).collect(),
        },
        ..agent(name)
    }
}

/// The services on `store`, without links.
pub(crate) fn services(store: Store, tuning: Tuning, push: Option<PushConfig>) -> Arc<Services> {
    Arc::new(Services {
        controller_id: store.controller_id().unwrap(),
        store,
        server_version: "0.0.0-test".into(),
        auth: AuthPolicy {
            mode: AuthMode::DevToken,
            allowed_subjects: vec![],
            allowed_groups: vec![],
            admin_subjects: vec![],
            admin_groups: vec![],
        },
        push,
        agents_manifest: None,
        systemctl: None,
        accounts: None,
        tuning,
    })
}

fn viewer(subject: &str, groups: &[&str], admin: bool) -> Viewer {
    Viewer {
        subject: subject.into(),
        groups: groups.iter().map(|g| (*g).into()).collect(),
        admin,
        admitted: true,
    }
}

/// `subject`'s hub, joined to `fleet` as `viewer`.
fn member(fleet: &Arc<Fleet>, viewer: Viewer) -> Arc<Hub> {
    let owner = OwnerId::new(&viewer.subject);
    fleet
        .services
        .store
        .ensure_owner(&owner, &viewer.groups)
        .unwrap();
    Hub::start(fleet, owner, viewer).unwrap()
}

/// An admin's hub on a fleet with `services` (the agents the tests declare have no access list:
/// the admin's).
pub(crate) fn admin_hub(services: Arc<Services>) -> Arc<Hub> {
    let fleet = Fleet::start(services).unwrap();
    member(&fleet, viewer("root", &[], true))
}

/// An admin's hub on a fresh in-memory store.
pub(crate) fn hub(tuning: Tuning) -> Arc<Hub> {
    admin_hub(services(Store::open_in_memory().unwrap(), tuning, None))
}

/// Declares `agents` (replacing the manifest).
pub(crate) fn declare(fleet: &Fleet, agents: Vec<ManifestAgent>) {
    let mut st = fleet.lock();
    st.set_agents(&fleet.services.store, agents, UnixMillis(0));
}

/// `name`'s daemon reports `session` (declaring the agent first if needed).
pub(crate) fn report(hub: &Hub, name: &str, session: &SessionSummary) {
    let agent = AgentId::new(name);
    let fleet = &hub.fleet;
    let declared: Option<Vec<ManifestAgent>> = {
        let st = fleet.lock();
        (!st.agents.contains_key(&agent)).then(|| {
            let mut declared: Vec<ManifestAgent> =
                st.agents.values().map(|a| a.manifest.clone()).collect();
            declared.push(self::agent(name));
            declared
        })
    };
    if let Some(declared) = declared {
        declare(fleet, declared);
    }
    apply(fleet, name, session);
}

/// `name`'s daemon reports `session` (a declared agent).
pub(crate) fn apply(fleet: &Fleet, name: &str, session: &SessionSummary) {
    let bounded = BoundedSummary::new(session.clone()).expect("within the bounds");
    let change = SessionChange::Upsert(Box::new(bounded));
    fleet.apply_sessions(&AgentId::new(name), vec![(session.id, change)]);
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

/// The hub's own view of its sessions, from a snapshot.
fn snapshot(hub: &Hub) -> controlroom_protocol::ui::StateSnapshot {
    let fleet = hub.fleet.lock();
    let st = hub.lock();
    hub.snapshot(&fleet, &st).unwrap()
}

fn feed_agent(hub: &Hub, id: SessionId) -> Option<(String, String)> {
    snapshot(hub)
        .sessions
        .into_iter()
        .find(|s| s.summary.id == id)
        .map(|s| (s.agent.to_string(), s.summary.preview))
}

/// The events of the hub's feed since `cursor`.
fn events_since(hub: &Hub, cursor: controlroom_protocol::ui::StateCursor) -> Vec<StateEvent> {
    hub.lock()
        .feed
        .changes_since(Some(cursor))
        .unwrap()
        .into_iter()
        .map(|c| c.event)
        .collect()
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
    hub.fleet
        .apply_sessions(&beta, vec![(s, SessionChange::Remove)]);
    assert!(feed_agent(&hub, s).is_some(), "beta can't delete it either");

    // Calls about the session go to alpha: alpha isn't connected, so they can't go anywhere.
    let err = hub.session_ready(s).await.unwrap_err();
    assert!(err.message.contains("agent-alpha"), "{err:?}");

    // Once alpha deleted it, the id is free.
    hub.fleet
        .apply_sessions(&alpha, vec![(s, SessionChange::Remove)]);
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
    let feed = snapshot(&hub).sessions;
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
        snapshot(&hub)
            .sessions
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

/// alice may use agent-alpha (by subject), bob agent-beta (by group `staff`), and only admins
/// agent-gamma; each agent has one session.
struct Users {
    fleet: Arc<Fleet>,
    alice: Arc<Hub>,
    bob: Arc<Hub>,
    root: Arc<Hub>,
    alpha: SessionId,
    beta: SessionId,
    gamma: SessionId,
}

impl Users {
    fn new() -> Self {
        let fleet = Fleet::start(services(
            Store::open_in_memory().unwrap(),
            Tuning::default(),
            None,
        ))
        .unwrap();
        let alice = member(&fleet, viewer("alice", &[], false));
        let bob = member(&fleet, viewer("bob", &["staff"], false));
        let root = member(&fleet, viewer("root", &["admins"], true));
        declare(&fleet, Self::manifest(&["alice"]));
        let (alpha, beta, gamma) = (
            SessionId::generate(),
            SessionId::generate(),
            SessionId::generate(),
        );
        apply(&fleet, "agent-alpha", &session(alpha, "alpha's"));
        apply(&fleet, "agent-beta", &session(beta, "beta's"));
        apply(&fleet, "agent-gamma", &session(gamma, "gamma's"));
        Self {
            fleet,
            alice,
            bob,
            root,
            alpha,
            beta,
            gamma,
        }
    }

    /// agent-alpha shared with `alpha_users`, agent-beta with the group `staff`, agent-gamma
    /// with nobody.
    fn manifest(alpha_users: &[&str]) -> Vec<ManifestAgent> {
        vec![
            shared("agent-alpha", alpha_users, &[]),
            shared("agent-beta", &[], &["staff"]),
            agent("agent-gamma"),
        ]
    }
}

fn names(hub: &Hub) -> (Vec<String>, Vec<SessionId>) {
    let s = snapshot(hub);
    (
        s.agents.iter().map(|a| a.name.to_string()).collect(),
        s.sessions.iter().map(|s| s.summary.id).collect(),
    )
}

#[tokio::test]
async fn each_user_sees_only_the_agents_they_may_use_and_unknown_is_unknown() {
    let u = Users::new();
    assert_eq!(names(&u.alice), (vec!["agent-alpha".into()], vec![u.alpha]));
    assert_eq!(names(&u.bob), (vec!["agent-beta".into()], vec![u.beta]));
    assert_eq!(
        names(&u.root),
        (vec!["agent-gamma".into()], vec![u.gamma]),
        "an admin isn't a member of a listed agent"
    );
    // Another agent's session is refused like one no agent has.
    let unknown = |e: controlroom_protocol::RpcError| e.data;
    assert_eq!(
        u.alice.session_agent(u.beta).map_err(unknown),
        Err(Some(ErrorData::UnknownSession { id: u.beta }))
    );
    let nobodys = SessionId::generate();
    assert_eq!(
        u.alice.session_agent(nobodys).map_err(unknown),
        Err(Some(ErrorData::UnknownSession { id: nobodys }))
    );
    let beta = AgentId::new("agent-beta");
    let refused = u.alice.agent(&beta).unwrap_err();
    let undeclared = u.alice.agent(&AgentId::new("agent-delta")).unwrap_err();
    assert_eq!(refused.data, Some(ErrorData::InvalidParams));
    assert_eq!(refused.data, undeclared.data);
    assert!(u.alice.session(u.beta).is_none());
    assert!(u.bob.session(u.beta).is_some());
}

#[tokio::test]
async fn a_change_of_access_adds_or_removes_the_agent_with_its_sessions_live() {
    let u = Users::new();
    let (alice_at, bob_at) = (u.alice.lock().feed.cursor(), u.bob.lock().feed.cursor());
    // The manifest shares agent-alpha with bob too, and no longer with alice.
    declare(&u.fleet, Users::manifest(&["bob"]));
    let gained = events_since(&u.bob, bob_at);
    assert!(
        gained.iter().any(
            |e| matches!(e, StateEvent::AgentChanged { agent } if agent.name.as_str() == "agent-alpha")
        ),
        "{gained:?}"
    );
    assert!(gained.iter().any(
        |e| matches!(e, StateEvent::SessionUpserted { session } if session.summary.id == u.alpha)
    ));
    assert_eq!(names(&u.bob).1.len(), 2);
    let lost = events_since(&u.alice, alice_at);
    assert!(
        lost.iter().any(
            |e| matches!(e, StateEvent::SessionRemoved { session_id } if *session_id == u.alpha)
        )
    );
    assert!(
        lost.iter().any(
            |e| matches!(e, StateEvent::AgentRemoved { name } if name.as_str() == "agent-alpha")
        )
    );
    assert_eq!(names(&u.alice), (vec![], vec![]));
    assert!(u.alice.session_agent(u.alpha).is_err());

    // Bob signs in again without `staff`: agent-beta leaves his feed at once.
    let bob_at = u.bob.lock().feed.cursor();
    u.fleet.lock().set_viewer(
        &u.fleet.services.store,
        &OwnerId::new("bob"),
        viewer("bob", &[], false),
    );
    let lost = events_since(&u.bob, bob_at);
    assert!(
        lost.iter().any(
            |e| matches!(e, StateEvent::AgentRemoved { name } if name.as_str() == "agent-beta")
        )
    );
    assert_eq!(names(&u.bob), (vec!["agent-alpha".into()], vec![u.alpha]));

    // A session change goes to the members only.
    let (alice_at, bob_at) = (u.alice.lock().feed.cursor(), u.bob.lock().feed.cursor());
    apply(&u.fleet, "agent-alpha", &session(u.alpha, "changed"));
    assert!(events_since(&u.alice, alice_at).is_empty());
    assert_eq!(events_since(&u.bob, bob_at).len(), 1);
}

#[tokio::test]
async fn read_marks_are_each_users_own() {
    let u = Users::new();
    declare(&u.fleet, Users::manifest(&["alice", "bob"]));
    let mut done = session(u.alpha, "done");
    done.last_turn_end_seq = Seq(7);
    done.unread = true;
    done.attention = Some(Attention::Unread);
    apply(&u.fleet, "agent-alpha", &done);
    let seen = |hub: &Hub| {
        let s = hub.session(u.alpha).unwrap().summary;
        (s.read_seq, s.unread, s.attention)
    };
    assert_eq!(seen(&u.alice), (Seq(0), true, Some(Attention::Unread)));
    let cursor = u.alice.mark_read(u.alpha, Seq(99)).unwrap();
    assert_eq!(
        (cursor.read_seq, cursor.unread),
        (Seq(7), false),
        "never past the turn end"
    );
    assert_eq!(seen(&u.alice), (Seq(7), false, None));
    assert_eq!(
        seen(&u.bob),
        (Seq(0), true, Some(Attention::Unread)),
        "bob's are his"
    );
    let shown = snapshot(&u.alice).sessions[0].summary.clone();
    assert_eq!((shown.read_seq, shown.unread), (Seq(7), false));
    let cursor = u.alice.mark_unread(u.alpha).unwrap();
    assert_eq!((cursor.read_seq, cursor.unread), (Seq(6), true));
    // Kept in the store: a new hub of alice's reads them.
    let stored = u.fleet.services.store.owner(&OwnerId::new("alice"));
    assert_eq!(stored.read_marks().list().unwrap(), [(u.alpha, Seq(6))]);
    // Marking a session of an agent alice may not use is an unknown session.
    assert_eq!(
        u.alice.mark_read(u.beta, Seq(1)).unwrap_err().data,
        Some(ErrorData::UnknownSession { id: u.beta })
    );
}

#[tokio::test]
async fn a_task_shows_the_links_to_the_users_agents_only() {
    let u = Users::new();
    let links = [("agent-alpha", u.alpha), ("agent-beta", u.beta)]
        .into_iter()
        .map(|(agent, session_id)| controlroom_protocol::ui::TaskLink {
            agent: AgentId::new(agent),
            session_id,
        })
        .collect();
    let task = u
        .alice
        .repo()
        .tasks()
        .insert(NewTask {
            title: "both".into(),
            status: controlroom_protocol::ui::TaskStatus::Todo,
            order: None,
            priority: controlroom_protocol::ui::Priority::P2,
            notes: String::new(),
            checklist: Vec::new(),
            links,
        })
        .unwrap();
    let linked = |t: &Task| -> Vec<SessionId> { t.links.iter().map(|l| l.session_id).collect() };
    assert_eq!(linked(&snapshot(&u.alice).tasks[0]), [u.alpha]);
    // Alice gains agent-beta (through `staff`): the task is sent again with both links.
    let at = u.alice.lock().feed.cursor();
    u.fleet.lock().set_viewer(
        &u.fleet.services.store,
        &OwnerId::new("alice"),
        viewer("alice", &["staff"], false),
    );
    let resent: Vec<Task> = events_since(&u.alice, at)
        .into_iter()
        .filter_map(|e| match e {
            StateEvent::TaskUpserted { task } => Some(task),
            _ => None,
        })
        .collect();
    assert_eq!(resent.len(), 1);
    assert_eq!(resent[0].id, task.id);
    assert_eq!(linked(&resent[0]).len(), 2);
}

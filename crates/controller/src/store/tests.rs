use controlroom_protocol::UnixMillis;
use controlroom_protocol::ids::{AgentId, DeviceId, SessionId};
use controlroom_protocol::ui::{AuthMode, ContactScope, Priority, Task, TaskLink, TaskStatus};

use super::*;

fn store() -> (Store, OwnerId) {
    let store = Store::open_in_memory().unwrap();
    let owner = OwnerId::local();
    store.ensure_owner(&owner).unwrap();
    (store, owner)
}

fn new_task(title: &str) -> tasks::NewTask {
    tasks::NewTask {
        title: title.into(),
        status: TaskStatus::Backlog,
        order: None,
        priority: Priority::P2,
        notes: String::new(),
        checklist: Vec::new(),
        links: Vec::new(),
    }
}

#[test]
fn a_database_with_another_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("controller.sqlite");
    Store::open(&path).unwrap();
    // Reopening the same version works.
    Store::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    drop(conn);
    let err = Store::open(&path).err().unwrap();
    assert!(err.to_string().contains("delete the database"), "{err}");
}

#[test]
fn controller_id_is_stable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("controller.sqlite");
    let first = Store::open(&path).unwrap().controller_id().unwrap();
    assert_eq!(Store::open(&path).unwrap().controller_id().unwrap(), first);
}

#[test]
fn rows_are_scoped_to_their_owner() {
    let (store, alice) = store();
    let bob = OwnerId::new("bob");
    store.ensure_owner(&bob).unwrap();
    let task = store.owner(&alice).tasks().insert(new_task("app")).unwrap();
    assert!(store.owner(&bob).tasks().get(task.id).unwrap().is_none());
    assert!(store.owner(&bob).tasks().list().unwrap().is_empty());
    assert!(
        !store
            .owner(&bob)
            .tasks()
            .update(task.id, Some("x"), None, None)
            .unwrap()
    );
    assert!(!store.owner(&bob).tasks().delete(task.id).unwrap());
    assert_eq!(store.owner_ids().unwrap().len(), 2);
}

#[test]
fn tasks_with_checklist_and_dangling_links() {
    let (store, owner) = store();
    let repo = store.owner(&owner);
    let (s1, s2) = (SessionId::generate(), SessionId::generate());
    let link = |session_id| TaskLink {
        agent: AgentId::new("agent-alpha"),
        session_id,
    };
    let task = repo
        .tasks()
        .insert(tasks::NewTask {
            title: "ship".into(),
            status: TaskStatus::Backlog,
            order: None,
            priority: Priority::P1,
            notes: String::new(),
            checklist: vec!["a".into(), "c".into()],
            links: vec![link(s1), link(s2)],
        })
        .unwrap();
    assert_eq!(task.links, [link(s1), link(s2)]);
    let texts = |t: &Task| {
        t.checklist
            .iter()
            .map(|c| c.text.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(texts(&task), ["a", "c"]);

    // Insert between, tick one entry, remove another: only those rows change.
    assert!(repo.tasks().checklist_add(task.id, "b", Some(1)).unwrap());
    let task = repo.tasks().get(task.id).unwrap().unwrap();
    assert_eq!(texts(&task), ["a", "b", "c"]);
    let b = task.checklist[1].id;
    assert!(
        repo.tasks()
            .checklist_update(task.id, b, None, Some(true))
            .unwrap()
    );
    assert!(
        repo.tasks()
            .checklist_remove(task.id, task.checklist[0].id)
            .unwrap()
    );
    let task = repo.tasks().get(task.id).unwrap().unwrap();
    assert_eq!(texts(&task), ["b", "c"]);
    assert!(task.checklist[0].done);

    // Links survive anything but the task's deletion.
    assert_eq!(repo.tasks().linked_to(s1).unwrap(), [task.id]);
    assert!(
        repo.tasks()
            .update(task.id, Some("ship it"), None, None)
            .unwrap()
    );
    let task = repo.tasks().get(task.id).unwrap().unwrap();
    assert_eq!(
        (task.title.as_str(), task.priority),
        ("ship it", Priority::P1)
    );
    // Moving only from the given columns.
    assert!(
        repo.tasks()
            .move_if_in(
                task.id,
                &[TaskStatus::Backlog, TaskStatus::Todo],
                TaskStatus::Doing
            )
            .unwrap()
    );
    assert!(
        !repo
            .tasks()
            .move_if_in(task.id, &[TaskStatus::Backlog], TaskStatus::Doing)
            .unwrap()
    );
    assert_eq!(
        repo.tasks().get(task.id).unwrap().unwrap().status,
        TaskStatus::Doing
    );
    assert!(repo.tasks().delete(task.id).unwrap());
    assert!(repo.tasks().linked_to(s2).unwrap().is_empty());
}

#[test]
fn devices_sessions_and_push_cascade_on_removal() {
    let (store, owner) = store();
    let repo = store.owner(&owner);
    let phone = DeviceId::new("phone");
    let laptop = DeviceId::new("laptop");
    repo.devices().register(&phone, "Phone").unwrap();
    // Registering again keeps the server's label.
    assert_eq!(
        repo.devices().register(&phone, "Other").unwrap().label,
        "Phone"
    );
    repo.devices().register(&laptop, "Laptop").unwrap();
    let session = |hash: &str, device: &DeviceId| NewAuthSession {
        token_hash: hash.into(),
        mode: AuthMode::Oidc,
        subject: "alice".into(),
        groups: vec!["staff".into()],
        name: None,
        email: None,
        device_id: Some(device.clone()),
        csrf_token: "csrf".into(),
        expires_at: UnixMillis(i64::MAX),
    };
    repo.auth_sessions().create(session("h1", &phone)).unwrap();
    repo.auth_sessions().create(session("h2", &laptop)).unwrap();
    assert!(
        repo.push()
            .set(&PushSubscriptionRow {
                device_id: phone.clone(),
                endpoint: "https://push.example.com/1".into(),
                p256dh: "p".into(),
                auth: "a".into(),
            })
            .unwrap()
    );
    assert!(repo.devices().get(&phone).unwrap().unwrap().push);
    let delivery = Delivery {
        device_id: &phone,
        session_id: SessionId::generate(),
        event_key: "approval:r1",
    };
    assert!(repo.push().claim(delivery).unwrap());
    assert!(!repo.push().claim(delivery).unwrap(), "deduplicated");
    repo.push().release(delivery).unwrap();
    assert!(
        repo.push().claim(delivery).unwrap(),
        "released after a failure"
    );

    assert!(repo.devices().remove(&phone).unwrap());
    let lookup = store.auth_sessions();
    assert!(lookup.get("h1", UnixMillis(0)).unwrap().is_none());
    assert!(lookup.get("h2", UnixMillis(0)).unwrap().is_some());
    assert!(repo.push().get(&phone).unwrap().is_none());
    // An unknown device can neither subscribe nor be claimed.
    assert!(!repo.push().claim(delivery).unwrap());
}

#[test]
fn auth_sessions_slide_and_expire() {
    let (store, owner) = store();
    let repo = store.owner(&owner);
    repo.auth_sessions()
        .create(NewAuthSession {
            token_hash: "h".into(),
            mode: AuthMode::DevToken,
            subject: "dev".into(),
            groups: vec![],
            name: None,
            email: None,
            device_id: None,
            csrf_token: "c".into(),
            expires_at: UnixMillis(100),
        })
        .unwrap();
    let lookup = store.auth_sessions();
    let touched = lookup
        .touch("h", UnixMillis(50), UnixMillis(500))
        .unwrap()
        .unwrap();
    assert_eq!(touched.expires_at, UnixMillis(500));
    assert_eq!(touched.mode, AuthMode::DevToken);
    assert!(
        lookup
            .touch("h", UnixMillis(600), UnixMillis(900))
            .unwrap()
            .is_none()
    );
    assert_eq!(lookup.purge_expired(UnixMillis(600)).unwrap(), 1);
}

#[test]
fn contact_grants_are_listed_and_revoked() {
    let (store, owner) = store();
    let repo = store.owner(&owner);
    let (alpha, beta) = (AgentId::new("agent-alpha"), AgentId::new("agent-beta"));
    let (a, b, c) = (
        SessionId::generate(),
        SessionId::generate(),
        SessionId::generate(),
    );
    for (session, agent) in [(a, &alpha), (b, &alpha), (c, &beta)] {
        assert_eq!(
            repo.session_agents().claim(session, agent).unwrap(),
            Claim::Granted
        );
    }
    let contact_grant = repo
        .contact_grants()
        .insert(a, b, ContactScope::Pair, None)
        .unwrap();
    assert_eq!(contact_grant.agent, alpha);
    // Contact never crosses agents, nor reaches a session no agent has.
    for (from, to) in [(a, c), (c, b), (a, SessionId::generate())] {
        let refused = repo
            .contact_grants()
            .insert(from, to, ContactScope::Once, None);
        assert!(
            matches!(refused, Err(StoreError::Conflict(_))),
            "{refused:?}"
        );
    }
    assert_eq!(
        repo.contact_grants().list().unwrap(),
        std::slice::from_ref(&contact_grant)
    );
    assert!(repo.contact_grants().delete(contact_grant.id).unwrap());
    assert!(!repo.contact_grants().delete(contact_grant.id).unwrap());
}

#[test]
fn a_session_id_is_its_first_agents_while_it_exists() {
    let (store, owner) = store();
    let repo = store.owner(&owner);
    let ids = repo.session_agents();
    let (alpha, beta) = (AgentId::new("agent-alpha"), AgentId::new("agent-beta"));
    let s = SessionId::generate();
    assert_eq!(ids.claim(s, &alpha).unwrap(), Claim::Granted);
    assert_eq!(ids.claim(s, &alpha).unwrap(), Claim::Granted);
    assert_eq!(ids.claim(s, &beta).unwrap(), Claim::Taken(alpha.clone()));
    // Only its agent releases it.
    ids.release(s, &beta).unwrap();
    let owned = |summary| OwnedSession {
        session: s,
        agent: alpha.clone(),
        summary,
    };
    assert_eq!(ids.list().unwrap(), [owned(None)]);
    ids.release(s, &alpha).unwrap();
    assert_eq!(ids.claim(s, &beta).unwrap(), Claim::Granted);
}

#[test]
fn a_sessions_last_summary_is_saved_with_its_id_and_goes_with_it() {
    let (store, owner) = store();
    let repo = store.owner(&owner);
    let ids = repo.session_agents();
    let (alpha, beta) = (AgentId::new("agent-alpha"), AgentId::new("agent-beta"));
    let mut summary = crate::attention::tests::summary();
    summary.id = SessionId::generate();
    let s = summary.id;
    ids.claim(s, &alpha).unwrap();
    // Only its agent's summary is saved, and only while the agent owns it.
    let mut forged = summary.clone();
    forged.preview = "beta's".into();
    ids.save_summaries(&[(beta.clone(), forged)]).unwrap();
    assert_eq!(ids.list().unwrap()[0].summary, None);
    ids.save_summaries(&[(alpha.clone(), summary.clone())])
        .unwrap();
    assert_eq!(
        ids.list().unwrap(),
        [OwnedSession {
            session: s,
            agent: alpha.clone(),
            summary: Some(summary.clone()),
        }]
    );
    ids.release(s, &alpha).unwrap();
    ids.save_summaries(&[(alpha.clone(), summary)]).unwrap();
    assert!(ids.list().unwrap().is_empty(), "no row comes back");
}

#[test]
fn an_agent_is_stopped_from_the_users_stop_until_it_is_cleared() {
    let (store, owner) = store();
    let other = OwnerId::new("other");
    store.ensure_owner(&other).unwrap();
    let repo = store.owner(&owner);
    let stopped = repo.stopped_agents();
    let alpha = AgentId::new("agent-alpha");
    stopped.set(&alpha, UnixMillis(1)).unwrap();
    stopped.set(&alpha, UnixMillis(2)).unwrap();
    assert_eq!(stopped.list().unwrap(), std::slice::from_ref(&alpha));
    assert!(
        store
            .owner(&other)
            .stopped_agents()
            .list()
            .unwrap()
            .is_empty()
    );
    stopped.clear(&alpha).unwrap();
    assert!(stopped.list().unwrap().is_empty());
}

#[test]
fn an_agents_last_catalog_is_kept_per_owner_until_it_is_removed() {
    use controlroom_protocol::agentd::ModelsCatalog;

    let (store, owner) = store();
    let other = OwnerId::new("other");
    store.ensure_owner(&other).unwrap();
    let repo = store.owner(&owner);
    let catalogs = repo.agent_catalogs();
    let alpha = AgentId::new("agent-alpha");
    assert_eq!(catalogs.get(&alpha).unwrap(), None);
    let mut catalog = ModelsCatalog {
        error: Some("one account is signed out".into()),
        ..ModelsCatalog::default()
    };
    catalogs.set(&alpha, &catalog).unwrap();
    catalog.error = None;
    catalogs.set(&alpha, &catalog).unwrap();
    assert_eq!(catalogs.get(&alpha).unwrap(), Some(catalog));
    assert_eq!(
        store.owner(&other).agent_catalogs().get(&alpha).unwrap(),
        None
    );
    catalogs.remove(&alpha).unwrap();
    assert_eq!(catalogs.get(&alpha).unwrap(), None);
}

//! The notifier against a real hub on paused time: delay, presence hold and release, focus,
//! dedup and restarts. Sessions come in as the agent daemon's feed would deliver them; clients
//! are registered like UI connections.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use controlroom_protocol::ids::{DeviceId, SessionId};
use controlroom_protocol::session::{RequestState, SessionSummary};
use controlroom_protocol::timeline::NoticeLevel;
use controlroom_protocol::ui::NotificationsSetPreferencesParams;
use futures::future::BoxFuture;
use tokio::sync::{mpsc, watch};

use super::{PushConfig, PushOutcome, PushSender, prefs};
use crate::attention::tests::{notice, request, summary};
use crate::config::Tuning;
use crate::fleet::tests::{admin_hub, apply, declare, report, services, shared, upsert};
use crate::hub::{ClientId, ClientSink, Focus, Hub};
use crate::store::{PushSubscriptionRow, Store};

/// One recorded push: the device, the payload's `state`, and whether it was urgent.
type Sent = (String, String, bool);

/// Records every push, and its whole payload.
#[derive(Default)]
struct Recorder(Mutex<Vec<Sent>>, Mutex<Vec<serde_json::Value>>);

impl PushSender for Recorder {
    fn send<'a>(
        &'a self,
        sub: &'a PushSubscriptionRow,
        payload: &'a [u8],
        urgent: bool,
    ) -> BoxFuture<'a, PushOutcome> {
        let payload: serde_json::Value = serde_json::from_slice(payload).unwrap();
        let state = payload["state"].as_str().unwrap().to_owned();
        self.0
            .lock()
            .unwrap()
            .push((sub.device_id.to_string(), state, urgent));
        self.1.lock().unwrap().push(payload);
        Box::pin(async { PushOutcome::Delivered })
    }
}

impl Recorder {
    fn sent(&self) -> Vec<Sent> {
        self.0.lock().unwrap().clone()
    }

    fn payloads(&self) -> Vec<serde_json::Value> {
        self.1.lock().unwrap().clone()
    }

    fn devices(&self) -> Vec<String> {
        let mut devices: Vec<_> = self.sent().into_iter().map(|(d, _, _)| d).collect();
        devices.sort();
        devices
    }
}

/// A hub with Web Push to `phone` and `laptop`, on a store that outlives it (a restart starts
/// another hub on the same store).
struct Setup {
    store: Store,
    push: Arc<Recorder>,
    hub: Arc<Hub>,
    /// Keeps the clients' outbound queues open.
    queues: Vec<mpsc::Receiver<String>>,
}

impl Setup {
    fn new() -> Self {
        let store = Store::open_in_memory().unwrap();
        let push = Arc::new(Recorder::default());
        let hub = start_hub(&store, &push);
        let repo = hub.repo();
        for (n, device) in ["phone", "laptop"].into_iter().enumerate() {
            let device = DeviceId::new(device);
            repo.devices().register(&device, device.as_str()).unwrap();
            let sub = PushSubscriptionRow {
                device_id: device,
                endpoint: format!("https://push.example.com/send/{n}"),
                p256dh: "BPubKey".into(),
                auth: "AuthSecret".into(),
            };
            assert!(repo.push().set(&sub).unwrap());
        }
        Self {
            store,
            push,
            hub,
            queues: Vec::new(),
        }
    }

    /// Stops the hub and starts a new one on the same store, as a controller restart does: the
    /// agent daemon's sessions arrive again as first observations.
    async fn restart(&mut self) {
        self.hub.fleet.shutdown().await;
        self.hub.shutdown();
        self.hub = start_hub(&self.store, &self.push);
        self.queues.clear();
    }

    fn set_prefs(&self, p: NotificationsSetPreferencesParams) {
        prefs::set(&self.hub.repo().prefs(), &p).unwrap();
    }

    /// The agent's daemon reports a session's summary.
    fn upsert(&mut self, session: &SessionSummary) {
        upsert(&self.hub, session);
    }

    /// A UI connection from `device`, visible and showing no session.
    fn connect(&mut self, device: &str) -> ClientId {
        let (tx, rx) = mpsc::channel(64);
        let (close, _) = watch::channel(None);
        self.queues.push(rx);
        let client = self.hub.add_client(ClientSink::new(tx, close), None);
        self.focus(client, device, true, None);
        client
    }

    fn focus(&self, client: ClientId, device: &str, visible: bool, session: Option<SessionId>) {
        let focus = Focus {
            device_id: DeviceId::new(device),
            session_id: session,
            visible,
        };
        self.hub.set_focus(client, focus);
    }
}

fn start_hub(store: &Store, push: &Arc<Recorder>) -> Arc<Hub> {
    let push = PushConfig {
        vapid_public_key: "BTest".into(),
        sender: push.clone(),
    };
    admin_hub(services(store.clone(), Tuning::default(), Some(push)))
}

/// Lets the paused clock run `secs` seconds; every task gets to run first.
async fn pass(secs: u64) {
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

/// Lets every task run without moving the clock meaningfully.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// A session waiting for approval `id`.
fn asking(id: &str) -> SessionSummary {
    let mut session = summary();
    session.requests = vec![request(id, true)];
    session
}

fn answered(mut session: SessionSummary) -> SessionSummary {
    for r in &mut session.requests {
        r.state = RequestState::Answered;
    }
    session
}

#[tokio::test(start_paused = true)]
async fn with_nobody_active_a_push_waits_the_delay() {
    let mut s = Setup::new();
    s.upsert(&summary());
    s.upsert(&asking("r1"));
    pass(29).await;
    assert!(s.push.sent().is_empty(), "not before the delay");
    pass(2).await;
    assert_eq!(s.push.devices(), ["laptop", "phone"]);
    assert!(
        s.push
            .sent()
            .iter()
            .all(|(_, state, urgent)| state == "approval" && *urgent)
    );
}

#[tokio::test(start_paused = true)]
async fn without_a_delay_a_push_goes_at_once() {
    let mut s = Setup::new();
    s.set_prefs(NotificationsSetPreferencesParams {
        delay_s: Some(0),
        ..prefs_unchanged()
    });
    s.upsert(&summary());
    s.upsert(&asking("r1"));
    settle().await;
    assert_eq!(s.push.devices(), ["laptop", "phone"]);
}

#[tokio::test(start_paused = true)]
async fn an_answer_within_the_delay_cancels_the_push() {
    let mut s = Setup::new();
    s.upsert(&summary());
    s.upsert(&asking("r1"));
    pass(10).await;
    s.upsert(&answered(asking("r1")));
    pass(60).await;
    assert!(s.push.sent().is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_active_device_holds_pushes_to_every_device_until_it_goes_idle() {
    let mut s = Setup::new();
    let laptop = s.connect("laptop");
    s.hub.record_input(laptop);
    s.upsert(&summary());
    s.upsert(&asking("r1"));
    pass(100).await;
    assert!(
        s.push.sent().is_empty(),
        "the active laptop shows it in-app"
    );
    // Input keeps the laptop active: the idle window (2 min) starts again.
    s.hub.record_input(laptop);
    pass(119).await;
    assert!(s.push.sent().is_empty());
    // Walked away with the approval unanswered: pushed then, urgent, to every device.
    pass(2).await;
    assert_eq!(s.push.devices(), ["laptop", "phone"]);
    assert!(s.push.sent().iter().all(|(_, _, urgent)| *urgent));
    pass(600).await;
    assert_eq!(s.push.sent().len(), 2, "once");
}

#[tokio::test(start_paused = true)]
async fn an_approval_answered_while_held_is_never_pushed() {
    let mut s = Setup::new();
    let laptop = s.connect("laptop");
    s.hub.record_input(laptop);
    s.upsert(&summary());
    s.upsert(&asking("r1"));
    pass(60).await;
    s.upsert(&answered(asking("r1")));
    pass(600).await;
    assert!(s.push.sent().is_empty());
}

#[tokio::test(start_paused = true)]
async fn hiding_or_disconnecting_the_active_client_releases_held_pushes() {
    let mut s = Setup::new();
    let laptop = s.connect("laptop");
    s.hub.record_input(laptop);
    s.upsert(&summary());
    s.upsert(&asking("r1"));
    pass(40).await;
    assert!(s.push.sent().is_empty());
    // The tab is hidden: presence ends at once.
    s.focus(laptop, "laptop", false, None);
    settle().await;
    assert_eq!(s.push.devices(), ["laptop", "phone"]);

    // Back and active; a second approval is held until the connection drops.
    s.focus(laptop, "laptop", true, None);
    s.hub.record_input(laptop);
    s.upsert(&asking("r2"));
    pass(40).await;
    assert_eq!(s.push.sent().len(), 2);
    s.hub.remove_client(laptop);
    settle().await;
    assert_eq!(s.push.sent().len(), 4);
}

#[tokio::test(start_paused = true)]
async fn a_visible_idle_client_is_not_active_and_skips_only_its_session() {
    let mut s = Setup::new();
    let laptop = s.connect("laptop");
    let session = asking("r1");
    // Showing the session, but no input: not active.
    s.focus(laptop, "laptop", true, Some(session.id));
    s.upsert(&summary());
    s.upsert(&session);
    pass(31).await;
    assert_eq!(s.push.devices(), ["phone"], "the laptop shows it");
}

#[tokio::test(start_paused = true)]
async fn holding_can_be_turned_off() {
    let mut s = Setup::new();
    s.set_prefs(NotificationsSetPreferencesParams {
        hold_while_active: Some(false),
        ..prefs_unchanged()
    });
    let laptop = s.connect("laptop");
    s.hub.record_input(laptop);
    s.upsert(&summary());
    s.upsert(&asking("r1"));
    pass(31).await;
    assert_eq!(s.push.devices(), ["laptop", "phone"]);
}

#[tokio::test(start_paused = true)]
async fn a_restart_during_the_delay_still_pushes_a_pending_request() {
    let mut s = Setup::new();
    s.upsert(&summary());
    s.upsert(&asking("r1"));
    pass(20).await;
    s.restart().await;
    // The agent daemon's sessions arrive again after the restart.
    s.upsert(&asking("r1"));
    pass(29).await;
    assert!(s.push.sent().is_empty());
    pass(2).await;
    assert_eq!(s.push.devices(), ["laptop", "phone"]);
}

#[tokio::test(start_paused = true)]
async fn dedup_holds_across_hold_release_and_restart() {
    let mut s = Setup::new();
    s.upsert(&summary());
    s.upsert(&asking("r1"));
    pass(31).await;
    assert_eq!(s.push.sent().len(), 2);
    // After a restart the still pending approval is raised again and held while the laptop is
    // active; released when it hides, it is not sent twice.
    s.restart().await;
    let laptop = s.connect("laptop");
    s.hub.record_input(laptop);
    s.upsert(&asking("r1"));
    pass(60).await;
    s.focus(laptop, "laptop", false, None);
    pass(600).await;
    assert_eq!(s.push.sent().len(), 2);
}

/// Preference params that change nothing.
fn prefs_unchanged() -> NotificationsSetPreferencesParams {
    NotificationsSetPreferencesParams {
        attention: None,
        questions: None,
        turn_end: None,
        agent_notices: None,
        hold_while_active: None,
        delay_s: None,
        idle_s: None,
    }
}

/// A push carries the session's name and the attention kind, never the notice's text.
#[tokio::test(start_paused = true)]
async fn a_push_carries_the_session_name_and_no_text() {
    let mut s = Setup::new();
    s.set_prefs(NotificationsSetPreferencesParams {
        delay_s: Some(0),
        ..prefs_unchanged()
    });
    let mut idle = summary();
    idle.id = "01HZY3K6W8Q9X2V4N7B5C1D3E7".parse().unwrap();
    idle.name = Some("Tomatoes".into());
    let mut waiting = idle.clone();
    waiting.requests = vec![request("r1", true)];
    s.upsert(&idle);
    s.upsert(&waiting);
    settle().await;
    let payloads = s.push.payloads();
    assert_eq!(payloads.len(), 2, "two devices");
    for payload in &payloads {
        assert_eq!(
            *payload,
            serde_json::json!({
                "session_id": "01HZY3K6W8Q9X2V4N7B5C1D3E7", "name": "Tomatoes",
                "agent": null, "state": "approval", "url": "#/s/01HZY3K6W8Q9X2V4N7B5C1D3E7",
            })
        );
    }

    let mut noticed = idle;
    noticed.notices = vec![notice("n1", NoticeLevel::Error)];
    s.upsert(&noticed);
    settle().await;
    let payloads = s.push.payloads();
    assert_eq!(payloads.len(), 4);
    for payload in &payloads[2..] {
        assert_eq!(payload["state"], "notice");
        assert!(!payload.to_string().contains("backup"), "{payload}");
    }
}

/// With two agents, a push names the session's agent.
#[tokio::test(start_paused = true)]
async fn with_two_agents_a_push_names_the_agent() {
    let s = Setup::new();
    s.set_prefs(NotificationsSetPreferencesParams {
        delay_s: Some(0),
        ..prefs_unchanged()
    });
    report(&s.hub, "agent-alpha", &summary());
    let mut beta = summary();
    beta.id = SessionId::generate();
    report(&s.hub, "agent-beta", &beta);
    beta.requests = vec![request("b1", true)];
    report(&s.hub, "agent-beta", &beta);
    settle().await;
    let agents: Vec<_> = s
        .push
        .payloads()
        .iter()
        .map(|p| p["agent"].clone())
        .collect();
    assert_eq!(agents, ["agent-beta", "agent-beta"], "both devices");
}

/// A session with these open agent notices.
fn noticed(notices: &[(&str, NoticeLevel)]) -> SessionSummary {
    let mut session = summary();
    session.notices = notices
        .iter()
        .map(|(id, level)| notice(id, *level))
        .collect();
    session
}

/// A warning or an error pushes like an approval (delay, presence hold, dedup across a
/// restart), but not urgently, and never carries the notice's text.
#[tokio::test(start_paused = true)]
async fn agent_notices_push_after_the_delay_and_while_nobody_is_active() {
    let mut s = Setup::new();
    let laptop = s.connect("laptop");
    s.hub.record_input(laptop);
    s.upsert(&summary());
    s.upsert(&noticed(&[("n1", NoticeLevel::Warning)]));
    pass(100).await;
    assert!(s.push.sent().is_empty(), "held while the laptop is active");
    s.focus(laptop, "laptop", false, None);
    settle().await;
    assert_eq!(s.push.devices(), ["laptop", "phone"]);
    assert!(
        s.push
            .sent()
            .iter()
            .all(|(_, state, urgent)| state == "notice" && !*urgent)
    );
    assert!(
        s.push
            .payloads()
            .iter()
            .all(|p| !p.to_string().contains("failed unit"))
    );
    // Still open after a restart: raised again, never sent twice.
    s.restart().await;
    s.upsert(&noticed(&[("n1", NoticeLevel::Warning)]));
    pass(600).await;
    assert_eq!(s.push.sent().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_notice_dismissed_within_the_delay_is_never_pushed() {
    let mut s = Setup::new();
    s.upsert(&summary());
    s.upsert(&noticed(&[("n1", NoticeLevel::Error)]));
    pass(10).await;
    s.upsert(&summary());
    pass(600).await;
    assert!(s.push.sent().is_empty());
}

/// Info never pushes; the preference picks warnings and errors (the default), errors only, or
/// none.
#[tokio::test(start_paused = true)]
async fn the_agent_notices_preference_picks_the_levels_that_push() {
    use controlroom_protocol::ui::NoticePush;

    let mut s = Setup::new();
    s.set_prefs(NotificationsSetPreferencesParams {
        delay_s: Some(0),
        ..prefs_unchanged()
    });
    s.upsert(&summary());
    s.upsert(&noticed(&[("i1", NoticeLevel::Info)]));
    settle().await;
    assert!(s.push.sent().is_empty(), "info never pushes");

    s.set_prefs(NotificationsSetPreferencesParams {
        agent_notices: Some(NoticePush::Error),
        ..prefs_unchanged()
    });
    s.upsert(&noticed(&[("w1", NoticeLevel::Warning)]));
    settle().await;
    assert!(s.push.sent().is_empty(), "errors only");
    s.upsert(&noticed(&[
        ("w1", NoticeLevel::Warning),
        ("e1", NoticeLevel::Error),
    ]));
    settle().await;
    assert_eq!(s.push.devices(), ["laptop", "phone"]);

    s.set_prefs(NotificationsSetPreferencesParams {
        agent_notices: Some(NoticePush::Off),
        ..prefs_unchanged()
    });
    s.upsert(&noticed(&[("e2", NoticeLevel::Error)]));
    settle().await;
    assert_eq!(s.push.sent().len(), 2, "off");
    assert_eq!(
        prefs::load(&s.hub.repo().prefs()).unwrap().agent_notices,
        NoticePush::Off
    );
    assert!(
        prefs::check(&NotificationsSetPreferencesParams {
            agent_notices: Some(NoticePush::Unknown),
            ..prefs_unchanged()
        })
        .is_err()
    );
}

#[tokio::test(start_paused = true)]
async fn one_agent_cant_flood_the_phone() {
    let s = Setup::new();
    s.set_prefs(NotificationsSetPreferencesParams {
        delay_s: Some(0),
        ..prefs_unchanged()
    });
    let burst = Tuning::default().push_rate.burst as usize;
    // Agent alpha asks for approvals in more sessions than its push rate allows at once.
    for n in 0..burst * 2 {
        let mut session = summary();
        session.id = SessionId::generate();
        report(&s.hub, "agent-alpha", &session);
        session.requests = vec![request(&format!("r{n}"), true)];
        report(&s.hub, "agent-alpha", &session);
    }
    let mut quiet = summary();
    quiet.id = SessionId::generate();
    report(&s.hub, "agent-beta", &quiet);
    quiet.requests = vec![request("b1", true)];
    report(&s.hub, "agent-beta", &quiet);
    settle().await;
    let names: Vec<String> = s
        .push
        .payloads()
        .iter()
        .map(|p| p["session_id"].as_str().unwrap().to_owned())
        .collect();
    let to_beta = names.iter().filter(|n| **n == quiet.id.to_string()).count();
    assert_eq!(to_beta, 2, "the other agent's push reaches both devices");
    assert_eq!(
        names.len(),
        burst * 2 + 2,
        "alpha: its burst, to both devices"
    );
    // An hour later alpha may push again.
    pass(3600).await;
    let mut late = summary();
    late.id = SessionId::generate();
    report(&s.hub, "agent-alpha", &late);
    late.requests = vec![request("late", true)];
    report(&s.hub, "agent-alpha", &late);
    settle().await;
    assert_eq!(s.push.payloads().len(), burst * 2 + 4);
}

/// An agent newly shared with the user (a manifest change, a new group): its sessions are a first
/// sight, and what they already had pushes nothing; what changes after it does.
#[tokio::test(start_paused = true)]
async fn an_agent_newly_shared_pushes_only_what_changes_after() {
    let s = Setup::new();
    let fleet = s.hub.fleet.clone();
    declare(&fleet, vec![shared("agent-alpha", &["alice"], &[])]);
    let waiting = noticed(&[("e1", NoticeLevel::Error)]);
    apply(&fleet, "agent-alpha", &waiting);
    apply(&fleet, "agent-alpha", &asking("r1"));
    pass(31).await;
    assert!(s.push.sent().is_empty(), "not an agent of the user");
    declare(&fleet, vec![shared("agent-alpha", &["alice", "root"], &[])]);
    assert!(
        s.hub.session(summary().id).is_some(),
        "the user sees it now"
    );
    pass(31).await;
    assert!(s.push.sent().is_empty(), "a first sight pushes nothing");
    apply(&fleet, "agent-alpha", &asking("r2"));
    pass(31).await;
    assert_eq!(s.push.devices(), ["laptop", "phone"]);
}

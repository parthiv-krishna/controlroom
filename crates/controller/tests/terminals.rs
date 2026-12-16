//! Terminals through the controller against fake agent daemons: `terminal.*` on the named
//! agent, streams routed only through the terminal's own agent (never another's, whatever its
//! guest lists), typing, resizes, a reattach with replay after the link drops, the end of a
//! terminal (closed, exited, or its agent stopped), bounded buffers toward a browser that falls
//! behind, a guest that stops reading (it holds back the input only, and a logout still ends
//! the stream), the stream cap under concurrent opens, and a logout closing a stream.
#![cfg(unix)]

mod support;

use std::path::Path;
use std::time::Duration;

use controlroom_controller::test_support::{
    FakeAgentd, FakeSystemctl, TIMEOUT, UiDriver, wait_until, write_manifest,
};
use controlroom_controller::{
    CloseReason, Controller, Identity, TerminalFrame, TerminalInput, TerminalOutput, Tuning,
};
use controlroom_protocol::agentd::Terminal;
use controlroom_protocol::ids::{AgentId, RemotePath, TerminalId, UnixMillis};
use controlroom_protocol::terminal::TerminalEvent;
use controlroom_protocol::{ErrorData, RpcError};
use serde_json::{Value, json};
use support::{config, ui};

const ALPHA: &str = "agent-alpha";
const BETA: &str = "agent-beta";

/// A controller on `agents` (and `systemctl`, if given), with fast looks at the agents.
fn start(dir: &Path, agents: &[&FakeAgentd], systemctl: Option<&FakeSystemctl>) -> Controller {
    let manifest = dir.join("agents.json");
    write_manifest(&manifest, agents);
    let mut config = config(&dir.join("controller.sqlite"), None);
    config.agents_manifest = Some(manifest);
    config.systemctl = systemctl.map(FakeSystemctl::program);
    config.tuning = Tuning {
        agent_poll: Duration::from_millis(50),
        ..support::tuning()
    };
    Controller::start(config).unwrap()
}

async fn wait_running(ui: &mut UiDriver, agent: &str) {
    ui.wait(&format!("{agent} running"), |m| {
        m.agent_state(agent) == "running"
    })
    .await;
}

/// A browser's stream: its input, and its output with what arrived so far.
struct Browser {
    input: TerminalInput,
    output: TerminalOutput,
    text: Vec<u8>,
    events: Vec<TerminalEvent>,
}

async fn attach(controller: &Controller, agent: &str, id: TerminalId) -> Result<Browser, RpcError> {
    let principal = controller.resolve(&Identity::DevToken).unwrap();
    let stream = controller
        .open_trusted_terminal(principal, AgentId::new(agent), id)
        .await?;
    let (input, output) = stream.split();
    Ok(Browser {
        input,
        output,
        text: Vec::new(),
        events: Vec::new(),
    })
}

impl Browser {
    /// Reads frames until `done` holds for what arrived; `false` if the stream ended first.
    async fn read_until(&mut self, what: &str, done: impl Fn(&Browser) -> bool) -> bool {
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        while !done(self) {
            let frame = tokio::time::timeout_at(deadline, self.output.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
            match frame {
                Some(TerminalFrame::Output(bytes)) => {
                    assert!(bytes.len() <= 64 * 1024, "a frame of {} bytes", bytes.len());
                    self.text.extend(bytes);
                }
                Some(TerminalFrame::Event(event)) => {
                    if event == (TerminalEvent::Attached { reset: true }) {
                        self.text.clear();
                    }
                    self.events.push(event);
                }
                None => return false,
            }
        }
        true
    }

    async fn wait_text(&mut self, needle: &str) {
        let found = self
            .read_until(needle, |b| {
                String::from_utf8_lossy(&b.text).contains(needle)
            })
            .await;
        assert!(found, "the stream ended before {needle:?}");
    }

    /// Reads until the stream ends; returns its last event.
    async fn ended(&mut self) -> TerminalEvent {
        assert!(!self.read_until("the end", |_| false).await);
        self.events.last().cloned().expect("an event")
    }
}

fn terminal_id(value: &Value) -> TerminalId {
    value["id"].as_str().unwrap().parse().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_terminal_streams_through_its_own_agent_only() {
    let (alpha, beta) = (
        FakeAgentd::named(ALPHA).await,
        FakeAgentd::named(BETA).await,
    );
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha, &beta], None);
    let mut laptop = ui(&controller, "laptop").await;
    wait_running(&mut laptop, ALPHA).await;
    wait_running(&mut laptop, BETA).await;

    let terminal = laptop
        .ok(
            "terminal.open",
            json!({"agent": ALPHA, "cwd": "~/work/fix-01hzy000", "name": "fix"}),
        )
        .await;
    assert_eq!(
        alpha.calls("terminal.open"),
        [json!({"cwd": "~/work/fix-01hzy000", "name": "fix"})],
        "the agent is the controller's business"
    );
    let id = terminal_id(&terminal);
    let listed = laptop.ok("terminal.list", json!({"agent": ALPHA})).await;
    assert_eq!(listed["terminals"], json!([terminal]));
    assert_eq!(
        laptop.ok("terminal.list", json!({"agent": BETA})).await["terminals"],
        json!([])
    );

    let mut browser = attach(&controller, ALPHA, id).await.unwrap();
    assert!(
        browser
            .read_until("attached", |b| !b.events.is_empty())
            .await
    );
    assert_eq!(browser.events, [TerminalEvent::Attached { reset: true }]);
    browser.input.send(b"ls\r".to_vec()).await.unwrap();
    browser.wait_text("ls\r").await;
    browser.input.resize(100, 33).await.unwrap();
    let fake = alpha.terminals();
    wait_until("the resize", || fake.resizes(id) == [(100, 33)]).await;
    assert_eq!(fake.typed(id), b"ls\r");

    // Never through another agent: not beta's route, not even once beta's guest lists the id.
    let refused = attach(&controller, BETA, id).await.err().expect("refused");
    assert!(matches!(refused.data, Some(ErrorData::NotFound { .. })));
    beta.terminals().add(Terminal {
        id,
        name: "fix".into(),
        cwd: RemotePath::new("~"),
        created_at: UnixMillis(1),
    });
    assert_eq!(
        laptop.ok("terminal.list", json!({"agent": BETA})).await["terminals"],
        json!([])
    );
    let refused = attach(&controller, BETA, id).await.err().expect("refused");
    assert!(matches!(refused.data, Some(ErrorData::NotFound { .. })));
    laptop
        .err(
            "terminal.close",
            json!({"agent": BETA, "id": id}),
            "not_found",
        )
        .await;
    assert!(beta.calls("terminal.close").is_empty());

    // The link drops while the agent runs: detached, then attached again with the replay.
    fake.cut(id);
    browser
        .read_until("detached", |b| {
            b.events
                .iter()
                .any(|e| matches!(e, TerminalEvent::Detached { .. }))
        })
        .await;
    browser
        .read_until("attached again", |b| {
            b.events.last() == Some(&TerminalEvent::Attached { reset: true })
                && String::from_utf8_lossy(&b.text).contains("ls\r")
        })
        .await;

    // Closed: the stream ends, and the agent has no terminal left.
    laptop
        .ok("terminal.close", json!({"agent": ALPHA, "id": id}))
        .await;
    assert_eq!(
        browser.ended().await,
        TerminalEvent::Ended {
            reason: "the shell ended by signal 1".into()
        }
    );
    assert_eq!(
        laptop.ok("terminal.list", json!({"agent": ALPHA})).await["terminals"],
        json!([])
    );
    let refused = attach(&controller, ALPHA, id).await.err().expect("gone");
    assert!(matches!(refused.data, Some(ErrorData::NotFound { .. })));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_terminal_ends_with_its_shell_or_its_agent() {
    let alpha = FakeAgentd::named(ALPHA).await;
    let systemctl = FakeSystemctl::new();
    systemctl.set("microvm@agent-alpha.service", "active");
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha], Some(&systemctl));
    let mut laptop = ui(&controller, "laptop").await;
    wait_running(&mut laptop, ALPHA).await;
    let fake = alpha.terminals();

    let exiting = terminal_id(&laptop.ok("terminal.open", json!({"agent": ALPHA})).await);
    let mut browser = attach(&controller, ALPHA, exiting).await.unwrap();
    wait_until("attached", || fake.attached(exiting) == 1).await;
    fake.print(exiting, b"bye\r\n");
    browser.wait_text("bye").await;
    fake.exit(exiting, 3);
    assert_eq!(
        browser.ended().await,
        TerminalEvent::Ended {
            reason: "the shell exited with code 3".into()
        }
    );

    // A terminal dies with its VM: once the agent is stopped its stream ends and it has none.
    let kept = terminal_id(&laptop.ok("terminal.open", json!({"agent": ALPHA})).await);
    let mut browser = attach(&controller, ALPHA, kept).await.unwrap();
    wait_until("attached", || fake.attached(kept) == 1).await;
    laptop.ok("agent.stop", json!({"agent": ALPHA})).await;
    alpha.set_down(true);
    fake.cut(kept);
    assert_eq!(
        browser.ended().await,
        TerminalEvent::Ended {
            reason: "agent-alpha stopped".into()
        }
    );
    assert_eq!(
        laptop.ok("terminal.list", json!({"agent": ALPHA})).await["terminals"],
        json!([])
    );
    let refused = attach(&controller, ALPHA, kept).await.err().expect("gone");
    assert!(matches!(refused.data, Some(ErrorData::NotFound { .. })));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_browser_that_falls_behind_holds_back_its_own_stream() {
    let alpha = FakeAgentd::named(ALPHA).await;
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha], None);
    let mut laptop = ui(&controller, "laptop").await;
    wait_running(&mut laptop, ALPHA).await;
    let fake = alpha.terminals();
    let id = terminal_id(&laptop.ok("terminal.open", json!({"agent": ALPHA})).await);
    let mut browser = attach(&controller, ALPHA, id).await.unwrap();
    wait_until("attached", || fake.attached(id) == 1).await;

    // 32 MiB while the browser reads nothing: the controller takes only what its bounded queue
    // holds, and the rest waits at the agent's end of the link.
    const CHUNK: usize = 64 * 1024;
    const CHUNKS: usize = 512;
    for _ in 0..CHUNKS {
        fake.print(id, &[b'x'; CHUNK]);
    }
    wait_until("the agent's writes to stall", || {
        fake.written() > 1 << 20 && fake.queued() > 64
    })
    .await;
    assert!(
        fake.written() < 8 << 20,
        "the controller took {} bytes ahead of the browser",
        fake.written()
    );
    // Once the browser reads, everything arrives, in frames of at most 64 KiB.
    let total = CHUNK * CHUNKS;
    assert!(
        browser
            .read_until("the flood", |b| b.text.len() >= total)
            .await
    );
    assert_eq!(browser.text.len(), total);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_logout_closes_its_terminal_streams() {
    let alpha = FakeAgentd::named(ALPHA).await;
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha], None);
    let mut laptop = ui(&controller, "laptop").await;
    wait_running(&mut laptop, ALPHA).await;
    let id = terminal_id(&laptop.ok("terminal.open", json!({"agent": ALPHA})).await);

    let principal = controller.resolve(&Identity::DevToken).unwrap();
    let login = controller.create_login(&principal, None).unwrap();
    let auth = controller.authenticate(&login.token).unwrap();
    let stream = controller
        .open_terminal(&auth, AgentId::new(ALPHA), id)
        .await
        .unwrap();
    let (_input, mut output) = stream.split();
    controller.logout(&auth).unwrap();
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while tokio::time::timeout_at(deadline, output.recv())
        .await
        .expect("closed in time")
        .is_some()
    {}
    assert_eq!(output.close_reason(), Some(CloseReason::Unauthenticated));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guest_that_stops_reading_holds_back_only_the_input() {
    let alpha = FakeAgentd::named(ALPHA).await;
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha], None);
    let mut laptop = ui(&controller, "laptop").await;
    wait_running(&mut laptop, ALPHA).await;
    let fake = alpha.terminals();
    let id = terminal_id(&laptop.ok("terminal.open", json!({"agent": ALPHA})).await);
    fake.stop_reading();

    let principal = controller.resolve(&Identity::DevToken).unwrap();
    let login = controller.create_login(&principal, None).unwrap();
    let auth = controller.authenticate(&login.token).unwrap();
    let stream = controller
        .open_terminal(&auth, AgentId::new(ALPHA), id)
        .await
        .unwrap();
    let (input, mut output) = stream.split();
    wait_until("attached", || fake.attached(id) == 1).await;

    // A large paste the agent never takes: typing waits once the queues toward it are full.
    let paste = vec![b'x'; 1 << 20];
    let mut typing = Box::pin(input.send(paste.clone()));
    let mut pastes = 0;
    while tokio::time::timeout(Duration::from_millis(200), &mut typing)
        .await
        .is_ok()
    {
        pastes += 1;
        assert!(pastes < 256, "the controller took {pastes} MiB of input");
        typing = Box::pin(input.send(paste.clone()));
    }

    // The output still flows meanwhile.
    fake.print(id, b"still here");
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !String::from_utf8_lossy(&seen).contains("still here") {
        match tokio::time::timeout_at(deadline, output.recv())
            .await
            .expect("the output while the input waits")
        {
            Some(TerminalFrame::Output(bytes)) => seen.extend(bytes),
            Some(TerminalFrame::Event(_)) => {}
            None => panic!("the stream ended"),
        }
    }

    // A logout ends the waiting input and the stream, and frees its slot.
    controller.logout(&auth).unwrap();
    // Ok or Err: the agent may have taken it just before the logout.
    let _ = tokio::time::timeout(TIMEOUT, typing)
        .await
        .expect("the waiting input ends");
    assert!(input.send(b"late".to_vec()).await.is_err());
    while tokio::time::timeout_at(deadline, output.recv())
        .await
        .expect("closed in time")
        .is_some()
    {}
    assert_eq!(output.close_reason(), Some(CloseReason::Unauthenticated));
    wait_until("the stream to be forgotten", || {
        controller.terminal_streams(&principal.owner) == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_opens_hold_at_most_the_stream_cap() {
    /// The hub's cap on terminal streams.
    const MAX_STREAMS: usize = 32;
    let alpha = FakeAgentd::named(ALPHA).await;
    let dir = tempfile::tempdir().unwrap();
    let controller = start(dir.path(), &[&alpha], None);
    let mut laptop = ui(&controller, "laptop").await;
    wait_running(&mut laptop, ALPHA).await;
    // A terminal the controller doesn't know yet: every open asks the agent for its list first.
    let id = TerminalId::generate();
    alpha.terminals().add(Terminal {
        id,
        name: "work".into(),
        cwd: RemotePath::new("~"),
        created_at: UnixMillis(1),
    });

    let principal = controller.resolve(&Identity::DevToken).unwrap();
    let opens = (0..MAX_STREAMS + 8)
        .map(|_| controller.open_trusted_terminal(principal.clone(), AgentId::new(ALPHA), id));
    let streams = futures::future::join_all(opens).await;
    let busy = streams
        .iter()
        .filter(|s| matches!(s, Err(e) if e.data == Some(ErrorData::Busy)))
        .count();
    assert_eq!(busy, 8);
    assert_eq!(streams.iter().filter(|s| s.is_ok()).count(), MAX_STREAMS);
    assert_eq!(controller.terminal_streams(&principal.owner), MAX_STREAMS);
    drop(streams);
    wait_until("the streams to be forgotten", || {
        controller.terminal_streams(&principal.owner) == 0
    })
    .await;
}

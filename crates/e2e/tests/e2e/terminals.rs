//! A terminal through the UI with the real agent daemon: opened in a session's working
//! directory, typed into and resized, replayed after a reattach and after an agent daemon
//! restart, and closed.

use controlroom_controller::test_support::TIMEOUT;
use controlroom_controller::{Identity, TerminalFrame, TerminalInput, TerminalOutput};
use controlroom_e2e::world::{AGENT, World};
use controlroom_protocol::ids::{AgentId, TerminalId};
use controlroom_protocol::terminal::TerminalEvent;
use serde_json::json;

/// A browser's terminal stream and what it shows.
struct Screen {
    input: TerminalInput,
    output: TerminalOutput,
    text: String,
}

impl Screen {
    async fn open(world: &World, id: TerminalId) -> Self {
        let principal = world.controller.resolve(&Identity::DevToken).unwrap();
        let (input, output) = world
            .controller
            .open_trusted_terminal(principal, AgentId::new(AGENT), id)
            .await
            .unwrap()
            .split();
        Self {
            input,
            output,
            text: String::new(),
        }
    }

    /// Reads until the screen shows `needle`; `None` if the stream ended first (with its
    /// reason).
    async fn until(&mut self, needle: &str) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        while !self.text.contains(needle) {
            let frame = tokio::time::timeout_at(deadline, self.output.recv())
                .await
                .unwrap_or_else(|_| panic!("no {needle:?} in {:?}", self.text));
            match frame {
                Some(TerminalFrame::Output(bytes)) => {
                    self.text.push_str(&String::from_utf8_lossy(&bytes));
                }
                Some(TerminalFrame::Event(TerminalEvent::Attached { reset: true })) => {
                    self.text.clear();
                }
                Some(TerminalFrame::Event(TerminalEvent::Ended { reason })) => return Err(reason),
                Some(TerminalFrame::Event(_)) => {}
                None => return Err("closed".into()),
            }
        }
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_terminal_in_a_sessions_directory_survives_reattaches_and_closes() {
    let mut world = World::start().await;
    let session = world.create_session(json!({"name": "triage"})).await;
    let workdir = world.session(&session)["workdir"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(workdir.starts_with("~/work/triage-"), "{workdir}");
    let terminal = world
        .ui
        .ok("terminal.open", json!({"agent": AGENT, "cwd": workdir}))
        .await;
    assert_eq!(terminal["name"], workdir.rsplit('/').next().unwrap());
    let id: TerminalId = terminal["id"].as_str().unwrap().parse().unwrap();

    let mut screen = Screen::open(&world, id).await;
    screen.input.resize(90, 30).await.unwrap();
    screen
        .input
        .send(b"echo term-$((6*7)); pwd; stty size\r".to_vec())
        .await
        .unwrap();
    let home = world.agentd.path().display().to_string();
    let dir = format!("{home}/{}", workdir.trim_start_matches("~/"));
    screen.until("term-42").await.unwrap();
    screen.until(&format!("{dir}\r\n")).await.unwrap();
    screen.until("30 90").await.unwrap();
    drop(screen);

    // Reattached: the recent output again.
    let mut again = Screen::open(&world, id).await;
    again.until("term-42").await.unwrap();
    drop(again);

    // The agent daemon restarts; the shell lives on under its supervisor.
    world.restart_agentd().await;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let listed = loop {
        // Until the controller has reconnected to the new agent daemon.
        match world
            .ui
            .call("terminal.list", json!({"agent": AGENT}))
            .await
        {
            Ok(listed) => break listed,
            Err(e) if e["data"]["kind"] == "timeout" => {
                assert!(tokio::time::Instant::now() < deadline, "{e}");
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            Err(e) => panic!("{e}"),
        }
    };
    assert_eq!(listed["terminals"], json!([terminal]));
    let mut after = Screen::open(&world, id).await;
    after.until("term-42").await.unwrap();
    after
        .input
        .send(b"echo still-$((1+1))\r".to_vec())
        .await
        .unwrap();
    after.until("still-2").await.unwrap();

    world
        .ui
        .ok("terminal.close", json!({"agent": AGENT, "id": id}))
        .await;
    assert_eq!(
        after.until("never").await,
        Err("the shell ended by signal 1".to_owned())
    );
    let listed = world.ui.ok("terminal.list", json!({"agent": AGENT})).await;
    assert_eq!(listed["terminals"], json!([]));
}

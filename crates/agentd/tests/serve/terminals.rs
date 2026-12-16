//! Terminals: `terminal.open|list|close` on the API, and a terminal's stream on a connection of
//! its own (hello with the `terminal` role, `terminal.attach`, then frames): input, resize,
//! replay on reattach (also across a daemon restart), the bounded scrollback, job control, exit
//! and close (a close that can't end the terminal now leaves it open), and the role that never
//! takes the controller's place.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Instant;

use controlroom_protocol::terminal::frames::{
    Decoder, Frame as _, FromAgentd, TerminalExit, ToAgentd,
};
use serde_json::{Value, json};

use crate::harness::{Env, TIMEOUT, hello_params, texts, wait_until};

#[derive(Default)]
struct Screen {
    /// Output since the last reset.
    text: Vec<u8>,
    resets: usize,
    exit: Option<TerminalExit>,
    closed: bool,
}

/// One attached terminal: a raw connection speaking frames after `terminal.attach`.
struct Term {
    stream: UnixStream,
    screen: Arc<(Mutex<Screen>, Condvar)>,
}

/// Connects a terminal stream to the daemon at `socket` and attaches to `id`: `Ok` once
/// attached, else the error of `hello` or `terminal.attach`.
fn try_attach(socket: &Path, id: &str) -> Result<Term, Value> {
    try_attach_paused(socket, id, None)
}

/// Like [`try_attach`]; with `paused`, the output isn't read until it fires.
fn try_attach_paused(
    socket: &Path,
    id: &str,
    paused: Option<std::sync::mpsc::Receiver<()>>,
) -> Result<Term, Value> {
    let mut stream = UnixStream::connect(socket).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut call = |id: i64, method: &str, params: Value| {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        stream.write_all(format!("{request}\n").as_bytes()).unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let response: Value = serde_json::from_str(&line).expect("a JSON response");
        match response.get("error") {
            Some(error) => Err(error.clone()),
            None => Ok(response["result"].clone()),
        }
    };
    call(1, "hello", hello_params(json!({"kind": "terminal"})))?;
    call(2, "terminal.attach", json!({"id": id}))?;
    let screen: Arc<(Mutex<Screen>, Condvar)> = Arc::default();
    let shared = screen.clone();
    std::thread::spawn(move || {
        if let Some(paused) = paused {
            let _ = paused.recv();
        }
        let mut decoder = Decoder::default();
        let mut buf = vec![0; 64 * 1024];
        loop {
            let n = reader.read(&mut buf).unwrap_or(0);
            let (lock, cond) = &*shared;
            let mut screen = lock.lock().unwrap_or_else(PoisonError::into_inner);
            if n == 0 {
                screen.closed = true;
                cond.notify_all();
                return;
            }
            decoder.push(&buf[..n]);
            while let Some(frame) = decoder.next_frame::<FromAgentd>().expect("a valid frame") {
                match frame {
                    FromAgentd::Output(bytes) => screen.text.extend(bytes),
                    FromAgentd::Reset => {
                        screen.resets += 1;
                        screen.text.clear();
                    }
                    FromAgentd::Exit(exit) => screen.exit = Some(exit),
                    FromAgentd::Unknown(kind) => panic!("unknown frame {kind:#x}"),
                }
            }
            cond.notify_all();
        }
    });
    Ok(Term { stream, screen })
}

fn attach(env: &Env, id: &str) -> Term {
    try_attach(&env.socket(), id).unwrap_or_else(|e| panic!("attaching {id}: {e}"))
}

impl Term {
    fn send(&self, frame: ToAgentd) {
        (&self.stream).write_all(&frame.encode()).unwrap();
    }

    fn type_(&self, text: &str) {
        self.send(ToAgentd::Input(text.as_bytes().to_vec()));
    }

    /// Waits until the screen holds `needle`; returns the screen's text.
    fn wait_text(&self, needle: &str) -> String {
        self.wait(&format!("{needle:?} on the terminal"), |s| {
            let text = String::from_utf8_lossy(&s.text);
            text.contains(needle).then(|| text.into_owned())
        })
    }

    /// Waits for the exit frame and the connection's end.
    fn wait_exit(&self) -> TerminalExit {
        self.wait("the exit", |s| s.exit.filter(|_| s.closed))
    }

    fn wait<T>(&self, what: &str, mut f: impl FnMut(&Screen) -> Option<T>) -> T {
        let deadline = Instant::now() + TIMEOUT;
        let (lock, cond) = &*self.screen;
        let mut screen = lock.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(v) = f(&screen) {
                return v;
            }
            let now = Instant::now();
            assert!(
                now < deadline,
                "timed out waiting for {what}; screen: {:?}",
                String::from_utf8_lossy(&screen.text)
            );
            screen = cond
                .wait_timeout(screen, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

fn terminals(env: &Env) -> Vec<Value> {
    env.client().call("terminal.list", json!({}))["terminals"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[test]
fn a_terminal_takes_input_resizes_and_replays_on_reattach() {
    let mut env = Env::with(texts(&[]));
    let work = env.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let client = env.client();
    let terminal = client.call("terminal.open", json!({"cwd": "~/work"}));
    assert_eq!(terminal["name"], "work");
    assert_eq!(terminal["cwd"], "~/work");
    let id = terminal["id"].as_str().unwrap().to_owned();
    let other = client.call("terminal.open", json!({"cwd": "~/work"}));
    assert_eq!(other["name"], "work-2", "names stay unique");
    let named = client.call("terminal.open", json!({"name": "build"}));
    assert_eq!(named["cwd"], "~");
    let listed: Vec<Value> = terminals(&env).iter().map(|t| t["id"].clone()).collect();
    assert_eq!(
        listed,
        [json!(id), other["id"].clone(), named["id"].clone()]
    );

    let term = attach(&env, &id);
    term.type_("echo term-$((6*7)); pwd\r");
    term.wait_text("term-42");
    term.wait_text(&format!("{}\r\n", work.display()));
    term.send(ToAgentd::Resize {
        cols: 100,
        rows: 33,
    });
    term.type_("stty size\r");
    term.wait_text("33 100");
    drop(term);

    // Reattached (the stream's connection is gone; the shell isn't): the recent output again.
    let again = attach(&env, &id);
    again.wait_text("33 100");
    let text = again.wait_text("term-42");
    assert_eq!(text.matches("term-42").count(), 1, "{text:?}");

    // The terminal outlives the daemon: after a restart it is listed and replays.
    drop(again);
    env.kill_daemon();
    env.start();
    let listed: Vec<Value> = terminals(&env).iter().map(|t| t["name"].clone()).collect();
    assert_eq!(listed, ["work", "work-2", "build"]);
    let after = attach(&env, &id);
    after.wait_text("term-42");
    after.type_("echo still-$((1+1))\r");
    after.wait_text("still-2");
}

#[test]
fn a_terminal_ends_with_its_shell_or_when_closed() {
    let env = Env::with(texts(&[]));
    let client = env.client();
    let exiting = client.call("terminal.open", json!({}))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let closed = client.call("terminal.open", json!({}))["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let term = attach(&env, &exiting);
    term.type_("exit 3\r");
    assert_eq!(
        term.wait_exit(),
        TerminalExit {
            code: Some(3),
            signal: None
        }
    );
    let dir = env.state().join("terminals").join(&exiting);
    wait_until("the ended terminal to be forgotten", || {
        terminals(&env).len() == 1 && !dir.exists()
    });
    let error = try_attach(&env.socket(), &exiting).err().expect("gone");
    assert_eq!(error["data"]["kind"], "not_found");
    assert_eq!(error["data"]["resource"], "terminal");

    let term = attach(&env, &closed);
    term.wait_text("$ ");
    client.call("terminal.close", json!({"id": closed}));
    assert_eq!(term.wait_exit().signal, Some(1), "SIGHUP ends the shell");
    wait_until("no terminals", || terminals(&env).is_empty());
    client.call_err("terminal.close", json!({"id": closed}), "not_found");
}

#[test]
fn the_replay_is_the_last_output_only() {
    let env = Env::with(texts(&[]));
    let client = env.client();
    let id = client.call("terminal.open", json!({}))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let term = attach(&env, &id);
    // About 1 MiB of output, then a marker.
    term.type_("i=0; while [ $i -lt 16 ]; do head -c 65536 /dev/zero | tr '\\0' x; i=$((i+1)); done; echo; echo done-$((2*2))\r");
    term.wait_text("done-4");
    drop(term);
    let replay = attach(&env, &id);
    let text = replay.wait_text("done-4");
    assert!(
        text.len() <= 320 * 1024,
        "the replay holds about the last 256 KiB, not {} bytes",
        text.len()
    );
    assert!(text.contains("xxxxxxxx"), "it ends with the latest output");
}

#[test]
fn a_terminal_stream_never_takes_the_controllers_place() {
    let env = Env::with(texts(&[]));
    let client = env.client();
    let id = client.call("terminal.open", json!({}))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let term = attach(&env, &id);
    term.wait_text("$ ");
    // The controller's connection is still the controller: another controller is refused.
    let intruder = crate::harness::Client::connect(&env.socket());
    let error = intruder
        .try_call(
            "hello",
            hello_params(
                json!({"kind": "controller", "controller_id": "01J0000000000000000000000Z"}),
            ),
        )
        .unwrap_err();
    assert_eq!(error["data"]["kind"], "controller_conflict");
    // A terminal hello later on an API connection is refused, and so is an attach there.
    let late = crate::harness::Client::connect(&env.socket());
    late.hello_debug();
    late.call_err(
        "hello",
        hello_params(json!({"kind": "terminal"})),
        "invalid_request",
    );
    late.call_err("terminal.attach", json!({"id": id}), "invalid_request");
    // A terminal connection takes nothing but terminal.attach.
    let error = try_attach_with(&env.socket(), "terminal.list").unwrap_err();
    assert_eq!(error["data"]["kind"], "invalid_request");
    // An unknown terminal is not_found.
    let error = try_attach(&env.socket(), "01J0000000000000000000000Z")
        .err()
        .unwrap();
    assert_eq!(error["data"]["kind"], "not_found");
}

/// A terminal hello followed by `method`.
fn try_attach_with(socket: &Path, method: &str) -> Result<Value, Value> {
    let mut stream = UnixStream::connect(socket).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut answer = |request: Value| {
        stream.write_all(format!("{request}\n").as_bytes()).unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };
    let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "hello",
        "params": hello_params(json!({"kind": "terminal"}))});
    answer(hello);
    let response = answer(json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": {}}));
    match response.get("error") {
        Some(error) => Err(error.clone()),
        None => Ok(response["result"].clone()),
    }
}

#[test]
fn ctrl_c_interrupts_the_foreground_job_not_the_shell() {
    let env = Env::with(texts(&[]));
    let id = env.client().call("terminal.open", json!({}))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let info: Value = serde_json::from_slice(
        &std::fs::read(
            env.state()
                .join("terminals")
                .join(&id)
                .join("supervisor.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let shell = info["child_pid"].as_u64().unwrap();
    let term = attach(&env, &id);
    term.type_("sleep 1000; echo after-$((1+1))\r");
    wait_until("sleep in the foreground", || {
        foreground(shell).as_deref() == Some("sleep")
    });
    term.type_("\x03");
    term.type_("echo alive-$((2+2))\r");
    let text = term.wait_text("alive-4");
    assert!(
        !text.contains("after-2"),
        "the shell ran on after ^C: {text:?}"
    );
}

/// The name of the terminal's foreground process group leader, from `/proc/<shell>/stat`.
fn foreground(shell: u64) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{shell}/stat")).ok()?;
    let tpgid: i32 = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(5)?
        .parse()
        .ok()?;
    let comm = std::fs::read_to_string(format!("/proc/{tpgid}/comm")).ok()?;
    Some(comm.trim().to_owned())
}

#[test]
fn a_stream_that_falls_behind_resets_to_the_recent_output() {
    let env = Env::with(texts(&[]));
    let id = env.client().call("terminal.open", json!({}))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (resume, paused) = std::sync::mpsc::channel();
    let slow = try_attach_paused(&env.socket(), &id, Some(paused)).unwrap();
    let fast = attach(&env, &id);
    // 32 MiB while the slow stream reads nothing: far more than every buffer on its way holds.
    fast.type_("head -c 33554432 /dev/zero | tr '\\0' x; echo; echo end-$((3*3))\r");
    fast.wait_text("end-9");
    resume.send(()).unwrap();
    let text = slow.wait_text("end-9");
    let resets = slow.wait("the screen", |s| Some(s.resets));
    assert!(resets >= 1, "a stream that fell behind starts over");
    assert!(text.len() < 32 << 20, "it skipped what was dropped");
}

#[test]
fn a_terminal_that_cant_be_closed_now_stays_open() {
    let env = Env::with(texts(&[]));
    let client = env.client();
    let id = client.call("terminal.open", json!({}))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let dir = env.state().join("terminals").join(&id);
    let term = attach(&env, &id);
    term.wait_text("$ ");

    // Another close holds the terminal's supervisor: this one is busy, and nothing is lost.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let socket = env.state().join("run").join(format!("{id}.sock"));
    let holder = runtime
        .block_on(controlroom_supervisor::Client::connect(&socket, true))
        .unwrap();
    client.call_err("terminal.close", json!({"id": id}), "busy");
    assert_eq!(terminals(&env).len(), 1);
    assert!(dir.exists());
    term.type_("echo open-$((2*3))\r");
    term.wait_text("open-6");

    // Once it lets go, the close goes through.
    drop(holder);
    wait_until("the close", || {
        client.try_call("terminal.close", json!({"id": id})).is_ok()
    });
    assert_eq!(term.wait_exit().signal, Some(1));
    assert!(terminals(&env).is_empty());
    assert!(!dir.exists());
}

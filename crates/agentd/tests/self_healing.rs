//! Agents never need a manual restart (spec §6.6), against real pi through the `controlroom-pi`
//! bundle under nono 0.80.0, on nono's TLS-intercepting path: the mock model is HTTPS on
//! `localhost` (a test CA, trusted through the route's `tls_ca`), and the sandbox proxy's own CA
//! lives [`CA_VALIDITY`] (`sandbox.toml` `proxy_ca_validity`, a test knob), so it expires during
//! the test as nono's 24-hour default did in production:
//!
//! - **recycling**: an idle agent is replaced before its proxy CA expires, silently, and the
//!   next prompt works past the first CA's expiry;
//! - **the regression, healed**: a run whose model request is made after the CA expired fails
//!   with "Connection error." after pi's retries (nono logs the refused handshake in
//!   `nono.log`); the agent daemon restarts the agent once and sends the prompt again, which
//!   completes;
//! - **soak**: a session survives an agent daemon restart, a restart onto another binary (a copy
//!   at another path plays a new version), its proxy CA's expiry, a killed nono and a credential
//!   change, each without a manual restart, and a schedule's wake succeeds after each.
//!
//! Needs nono 0.80.0, Landlock, pi and a test CA (`CR_TEST_TLS_DIR` with `ca.pem`,
//! `localhost.pem`, `localhost.key`), so it is `#[ignore]`d; run it with
//! `crates/agentd/scripts/acceptance-pi-nono.sh`. Every process it starts is killed at the end,
//! pass or fail. The waits for the CA to expire are on the wall clock (the expiry is nono's).

#[allow(dead_code)]
#[path = "serve/harness.rs"]
mod harness;

#[allow(dead_code)]
#[path = "serve/controller.rs"]
mod controller;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use controlroom_fixture_tool::mock_model::{Finish, MockModel, Part, Reply};
use harness::{Env, op, text};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// The sandbox proxy CA's lifetime in these tests; agents are replaced at three quarters of it.
const CA_VALIDITY: Duration = Duration::from_secs(40);

fn env_var(var: &str) -> String {
    std::env::var(var).unwrap_or_else(|_| {
        panic!("{var} is not set; run crates/agentd/scripts/acceptance-pi-nono.sh")
    })
}

/// The mock model over HTTPS: a TLS front on `127.0.0.1` (`localhost` in the certificate) for
/// the plain-HTTP mock. Dropping it stops accepting.
struct TlsFront {
    port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl TlsFront {
    async fn start(tls: &Path, backend: u16) -> TlsFront {
        let certs: Vec<CertificateDer<'static>> =
            CertificateDer::pem_file_iter(tls.join("localhost.pem"))
                .expect("localhost.pem")
                .collect::<Result<_, _>>()
                .expect("certificates");
        let key = PrivateKeyDer::from_pem_file(tls.join("localhost.key")).expect("localhost.key");
        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("TLS versions")
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .expect("the certificate");
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let Ok(mut plain) = TcpStream::connect(("127.0.0.1", backend)).await else {
                        return;
                    };
                    let _ = tokio::io::copy_bidirectional(&mut tls, &mut plain).await;
                });
            }
        });
        TlsFront { port, task }
    }

    fn origin(&self) -> String {
        format!("https://localhost:{}", self.port)
    }
}

impl Drop for TlsFront {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// nono's short `TMPDIR`; removes what a killed nono left when dropped (after the env).
struct NonoTmp(tempfile::TempDir);

impl NonoTmp {
    fn new() -> Self {
        NonoTmp(
            tempfile::Builder::new()
                .prefix("crn")
                .tempdir_in("/tmp")
                .unwrap(),
        )
    }
}

impl Drop for NonoTmp {
    fn drop(&mut self) {
        controlroom_sandbox::tempdirs::clean_leaked_nono_dirs(self.0.path(), Duration::ZERO);
    }
}

/// A real-pi environment whose model is `front`'s HTTPS mock, reached through nono's
/// TLS-intercepting proxy with a CA that lives [`CA_VALIDITY`].
struct World {
    env: Env,
    mock: MockModel,
    _front: TlsFront,
    _nono_tmp: NonoTmp,
}

impl World {
    async fn start() -> World {
        let root = PathBuf::from(env_var("CR_TEST_ROOT"));
        let tls = PathBuf::from(env_var("CR_TEST_TLS_DIR"));
        let bundle = PathBuf::from(env_var("CR_TEST_PI_BUNDLE"));
        let mock = MockModel::start(Vec::new()).await.expect("mock model");
        let front = TlsFront::start(&tls, mock.port()).await;
        let nono_tmp = NonoTmp::new();
        let mut env = Env::new_in(&root);
        configure(&env, &front.origin(), &tls, &bundle, nono_tmp.0.path());
        // The login shell runs inside the sandbox, so it must be readable there.
        std::fs::remove_file(env.path().join("login-shell")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", env.path().join("login-shell")).unwrap();
        std::fs::write(Path::new(&env.work()).join("notes.txt"), "remote notes\n").unwrap();
        env.start();
        World {
            env,
            mock,
            _front: front,
            _nono_tmp: nono_tmp,
        }
    }

    /// When the session's agent started (its last `meta` record), and how many it had.
    fn agents(&self, id: &str) -> (Instant, usize) {
        let records = self.env.records(id);
        let metas: Vec<_> = records
            .iter()
            .filter(|r| matches!(r.body, controlroom_transcript::Body::Meta(_)))
            .collect();
        let last = metas.last().expect("an agent started");
        let age = controlroom_protocol::UnixMillis::now().0 - i64::try_from(last.ts).unwrap();
        let started = Instant::now() - Duration::from_millis(u64::try_from(age).unwrap_or(0));
        (started, metas.len())
    }

    /// Waits (on the wall clock) until the current agent's proxy CA has expired.
    fn wait_ca_expiry(&self, id: &str) {
        let (started, _) = self.agents(id);
        let expiry = started + CA_VALIDITY + Duration::from_secs(1);
        std::thread::sleep(expiry.saturating_duration_since(Instant::now()));
    }

    /// The daemon's notices in the session's timeline.
    fn notices(&self, client: &harness::Client, id: &str) -> Vec<Value> {
        let (_, ops) = client.session_ops(id, 0);
        ops.into_iter()
            .filter_map(|op| {
                let item = op.get("item")?;
                (item["kind"] == "notice").then(|| item.clone())
            })
            .collect()
    }
}

/// The agent daemon's pi agent dir (the mock provider over HTTPS), agents.toml and sandbox.toml
/// (the route with the test CA, and the short proxy CA).
fn configure(env: &Env, origin: &str, tls: &Path, bundle: &Path, nono_tmp: &Path) {
    let agent_dir = env.state().join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(
        agent_dir.join("models.json"),
        json!({"providers": {"mock": {
            "baseUrl": format!("{origin}/v1"),
            "api": "openai-completions",
            "apiKey": "sk-fake-test-key",
            "models": [{"id": "mock-model", "name": "Mock", "input": ["text"],
                        "contextWindow": 128000, "maxTokens": 4096,
                        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}}]
        }}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        agent_dir.join("settings.json"),
        json!({"defaultProvider": "mock", "defaultModel": "mock-model", "quietStartup": true})
            .to_string(),
    )
    .unwrap();
    let config = env.state().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let launcher = bundle.join("bin/controlroom-pi");
    let script = format!(
        "PI_OFFLINE=1 PI_SKIP_VERSION_CHECK=1 PI_TELEMETRY=0 exec {} -- \"$@\"",
        launcher.display()
    );
    let command = format!(
        "sh -c {} pi",
        controlroom_sandbox::launch::shell_quote(&script)
    );
    std::fs::write(
        config.join("agents.toml"),
        format!("[agents.pi]\ncommand = {command:?}\ndriver = \"pi\"\n"),
    )
    .unwrap();
    std::fs::write(
        config.join("sandbox.toml"),
        format!(
            r#"nono = "{nono}"
nono_tmp = "{tmp}"
allow_loopback_upstreams = true
proxy_ca_validity = "{validity}s"
[[routes]]
provider = "mock"
upstream = "{origin}"
allow = ["POST /v1/chat/completions"]
tls_ca = "{ca}"
"#,
            nono = env_var("CR_TEST_NONO"),
            tmp = nono_tmp.display(),
            validity = CA_VALIDITY.as_secs(),
            ca = tls.join("ca.pem").display(),
        ),
    )
    .unwrap();
}

/// Creates a session on devbox whose first turn says `reply`; returns its id once idle.
fn create(world: &World, client: &harness::Client, reply: &str) -> String {
    world.mock.push([Reply::text(reply)]);
    let created = client.call(
        "session.create",
        json!({"op_id": op(), "workspaces": world.env.workspaces(),
               "prompt": {"content": text("Hello.")}}),
    );
    let id = created["session"]["id"].as_str().unwrap().to_owned();
    client.wait_session(&id, "the first turn", |s| {
        s["state"] == "idle" && s["preview"].as_str().is_some_and(|p| p.contains(reply))
    });
    id
}

/// A schedule's wake (a prompt from the controller's scheduler); waits for its reply.
fn schedule_wake(world: &World, client: &harness::Client, id: &str, n: usize) {
    let reply = format!("Wake {n} done.");
    world.mock.push([Reply::text(&reply)]);
    let mark = client.turn_mark(id);
    client.call(
        "session.prompt",
        json!({"op_id": op(), "id": id, "content": text(&format!("Scheduled check {n}.")),
               "origin": {"kind": "schedule", "schedule_id": ulid::Ulid::generate().to_string(),
                          "name": "check"}}),
    );
    let s = client.wait_session(id, &format!("wake {n}"), |s| {
        s["last_turn_end_seq"].as_u64() > Some(mark)
            && s["state"] == "idle"
            && s["preview"].as_str().is_some_and(|p| p.contains(&reply))
    });
    assert_eq!(s["last_outcome"], "completed", "{s}");
    assert!(s.get("model_unreachable").is_none(), "{s}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs nono 0.80.0, Landlock and pi; run crates/agentd/scripts/acceptance-pi-nono.sh"]
async fn an_idle_agent_is_replaced_before_its_proxy_ca_expires() {
    let world = World::start().await;
    let client = world.env.client();
    client.watch_sessions();
    let id = create(&world, &client, "Ready.");
    let (first, _) = world.agents(&id);

    // Past the first CA's expiry, a new agent (and a new CA) answers.
    world.wait_ca_expiry(&id);
    harness::wait_until("the replacement", || world.agents(&id).1 == 2);
    let (second, _) = world.agents(&id);
    assert!(
        second.duration_since(first) < CA_VALIDITY,
        "replaced before the expiry"
    );
    schedule_wake(&world, &client, &id, 1);
    assert!(world.notices(&client, &id).is_empty(), "silent");
    let calls = world.env.controller().methods();
    assert!(!calls.iter().any(|m| m == "session.restart"));

    client.call("session.close", json!({"op_id": op(), "id": id}));
    client.wait_session(&id, "closed", |s| s["state"] == "closed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs nono 0.80.0, Landlock and pi; run crates/agentd/scripts/acceptance-pi-nono.sh"]
async fn a_request_after_the_ca_expired_fails_and_the_agent_heals() {
    let world = World::start().await;
    let client = world.env.client();
    client.watch_sessions();
    let id = create(&world, &client, "Ready.");

    // The run's first model request is made while the CA is valid and held open past its
    // expiry; its answer, a tool call, makes pi send the next request after it.
    let read = json!({"path": format!("devbox:{}/notes.txt", world.env.work())});
    world.mock.push([
        Reply::stream(
            vec![
                Part::Gate("expire".into()),
                Part::ToolCall {
                    id: "call_read".into(),
                    name: "read".into(),
                    args: read,
                },
            ],
            Finish::ToolCalls,
        ),
        Reply::text("Read the notes after all."),
    ]);
    let mark = client.turn_mark(&id);
    client.prompt(&id, "Read the notes.");
    world
        .mock
        .wait_reached("expire", harness::TIMEOUT)
        .await
        .unwrap();
    world.wait_ca_expiry(&id);
    world.mock.release("expire");

    // pi's own retries fail ("Connection error."), the agent daemon restarts the agent once and
    // sends the prompt again, and the new agent's request gets through.
    let s = client.wait_session(&id, "the healed turn", |s| {
        s["last_turn_end_seq"].as_u64() > Some(mark)
            && s["state"] == "idle"
            && s["preview"]
                .as_str()
                .is_some_and(|p| p.contains("after all"))
    });
    assert_eq!(s["last_outcome"], "completed", "{s}");
    assert!(s.get("model_unreachable").is_none(), "{s}");
    assert_eq!(world.agents(&id).1, 2);
    let prompts = world.env.prompts_sent(&id);
    let sent = prompts.iter().filter(|p| *p == "Read the notes.").count();
    assert_eq!(sent, 2, "{prompts:?}");
    let failed = world.env.lines_out(&id).iter().any(|l| {
        l["type"] == "auto_retry_end"
            && l["success"] == false
            && l["finalError"]
                .as_str()
                .is_some_and(|e| e.contains("Connection error"))
    });
    assert!(
        failed,
        "the old agent's requests failed after the CA expired"
    );
    let log = std::fs::read_to_string(world.env.state().join(format!("sessions/{id}/nono.log")))
        .unwrap_or_default();
    assert!(
        log.contains("WARN"),
        "nono logged the refused handshake: {log}"
    );
    let notices = world.notices(&client, &id);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(
        notices[0]["text"],
        "Agent restarted: the model was unreachable"
    );
    // Its details name the proxy's warning (the agent daemon read it from nono.log).
    let detail = notices[0]["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("Sandbox proxy: "), "{detail}");
    eprintln!("the restart notice's detail: {detail}");

    client.call("session.close", json!({"op_id": op(), "id": id}));
    client.wait_session(&id, "closed", |s| s["state"] == "closed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs nono 0.80.0, Landlock and pi; run crates/agentd/scripts/acceptance-pi-nono.sh"]
async fn a_session_survives_restarts_upgrades_expiry_a_killed_nono_and_credential_changes() {
    let mut world = World::start().await;
    let mut client = world.env.client();
    client.watch_sessions();
    let id = create(&world, &client, "Ready.");
    schedule_wake(&world, &client, &id, 0);

    // An agent daemon restart: the new daemon reattaches the running agent.
    world.env.stop_daemon();
    world.env.start();
    client = world.env.client();
    client.watch_sessions();
    schedule_wake(&world, &client, &id, 1);

    // A restart onto another binary (another store path plays the new version).
    world.env.stop_daemon();
    let next = world.env.path().join("next/controlroom-agentd");
    std::fs::create_dir_all(next.parent().unwrap()).unwrap();
    std::fs::copy(harness::BIN, &next).unwrap();
    world.env.start_from(&next);
    client = world.env.client();
    client.watch_sessions();
    schedule_wake(&world, &client, &id, 2);

    // The proxy CA's expiry.
    world.wait_ca_expiry(&id);
    schedule_wake(&world, &client, &id, 3);

    // A killed nono (pi dies with it): the wake starts a fresh agent.
    let (_, nono) = world.env.supervisor_pids(&id);
    let pid = rustix::process::Pid::from_raw(i32::try_from(nono).unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    client.wait_session(&id, "the dead agent", |s| s["agent_live"] == false);
    schedule_wake(&world, &client, &id, 4);

    // A credential change in Settings › Models: the agent is replaced with one that has it.
    let agents = world.agents(&id).1;
    client.call(
        "models.set_key",
        json!({"provider": "openai", "key": "sk-fake-openai-0000"}),
    );
    harness::wait_until("the replacement", || world.agents(&id).1 > agents);
    schedule_wake(&world, &client, &id, 5);

    let calls = world.env.controller().methods();
    assert!(!calls.iter().any(|m| m == "session.restart"));
    client.call("session.close", json!({"op_id": op(), "id": id}));
    client.wait_session(&id, "closed", |s| s["state"] == "closed");
}

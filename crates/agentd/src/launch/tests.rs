use controlroom_protocol::session::DriverKind;
use serde_json::Value;

use super::*;
use crate::config::credentials::CredentialsConfig;

const SESSION: &str = "01HZY3K4M5N6P7Q8R9S0T1V2W3";

struct Fixture {
    _tmp: tempfile::TempDir,
    host: Host,
}

fn fixture(credentials_toml: &str) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let state = AbsPath::from_path(tmp.path()).unwrap().join("state");
    let dirs = Dirs::under(state);
    let agent_dir = dirs.pi_agent_dir();
    std::fs::create_dir_all(agent_dir.as_path()).unwrap();
    std::fs::write(
        agent_dir.join("models.json").as_path(),
        serde_json::json!({"providers": {"mock": {
            "baseUrl": "http://127.0.0.1:4000/v1", "api": "openai-completions",
            "apiKey": "sk-test-key", "models": [{"id": "m"}]
        }}})
        .to_string(),
    )
    .unwrap();
    let config: CredentialsConfig = toml::from_str(credentials_toml).unwrap();
    let host = Host {
        credentials: config.resolve(None, &agent_dir).unwrap(),
        dirs,
        shell: AbsPath::new("/bin/sh").unwrap(),
        oauth_helper: None,
    };
    Fixture { _tmp: tmp, host }
}

fn launch() -> AgentLaunch {
    AgentLaunch {
        session: SessionId::new(SESSION).unwrap(),
        agent_name: "pi".into(),
        agent: AgentEntry {
            command: "controlroom-pi".into(),
            driver: DriverKind::Pi,
        },
        args: vec![
            "--mode".into(),
            "rpc".into(),
            "--session-id".into(),
            "a b".into(),
        ],
        model_defaults: ModelDefaults::default(),
    }
}

fn env(prepared: &PreparedLaunch) -> Vec<(String, String)> {
    let env = std::fs::read_to_string(prepared.request.spec.env_file.as_ref().unwrap()).unwrap();
    controlroom_supervisor::parse_env(&env).unwrap()
}

#[test]
fn pi_runs_in_its_workdir_with_its_session_dirs_and_builtin_tools() {
    let f = fixture("");
    let prepared = prepare(&f.host, &launch()).unwrap();
    let state = f.host.dirs.state();
    let session_dir = state.join("sessions").join(SESSION);

    let Exec::Argv(argv) = &prepared.request.spec.exec else {
        panic!("expected an argv");
    };
    assert_eq!(
        argv,
        &[
            "/bin/sh",
            "-lc",
            "exec controlroom-pi --mode rpc --session-id 'a b'"
        ]
    );

    let request = &prepared.request;
    assert_eq!(request.id, SESSION);
    assert_eq!(request.paths.dir, session_dir.as_path());
    request.paths.validate().unwrap();
    request.spec.validate().unwrap();
    let workdir = session_dir.join("work");
    assert_eq!(request.spec.cwd, workdir.as_path());
    assert_eq!(request.spec.labels["driver"], "pi");

    let env = env(&prepared);
    let get = |k: &str| {
        env.iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    };
    let agent_socket = state.join(&format!("run/{SESSION}.agent.sock"));
    assert_eq!(get("CONTROLROOM_SESSION_ID"), Some(SESSION));
    assert_eq!(get("CONTROLROOM_AGENT_SOCKET"), Some(agent_socket.as_str()));
    let token = load_agent_token(&f.host.dirs, SESSION).unwrap();
    assert_eq!(get("CONTROLROOM_AGENT_TOKEN"), Some(token.as_str()));
    assert_eq!(
        get("PI_CODING_AGENT_DIR"),
        Some(session_dir.join("agent").as_str())
    );
    assert_eq!(get("HOME"), Some(session_dir.join("home").as_str()));
    assert_eq!(get("TMPDIR"), Some(session_dir.join("tmp").as_str()));

    // The session's agent dir holds stand-ins only.
    let models = std::fs::read_to_string(session_dir.join("agent/models.json").as_path()).unwrap();
    assert!(!models.contains("sk-test-key"));
    assert_eq!(prepared.built.api_key_providers, ["mock"]);

    // Every launch gets a fresh agent token.
    prepare(&f.host, &launch()).unwrap();
    assert!(
        !load_agent_token(&f.host.dirs, SESSION)
            .unwrap()
            .matches(&token)
    );
}

#[test]
fn stored_keys_reach_the_credential_manifest() {
    use controlroom_credentials::agent_dir::ManagedProviders;
    let mut f = fixture("");
    let store = f.host.dirs.models().join("keys.json");
    f.host.credentials.agent_dir.managed = ManagedProviders {
        key_providers: vec!["paid".into()],
        key_store: Some(store.clone()),
        ..ManagedProviders::default()
    };
    let prepared = prepare(&f.host, &launch()).unwrap();
    assert_eq!(prepared.built.stored_key_providers, ["paid"]);
    let layout = SessionLayout::new(f.host.dirs.state(), &SessionId::new(SESSION).unwrap());
    let manifest = controlroom_credentials::credential::load_manifest(&layout).unwrap();
    assert_eq!(manifest.stored_keys.unwrap().path, store);
}

#[test]
fn the_launch_model_defaults_go_on_top() {
    let f = fixture("");
    std::fs::write(
        f.host.dirs.pi_agent_dir().join("settings.json").as_path(),
        r#"{"defaultProvider": "mock", "defaultModel": "m", "defaultThinkingLevel": "low"}"#,
    )
    .unwrap();
    let with_defaults = AgentLaunch {
        model_defaults: ModelDefaults {
            provider: Some("mock".into()),
            model: Some("m2".into()),
            thinking: None,
        },
        ..launch()
    };
    prepare(&f.host, &with_defaults).unwrap();
    let path = f
        .host
        .dirs
        .state()
        .join(&format!("sessions/{SESSION}/agent/settings.json"));
    let s: Value = serde_json::from_str(&std::fs::read_to_string(path.as_path()).unwrap()).unwrap();
    assert_eq!(
        (
            &s["defaultProvider"],
            &s["defaultModel"],
            &s["defaultThinkingLevel"]
        ),
        (&"mock".into(), &"m2".into(), &"low".into())
    );
}

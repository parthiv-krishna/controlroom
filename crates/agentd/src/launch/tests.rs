use controlroom_protocol::accounts::ModelDefaults;
use controlroom_protocol::ids::RemotePath;
use controlroom_protocol::session::DriverKind;
use controlroom_runtime::ports::AgentLaunch;

use super::*;

const SESSION: &str = "01HZY3K4M5N6P7Q8R9S0T1V2W3";

struct Fixture {
    _tmp: tempfile::TempDir,
    launcher: Launcher,
}

/// A daemon whose agent's user is `agent` (home `/home/agent`).
fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let state = AbsPath::from_path(tmp.path()).unwrap().join("state");
    let passwd = tmp.path().join("passwd");
    std::fs::write(&passwd, "agent:x:1000:100::/home/agent:/bin/bash\n").unwrap();
    Fixture {
        launcher: Launcher {
            dirs: Dirs::under(state),
            agent: AgentUser::named(&passwd, "agent").unwrap(),
            setpriv: "setpriv".into(),
        },
        _tmp: tmp,
    }
}

fn entry() -> AgentEntry {
    AgentEntry {
        command: "controlroom-pi".into(),
        driver: DriverKind::Pi,
    }
}

fn launch(workdir: &str, model_defaults: ModelDefaults) -> AgentLaunch {
    AgentLaunch {
        session: SESSION.parse().unwrap(),
        workdir: RemotePath::new(workdir),
        mode: controlroom_drivers::StartMode::New {
            native_id: "n".into(),
        },
        args: vec![
            "--mode".into(),
            "rpc".into(),
            "--session-id".into(),
            "a b".into(),
        ],
        model_defaults,
    }
}

fn session() -> SessionId {
    SessionId::new(SESSION).unwrap()
}

fn env(spec: &SpawnSpec) -> Vec<(String, String)> {
    let env = std::fs::read_to_string(spec.env_file.as_ref().unwrap()).unwrap();
    controlroom_supervisor::parse_env(&env).unwrap()
}

#[test]
fn pi_runs_as_the_agent_in_its_workdir_without_capabilities() {
    let f = fixture();
    let spec = prepare(
        &f.launcher,
        &session(),
        "pi",
        &entry(),
        &launch("~/work/fix-the-build-s0t1v2w3", ModelDefaults::default()),
    )
    .unwrap();
    assert_eq!(
        spec.argv,
        [
            "setpriv",
            "--reuid=1000",
            "--regid=100",
            "--init-groups",
            "--inh-caps=-all",
            "--ambient-caps=-all",
            "--",
            "/bin/bash",
            "-lc",
            "mkdir -p -- /home/agent/work/fix-the-build-s0t1v2w3 \
             && cd -- /home/agent/work/fix-the-build-s0t1v2w3 \
             && exec controlroom-pi --mode rpc --session-id 'a b'"
        ]
    );
    spec.validate().unwrap();
    assert_eq!(spec.cwd, std::path::Path::new("/"));
    assert_eq!(spec.labels["driver"], "pi");
    let paths = supervisor_paths(&f.launcher.dirs, &session());
    paths.validate().unwrap();
    assert_eq!(paths.dir, f.launcher.dirs.session(SESSION).as_path());

    let env = env(&spec);
    let get = |k: &str| {
        env.iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    };
    let agent_socket = f.launcher.dirs.agent_socket(SESSION);
    assert_eq!(get("CONTROLROOM_SESSION_ID"), Some(SESSION));
    assert_eq!(get("CONTROLROOM_AGENT_SOCKET"), Some(agent_socket.as_str()));
    let token = load_agent_token(&f.launcher.dirs, SESSION).unwrap();
    assert_eq!(get("CONTROLROOM_AGENT_TOKEN"), Some(token.as_str()));
    assert_eq!(get("PI_CODING_AGENT_DIR"), Some("/home/agent/.pi/agent"));
    assert_eq!(get("HOME"), Some("/home/agent"));
    assert_eq!(get("USER"), Some("agent"));

    // Every launch gets a fresh agent token.
    prepare(
        &f.launcher,
        &session(),
        "pi",
        &entry(),
        &launch("/srv/repo", ModelDefaults::default()),
    )
    .unwrap();
    assert!(
        !load_agent_token(&f.launcher.dirs, SESSION)
            .unwrap()
            .matches(&token)
    );
}

#[test]
fn a_replaced_agents_model_goes_on_pis_command_line() {
    let f = fixture();
    let defaults = ModelDefaults {
        provider: Some("mock".into()),
        model: Some("m2".into()),
        thinking: Some("low".into()),
    };
    let spec = prepare(
        &f.launcher,
        &session(),
        "pi",
        &entry(),
        &launch("/srv/my repo", defaults),
    )
    .unwrap();
    assert!(
        spec.argv.last().unwrap().ends_with(
            "cd -- '/srv/my repo' && exec controlroom-pi --mode rpc --session-id 'a b' \
             --model mock/m2 --thinking low"
        ),
        "{:?}",
        spec.argv
    );
    let err = prepare(
        &f.launcher,
        &session(),
        "pi",
        &entry(),
        &launch("relative", ModelDefaults::default()),
    )
    .unwrap_err();
    assert!(matches!(err, LaunchError::Workdir(_)));
}

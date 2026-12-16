//! `controlroom-agentd credential` end to end: a built session dir, the real binary. Without a
//! running agent daemon it resolves credentials itself (the fallback); with one, it asks its
//! token broker.

use std::process::Command;

use controlroom_credentials::agent_dir::{AgentDirSpec, build_session_dirs};
use controlroom_credentials::{AbsPath, SessionId, SessionLayout};

const SESSION: &str = "01HZY3K4M5N6P7Q8R9S0T1V2W3";

fn credential_command(state: &AbsPath, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_controlroom-agentd"))
        .args(["credential", "--state-dir", state.as_str()])
        .args(args)
        .env_remove("XDG_DATA_HOME")
        .output()
        .expect("run controlroom-agentd")
}

/// A user agent dir with an API key and an OAuth credential, and a session built from it.
/// `helper` is the OAuth helper's script body, if there is one.
fn session(root: &AbsPath, helper: Option<&str>) -> AbsPath {
    let user = root.join("user-agent");
    std::fs::create_dir_all(user.as_path()).expect("mkdir");
    std::fs::write(
        user.join("auth.json").as_path(),
        serde_json::json!({
            "gateway": {"type": "api_key", "key": "!printf sk-test-key"},
            "sub": {"type": "oauth", "access": "x", "refresh": "y", "expires": 1}
        })
        .to_string(),
    )
    .expect("write auth");
    let oauth_helper = helper.map(|body| {
        let path = root.join("controlroom-pi-oauth");
        // Written from a child shell: writing it here would race with the other tests' forks
        // (a child inheriting the write fd makes executing the script fail with ETXTBSY).
        let content = format!("#!/bin/sh\necho \"$@\" > {root}/helper-args\n{body}\n");
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(r#"printf '%s' "$1" > "$2" && chmod 755 "$2""#)
            .arg("sh")
            .arg(&content)
            .arg(path.as_path())
            .status()
            .expect("write helper");
        assert!(status.success(), "write helper");
        path
    });
    let state = root.join("state");
    let layout = SessionLayout::new(&state, &SessionId::new(SESSION).expect("id"));
    build_session_dirs(
        &layout,
        &AgentDirSpec {
            user_agent_dir: Some(user),
            oauth_helper,
            ..AgentDirSpec::default()
        },
    )
    .expect("build session dirs");
    state
}

fn assert_fails_closed(state: &AbsPath, args: &[&str]) {
    let out = credential_command(state, args);
    assert!(!out.status.success(), "{args:?}");
    assert!(out.stdout.is_empty(), "{args:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("sk-test") && !stderr.contains("access-token"),
        "{stderr}"
    );
}

#[test]
fn prints_the_key_without_newline_and_fails_closed() {
    let t = tempfile::tempdir().expect("tempdir");
    let root = AbsPath::from_path(t.path()).expect("utf-8 tempdir");
    let state = session(&root, None);

    let ok = credential_command(&state, &[SESSION, "gateway"]);
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert_eq!(ok.stdout, b"sk-test-key");

    for args in [
        [SESSION, "sub"],                          // OAuth without the helper
        [SESSION, "missing"],                      // unknown provider
        ["01HZY3K4M5N6P7Q8R9S0T1V2W4", "gateway"], // unknown session
        ["../../etc", "gateway"],                  // not a session id
        [SESSION, "../x"],                         // not a provider name
    ] {
        assert_fails_closed(&state, &args);
    }
    let out = credential_command(&state, &[SESSION, "sub"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("controlroom-pi-oauth"));
}

#[test]
fn oauth_tokens_come_from_the_helper() {
    let t = tempfile::tempdir().expect("tempdir");
    let root = AbsPath::from_path(t.path()).expect("utf-8 tempdir");
    let state = session(&root, Some("printf 'access-token\\n'"));

    let ok = credential_command(&state, &["--valid-for-secs", "900", SESSION, "sub"]);
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert_eq!(ok.stdout, b"access-token");
    let args = std::fs::read_to_string(root.join("helper-args").as_path()).expect("args");
    assert_eq!(
        args.trim(),
        format!(
            "--agent-dir {} --provider sub --valid-for-secs 900 --timeout-secs 20",
            root.join("user-agent")
        )
    );
    // API keys don't go through the helper.
    assert_eq!(
        credential_command(&state, &[SESSION, "gateway"]).stdout,
        b"sk-test-key"
    );
}

#[test]
fn a_failing_oauth_helper_fails_closed_with_its_message() {
    let t = tempfile::tempdir().expect("tempdir");
    let root = AbsPath::from_path(t.path()).expect("utf-8 tempdir");
    let state = session(
        &root,
        Some("echo 'controlroom-pi-oauth: refreshing sub failed: invalid_grant' >&2; exit 1"),
    );
    assert_fails_closed(&state, &[SESSION, "sub"]);
    let out = credential_command(&state, &[SESSION, "sub"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid_grant"));
}

/// With the agent daemon running, captures come from its token broker's memory: no helper
/// runs (the broker has none here), keys included.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_agent_daemon_serves_from_its_broker() {
    use controlroom_agentd::broker::{Broker, BrokerConfig, Timing, socket};
    use controlroom_agentd::dirs::credentials_socket;

    let t = tempfile::tempdir().expect("tempdir");
    let root = AbsPath::from_path(t.path()).expect("utf-8 tempdir");
    let state = session(&root, Some("printf helper-token"));
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_millis()
        + 3_600_000;
    std::fs::write(
        root.join("user-agent/auth.json").as_path(),
        serde_json::json!({
            "gateway": {"type": "api_key", "key": "!printf sk-test-key"},
            "sub": {"type": "oauth", "access": "cached-token", "refresh": "r", "expires": expires}
        })
        .to_string(),
    )
    .expect("auth");
    let broker = Broker::new(BrokerConfig {
        state_dir: state.clone(),
        helper: std::sync::Arc::new(|| None),
        timing: Timing::default(),
        report: None,
        labels: std::sync::Arc::new(str::to_owned),
    });
    let path = credentials_socket(&state);
    std::fs::create_dir_all(state.join("run").as_path()).expect("run dir");
    let listener = socket::bind(&path).expect("bind");
    let server = tokio::spawn(socket::serve(broker, listener));

    let run = |provider: &'static str| {
        let state = state.clone();
        tokio::task::spawn_blocking(move || credential_command(&state, &[SESSION, provider]))
    };
    let out = run("sub").await.expect("join");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"cached-token");
    assert!(out.stderr.is_empty(), "no fallback");
    assert_eq!(run("gateway").await.expect("join").stdout, b"sk-test-key");
    assert!(
        !root.join("helper-args").as_path().exists(),
        "no helper ran"
    );
    // Its errors pass through, without a fallback.
    let out = run("missing").await.expect("join");
    assert!(!out.status.success() && out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("missing") && !stderr.contains("reached"),
        "{stderr}"
    );
    server.abort();
}

/// While the agent daemon can't be reached (its socket is left from a stopped one), the
/// command refreshes itself, bounded: a stale `auth.json.lock` is removed first, and the
/// helper is told the fallback's timeout.
#[test]
fn an_unreachable_agent_daemon_falls_back_quickly() {
    let t = tempfile::tempdir().expect("tempdir");
    let root = AbsPath::from_path(t.path()).expect("utf-8 tempdir");
    let lock = root.join("user-agent/auth.json.lock");
    let state = session(
        &root,
        Some(&format!(
            "test -e {lock} && {{ echo 'controlroom-pi-oauth: locked' >&2; exit 1; }}; printf helper-token"
        )),
    );
    std::fs::create_dir_all(state.join("run").as_path()).expect("run dir");
    let socket = controlroom_agentd::dirs::credentials_socket(&state);
    drop(std::os::unix::net::UnixListener::bind(socket.as_path()).expect("bind"));
    std::fs::create_dir(lock.as_path()).expect("lock");
    std::fs::File::open(lock.as_path())
        .expect("open lock")
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120))
        .expect("age lock");

    let started = std::time::Instant::now();
    let out = credential_command(&state, &[SESSION, "sub"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"helper-token");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert!(!lock.as_path().exists());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("can't be reached"), "{stderr}");
    let args = std::fs::read_to_string(root.join("helper-args").as_path()).expect("args");
    assert!(args.trim().ends_with("--timeout-secs 20"), "{args}");
}

/// Keys added in Settings › Models: the launch merge gives each preset its route (origin and
/// header as pi sends the key) and the session's manifest points the helper at the key store.
#[test]
fn stored_keys_resolve_per_preset_route() {
    use controlroom_agentd::config::credentials as credentials_config;
    use controlroom_agentd::dirs::Dirs;
    use controlroom_agentd::models::merge;
    use controlroom_credentials::credential::KeyStore;

    let t = tempfile::tempdir().expect("tempdir");
    let root = AbsPath::from_path(t.path()).expect("utf-8 tempdir");
    let dirs = Dirs::under(root.join("state"));
    std::fs::create_dir_all(dirs.models().as_path()).expect("mkdir");
    let mut keys = KeyStore::default();
    for (provider, key) in [
        ("anthropic", "sk-ant-stored"),
        ("openai", "sk-openai-stored"),
        ("google", "google-stored"),
        ("openrouter", "sk-or-stored"),
    ] {
        keys.insert(provider, key);
    }
    keys.save(&dirs.models().join("keys.json"))
        .expect("save keys");

    let mut settings = credentials_config::CredentialsConfig::default()
        .resolve(None, &dirs.pi_agent_dir())
        .expect("credential settings");
    merge::apply(&dirs, &mut settings);
    let routes: Vec<_> = settings
        .routes
        .iter()
        .map(|r| {
            (
                r.provider.as_str().to_owned(),
                r.upstream.as_str().to_owned(),
                r.inject_header.clone().unwrap_or_default(),
                r.credential_format.clone().unwrap_or_default(),
            )
        })
        .collect();
    let route = |p: &str, u: &str, h: &str, f: &str| {
        (p.to_owned(), u.to_owned(), h.to_owned(), f.to_owned())
    };
    assert_eq!(
        routes,
        [
            route("anthropic", "https://api.anthropic.com", "x-api-key", "{}"),
            route(
                "openai",
                "https://api.openai.com",
                "Authorization",
                "Bearer {}"
            ),
            route(
                "google",
                "https://generativelanguage.googleapis.com",
                "x-goog-api-key",
                "{}"
            ),
            route(
                "openrouter",
                "https://openrouter.ai",
                "Authorization",
                "Bearer {}"
            ),
        ]
    );

    let layout = SessionLayout::new(dirs.state(), &SessionId::new(SESSION).expect("id"));
    build_session_dirs(&layout, &settings.agent_dir).expect("build session dirs");
    for (provider, key) in [("anthropic", "sk-ant-stored"), ("google", "google-stored")] {
        let out = credential_command(dirs.state(), &[SESSION, provider]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, key.as_bytes());
    }
    // The session's agent dir holds placeholders only.
    let auth = std::fs::read_to_string(layout.agent().join("auth.json").as_path()).expect("auth");
    assert!(!auth.contains("stored"), "{auth}");
    assert_fails_closed(dirs.state(), &[SESSION, "openai-codex"]);
}

/// A subscription token pasted for Anthropic in Settings › Models: the session gets the sign-in's
/// Bearer route and a stand-in with the token's type prefix, and the helper prints the stored
/// token as is (it is never refreshed).
#[test]
fn a_pasted_subscription_token_is_printed_as_is() {
    use controlroom_agentd::config::credentials as credentials_config;
    use controlroom_agentd::dirs::Dirs;
    use controlroom_agentd::models::merge;
    use controlroom_credentials::agent_dir::PLACEHOLDER;
    use controlroom_credentials::credential::KeyStore;

    let t = tempfile::tempdir().expect("tempdir");
    let root = AbsPath::from_path(t.path()).expect("utf-8 tempdir");
    let dirs = Dirs::under(root.join("state"));
    std::fs::create_dir_all(dirs.models().as_path()).expect("mkdir");
    let token = "sk-ant-oat01-test-secret-abcd";
    let mut keys = KeyStore::default();
    keys.insert("anthropic", token);
    keys.save(&dirs.models().join("keys.json"))
        .expect("save keys");

    let mut settings = credentials_config::CredentialsConfig::default()
        .resolve(None, &dirs.pi_agent_dir())
        .expect("credential settings");
    merge::apply(&dirs, &mut settings);
    let route = &settings.routes[0];
    assert_eq!(
        (
            route.provider.as_str(),
            route.upstream.as_str(),
            route.inject_header.as_deref(),
            route.credential_format.as_deref(),
        ),
        (
            "anthropic",
            "https://api.anthropic.com",
            Some("Authorization"),
            Some("Bearer {}")
        )
    );

    let layout = SessionLayout::new(dirs.state(), &SessionId::new(SESSION).expect("id"));
    build_session_dirs(&layout, &settings.agent_dir).expect("build session dirs");
    let auth = std::fs::read_to_string(layout.agent().join("auth.json").as_path()).expect("auth");
    let auth: serde_json::Value = serde_json::from_str(&auth).expect("auth.json");
    assert_eq!(
        auth["anthropic"],
        serde_json::json!({"type": "api_key", "key": format!("sk-ant-oat01-{PLACEHOLDER}")})
    );
    let out = credential_command(dirs.state(), &[SESSION, "anthropic"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, token.as_bytes());
}

/// Two accounts of each of two providers in Settings › Models: Anthropic's first account has
/// an API key and its `work` account a pasted subscription token; ChatGPT's first account is
/// signed in with the agent daemon's pi `auth.json` and its `work` account with its own. Each
/// account gets its own route, stand-in and credential through `controlroom-agentd
/// credential`, and an account's token is refreshed in its own directory only.
#[test]
fn two_accounts_of_a_provider_resolve_to_their_own_credentials() {
    use controlroom_agentd::config::credentials as credentials_config;
    use controlroom_agentd::dirs::Dirs;
    use controlroom_agentd::models::merge;
    use controlroom_agentd::models::store::{Store, StoredProvider};
    use controlroom_credentials::agent_dir::PLACEHOLDER;
    use controlroom_credentials::credential::KeyStore;
    use serde_json::json;

    let t = tempfile::tempdir().expect("tempdir");
    let root = AbsPath::from_path(t.path()).expect("utf-8 tempdir");
    let dirs = Dirs::under(root.join("state"));
    let store = Store::new(dirs.models());
    let mut keys = KeyStore::default();
    keys.insert("anthropic", "sk-ant-api03-personal");
    keys.insert("anthropic-work", "sk-ant-oat01-work-secret");
    store.save_keys(&keys).expect("save keys");
    let mut stored = store.load().expect("load");
    for (id, base) in [
        ("anthropic-work", "anthropic"),
        ("openai-codex-work", "openai-codex"),
    ] {
        stored.providers.insert(
            id.into(),
            StoredProvider {
                account_of: Some(base.into()),
                name: Some("work".into()),
                ..StoredProvider::default()
            },
        );
    }
    store.save(&stored).expect("save");
    let model = |api: &str, url: &str| json!([{"id": "m1", "api": api, "baseUrl": url}]);
    store
        .save_definitions(
            &[
                (
                    "anthropic".to_owned(),
                    model("anthropic-messages", "https://api.anthropic.com")
                        .as_array()
                        .cloned()
                        .expect("array"),
                ),
                (
                    "openai-codex".to_owned(),
                    model("openai-codex-responses", "https://chatgpt.com/backend-api")
                        .as_array()
                        .cloned()
                        .expect("array"),
                ),
            ]
            .into(),
        )
        .expect("definitions");
    // The ChatGPT sign-ins: the first account's in the agent daemon's pi auth.json, the work
    // account's in its own directory.
    let oauth = |account: &str| {
        let claims = json!({"https://api.openai.com/auth": {"chatgpt_account_id": account}});
        let access =
            controlroom_credentials::agent_dir::unsigned_jwt(claims.as_object().expect("obj"));
        json!({"openai-codex": {"type": "oauth", "access": access, "refresh": "r", "expires": 1}})
    };
    std::fs::create_dir_all(dirs.pi_agent_dir().as_path()).expect("mkdir");
    std::fs::write(
        dirs.pi_agent_dir().join("auth.json").as_path(),
        oauth("acct-personal").to_string(),
    )
    .expect("auth");
    let work_dir = store
        .create_account_dir("openai-codex-work")
        .expect("account dir");
    std::fs::write(
        work_dir.join("auth.json").as_path(),
        oauth("acct-work").to_string(),
    )
    .expect("work auth");
    // The OAuth helper prints a token naming the directory it refreshed in.
    let helper = root.join("controlroom-pi-oauth");
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> {root}/helper-args\ncase \"$2\" in *accounts*) printf work-token;; *) printf personal-token;; esac\n"
    );
    let status = Command::new("/bin/sh")
        .arg("-c")
        .arg(r#"printf '%s' "$1" > "$2" && chmod 755 "$2""#)
        .arg("sh")
        .arg(&script)
        .arg(helper.as_path())
        .status()
        .expect("write helper");
    assert!(status.success());

    let mut settings = credentials_config::CredentialsConfig::default()
        .resolve(None, &dirs.pi_agent_dir())
        .expect("credential settings");
    merge::apply(&dirs, &mut settings);
    settings.agent_dir.oauth_helper = Some(helper);
    let mut routes: Vec<(String, String, String)> = settings
        .routes
        .iter()
        .map(|r| {
            (
                r.provider.as_str().to_owned(),
                r.upstream.as_str().to_owned(),
                r.inject_header.clone().unwrap_or_default(),
            )
        })
        .collect();
    routes.sort();
    let route = |p: &str, u: &str, h: &str| (p.to_owned(), u.to_owned(), h.to_owned());
    assert_eq!(
        routes,
        [
            route("anthropic", "https://api.anthropic.com", "x-api-key"),
            route(
                "anthropic-work",
                "https://api.anthropic.com",
                "Authorization"
            ),
            route("openai-codex", "https://chatgpt.com", "Authorization"),
            route("openai-codex-work", "https://chatgpt.com", "Authorization"),
        ]
    );
    assert!(settings.agent_dir.oauth_claims.contains_key("openai-codex"));

    let layout = SessionLayout::new(dirs.state(), &SessionId::new(SESSION).expect("id"));
    build_session_dirs(&layout, &settings.agent_dir).expect("build session dirs");
    let read = |name: &str| -> serde_json::Value {
        let text = std::fs::read_to_string(layout.agent().join(name).as_path()).expect("read");
        assert!(
            !text.contains("secret") && !text.contains("personal"),
            "{text}"
        );
        serde_json::from_str(&text).expect("json")
    };
    let auth = read("auth.json");
    assert_eq!(auth["anthropic"]["key"], PLACEHOLDER);
    assert_eq!(
        auth["anthropic-work"]["key"],
        format!("sk-ant-oat01-{PLACEHOLDER}")
    );
    // Each ChatGPT account's stand-in carries its own account id, which pi sends.
    let account_id = |token: &str| {
        let payload = token.split('.').nth(1).expect("jwt");
        let bytes =
            base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, payload)
                .expect("base64");
        let claims: serde_json::Value = serde_json::from_slice(&bytes).expect("claims");
        claims["https://api.openai.com/auth"]["chatgpt_account_id"].clone()
    };
    assert_eq!(
        account_id(auth["openai-codex"]["access"].as_str().expect("s")),
        "acct-personal"
    );
    assert_eq!(auth["openai-codex-work"]["type"], "api_key");
    assert_eq!(
        account_id(auth["openai-codex-work"]["key"].as_str().expect("s")),
        "acct-work"
    );
    let models = read("models.json");
    assert_eq!(
        models["providers"]["anthropic-work"]["name"],
        "Anthropic (work)"
    );
    assert_eq!(
        models["providers"]["openai-codex-work"]["models"][0]["api"],
        "openai-codex-responses"
    );

    let credential = |provider: &str| {
        let out = credential_command(dirs.state(), &[SESSION, provider]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("utf-8")
    };
    assert_eq!(credential("anthropic"), "sk-ant-api03-personal");
    assert_eq!(credential("anthropic-work"), "sk-ant-oat01-work-secret");
    assert_eq!(credential("openai-codex"), "personal-token");
    assert_eq!(credential("openai-codex-work"), "work-token");
    let args = std::fs::read_to_string(root.join("helper-args").as_path()).expect("args");
    let calls: Vec<&str> = args.lines().collect();
    assert_eq!(
        calls,
        [
            format!(
                "--agent-dir {} --provider openai-codex --valid-for-secs 600 --timeout-secs 20",
                dirs.pi_agent_dir()
            ),
            format!(
                "--agent-dir {work_dir} --provider openai-codex --valid-for-secs 600 --timeout-secs 20"
            ),
        ]
    );
}

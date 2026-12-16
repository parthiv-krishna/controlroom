//! The `models.*` service against scripted helpers and temporary directories.

use std::time::Duration;

use controlroom_credentials::AbsPath;
use controlroom_credentials::credentials_socket::ProblemKind;
use controlroom_credentials::stand_ins::{PLACEHOLDER, jwt_payload};
use controlroom_protocol::ErrorData;
use controlroom_protocol::accounts::{
    AuthHeader, Gateway, KeyKind, LoginStartParams, LoginStep, LoginWaitParams, ModelDefaults,
    ModelProvider, ModelsAddAccountParams, ModelsProviderParams, ModelsRenameAccountParams,
    ModelsSetDefaultsParams, ModelsSetGatewayParams, ModelsSetKeyParams, ModelsState,
    ProviderSource,
};
use controlroom_protocol::ids::DeviceId;
use controlroom_protocol::session::DeviceRef;
use serde_json::json;

use super::Models;
use crate::broker::{Broker, BrokerConfig, Timing};
use crate::dirs::Dirs;
use crate::test_support::{one_request_server, write_executable};

struct Fixture {
    _tmp: tempfile::TempDir,
    dirs: Dirs,
    models: Models,
}

/// A service whose models helper lists two providers (one pi can sign in to) and one model
/// definition per provider asked for, and fails sign-ins naming its arguments; and whose OAuth
/// helper refreshes from `next-auth.json` unless `fail` exists.
fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = Dirs::new(AbsPath::from_path(tmp.path()).unwrap());
    let helper = tmp.path().join("models-helper");
    write_executable(
        &helper,
        r#"#!/bin/sh
if [ "$1" = login ]; then
  printf '{"step": {"kind": "failed", "message": "login %s"}}\n' "$*"
  exit 1
fi
[ "$1" = list ] || exit 2
printf '{"providers": [{"id": "anthropic", "name": "Anthropic", "oauth": true}, {"id": "openai-codex", "name": "ChatGPT", "oauth": true}], "models": [], "definitions": {'
shift 3
sep=""
while [ "$1" = --definitions ]; do
  printf '%s"%s": [{"id": "%s-model", "api": "x", "baseUrl": "https://api.example.com"}]' "$sep" "$2" "$2"
  sep=","
  shift 2
done
printf '}}'
"#,
    );
    let oauth = tmp.path().join("controlroom-pi-oauth");
    write_executable(
        &oauth,
        r#"#!/bin/sh
echo "$*" >> "$2/refreshes"
if [ -e "$2/fail" ]; then echo "controlroom-pi-oauth: refreshing $4 failed: invalid_grant" >&2; exit 1; fi
cp "$2/next-auth.json" "$2/auth.json" && printf ok
"#,
    );
    let broker = Broker::new(BrokerConfig {
        helper: Some(AbsPath::from_path(&oauth).unwrap()),
        timing: Timing {
            lead: Duration::from_secs(60),
            backoff: Duration::ZERO,
            ..Timing::default()
        },
    });
    Fixture {
        models: Models::new(
            dirs.clone(),
            broker,
            Some(AbsPath::from_path(&helper).unwrap()),
        ),
        dirs,
        _tmp: tmp,
    }
}

fn laptop() -> Option<DeviceRef> {
    Some(DeviceRef {
        device_id: DeviceId::new("laptop-1"),
        label: "Laptop".into(),
    })
}

fn key(provider: &str, key: &str) -> ModelsSetKeyParams {
    ModelsSetKeyParams {
        provider: provider.into(),
        key: key.into(),
        by: laptop(),
    }
}

fn provider(provider: &str) -> ModelsProviderParams {
    ModelsProviderParams {
        provider: provider.into(),
        by: laptop(),
    }
}

fn gateway(id: &str, base_url: &str, key: Option<&str>) -> ModelsSetGatewayParams {
    ModelsSetGatewayParams {
        provider: id.into(),
        gateway: Gateway {
            base_url: base_url.into(),
            models: vec!["gw-model".into(), " gw-model ".into()],
            auth_header: AuthHeader::XApiKey,
        },
        key: key.map(str::to_owned),
        by: laptop(),
    }
}

fn add_account(provider: &str, name: &str) -> ModelsAddAccountParams {
    ModelsAddAccountParams {
        provider: provider.into(),
        name: name.into(),
        by: laptop(),
    }
}

fn rename(provider: &str, name: &str) -> ModelsRenameAccountParams {
    ModelsRenameAccountParams {
        provider: provider.into(),
        name: name.into(),
        by: laptop(),
    }
}

fn row<'a>(state: &'a ModelsState, id: &str) -> &'a ModelProvider {
    state.providers.iter().find(|p| p.id == id).unwrap()
}

/// pi's sign-in of `provider` in `dir`, as pi writes it, expiring in `minutes`.
fn sign_in(dir: &AbsPath, provider: &str, access: &str, minutes: i64) {
    std::fs::create_dir_all(dir.as_path()).unwrap();
    let expires = controlroom_protocol::UnixMillis::now().0 + minutes * 60_000;
    std::fs::write(
        dir.join("auth.json").as_path(),
        json!({provider: {"type": "oauth", "access": access, "refresh": "r", "expires": expires,
                          "email": "alice@example.com"}})
        .to_string(),
    )
    .unwrap();
}

/// A JWT with ChatGPT's account claim and more.
fn codex_token() -> String {
    controlroom_credentials::stand_ins::unsigned_jwt(
        json!({"https://api.openai.com/auth": {"chatgpt_account_id": "acct-work"},
               "email": "alice@example.com", "exp": 1})
        .as_object()
        .unwrap(),
    )
}

#[tokio::test]
async fn keys_are_stored_privately_and_never_returned() {
    let f = fixture();
    let state = f
        .models
        .set_key(key("anthropic", "sk-ant-secret-4f2a"))
        .await
        .unwrap();
    let text = serde_json::to_string(&state).unwrap();
    assert!(!text.contains("sk-ant-secret"), "{text}");
    let anthropic = row(&state, "anthropic");
    assert_eq!(anthropic.source, ProviderSource::Ui);
    let stored = anthropic.key.as_ref().unwrap();
    assert_eq!(stored.last4, "4f2a");
    assert_eq!(stored.added_by.as_ref().unwrap().label, "Laptop");
    assert!(
        state.models.is_empty(),
        "the controller fills in the agent's"
    );

    // Replace, then remove.
    let state = f
        .models
        .set_key(key("anthropic", "sk-ant-other-9999"))
        .await
        .unwrap();
    assert_eq!(row(&state, "anthropic").key.as_ref().unwrap().last4, "9999");
    let state = f.models.remove(provider("anthropic")).await.unwrap();
    let anthropic = row(&state, "anthropic");
    assert!(anthropic.key.is_none() && anthropic.source == ProviderSource::None);
    let keys = std::fs::read_to_string(f.dirs.models().join("keys.json").as_path()).unwrap();
    assert!(!keys.contains("sk-ant"));
    assert!(f.models.remove(provider("anthropic")).await.is_err());

    // Bad input.
    for bad in ["", "two words", "line\nbreak"] {
        assert!(
            f.models.set_key(key("openai", bad)).await.is_err(),
            "{bad:?}"
        );
    }
    let err = f
        .models
        .set_key(key("not-a-preset", "k"))
        .await
        .unwrap_err();
    assert_eq!(err.data, Some(ErrorData::InvalidParams));
}

#[tokio::test]
async fn gateways_and_defaults() {
    let f = fixture();
    // New gateways need a key; names and base URLs are checked.
    assert!(
        f.models
            .set_gateway(gateway("gw", "https://gw.example.com/v1", None))
            .await
            .is_err()
    );
    for (id, url) in [
        ("Anthropic!", "https://gw.example.com/v1"),
        ("anthropic", "https://gw.example.com/v1"),
        ("gw", "http://gw.example.com/v1"),
    ] {
        assert!(
            f.models
                .set_gateway(gateway(id, url, Some("k")))
                .await
                .is_err(),
            "{id} {url}"
        );
    }
    let state = f
        .models
        .set_gateway(gateway(
            "gw",
            "https://gw.example.com/v1",
            Some("gw-secret"),
        ))
        .await
        .unwrap();
    assert_eq!(
        row(&state, "gw").gateway.as_ref().unwrap().models,
        ["gw-model"]
    );
    // Editing keeps the key.
    let state = f
        .models
        .set_gateway(gateway("gw", "https://gw2.example.com/v1", None))
        .await
        .unwrap();
    assert_eq!(row(&state, "gw").key.as_ref().unwrap().last4, "cret");

    let defaults = |provider: Option<&str>, model: Option<&str>, thinking: Option<&str>| {
        ModelsSetDefaultsParams {
            defaults: ModelDefaults {
                provider: provider.map(str::to_owned),
                model: model.map(str::to_owned),
                thinking: thinking.map(str::to_owned),
            },
            by: laptop(),
        }
    };
    assert!(
        f.models
            .set_defaults(defaults(None, Some("m"), None))
            .await
            .is_err()
    );
    assert!(
        f.models
            .set_defaults(defaults(Some("gw"), None, Some("extreme")))
            .await
            .is_err()
    );
    let state = f
        .models
        .set_defaults(defaults(Some("gw"), Some("gw-model"), Some("high")))
        .await
        .unwrap();
    assert_eq!(state.defaults.model.as_deref(), Some("gw-model"));

    // The gateway's route: its origin, the header its key goes in, chat completions and the
    // model list under its base path.
    let route = f.models.route("gw").unwrap();
    assert_eq!(
        (
            route.upstream.as_str(),
            route.header.as_str(),
            route.format.as_str()
        ),
        ("https://gw2.example.com", "x-api-key", "{}")
    );
    assert_eq!(route.allow, ["POST /v1/chat/completions", "GET /v1/models"]);
    let token = f.models.token("gw", 600).await.unwrap();
    assert_eq!(
        (token.token.as_str(), token.expires_at),
        ("gw-secret", None)
    );

    // An agent declaring it gets it as pi's provider at its route, with stand-ins only; an
    // agent that doesn't keeps the thinking level of the defaults only.
    let configured = f
        .models
        .configuration(&["gw".into(), "unknown".into()])
        .await
        .unwrap();
    assert_eq!(configured.providers.len(), 1);
    let gw = &configured.providers[0];
    assert_eq!(gw.base_url, "http://gw.models.internal/v1");
    assert_eq!(gw.api.as_deref(), Some("openai-completions"));
    assert_eq!(gw.models, [json!({"id": "gw-model"})]);
    assert_eq!(gw.headers["x-api-key"], PLACEHOLDER);
    assert_eq!(gw.stand_in, PLACEHOLDER);
    assert_eq!(configured.defaults.provider.as_deref(), Some("gw"));
    assert!(
        !serde_json::to_string(&configured)
            .unwrap()
            .contains("gw-secret")
    );
    let other = f.models.configuration(&["anthropic".into()]).await.unwrap();
    assert!(other.providers.is_empty(), "no key yet");
    assert_eq!(
        other.defaults,
        ModelDefaults {
            thinking: Some("high".into()),
            ..ModelDefaults::default()
        }
    );
}

/// Each problem kind the credentials socket answers.
#[tokio::test]
async fn routes_and_tokens_fail_closed() {
    let f = fixture();
    fn kind<T>(r: Result<T, controlroom_credentials::credentials_socket::Problem>) -> ProblemKind {
        r.map(drop).unwrap_err().kind
    }
    assert_eq!(kind(f.models.route("nope")), ProblemKind::UnknownAccount);
    assert_eq!(kind(f.models.route("anthropic")), ProblemKind::SignedOut);
    assert_eq!(
        kind(f.models.token("openai", 600).await),
        ProblemKind::SignedOut
    );
    // A sign-in whose token can't be refreshed.
    let agent = f.dirs.pi_agent_dir();
    sign_in(&agent, "openai-codex", "a-1", -1);
    std::fs::write(agent.join("fail").as_path(), "").unwrap();
    let route = f.models.route("openai-codex").unwrap();
    assert_eq!(route.header, "authorization");
    let problem = f.models.token("openai-codex", 600).await.unwrap_err();
    assert_eq!(problem.kind, ProblemKind::RefreshFailed);
    assert!(
        problem.message.contains("invalid_grant"),
        "{}",
        problem.message
    );
}

#[tokio::test]
async fn sign_in_needs_a_provider_pi_can_sign_in_to() {
    let f = fixture();
    let start = |p: &str| LoginStartParams {
        provider: p.into(),
        by: laptop(),
    };
    let err = f.models.login_start(start("openai")).await.unwrap_err();
    assert_eq!(err.data, Some(ErrorData::InvalidParams));
    f.models
        .set_key(key("anthropic", "sk-ant-k"))
        .await
        .unwrap();
    let err = f.models.login_start(start("anthropic")).await.unwrap_err();
    assert!(err.message.contains("remove it first"), "{}", err.message);
}

/// A pasted subscription token (`claude setup-token`) for Anthropic: stored as a key, marked as
/// a token, given the sign-in's route (Bearer) and a stand-in with its prefix, tested with pi's
/// subscription headers, refused elsewhere, and exclusive with a sign-in.
#[tokio::test]
async fn anthropic_subscription_tokens() {
    let f = fixture();
    let token = "sk-ant-oat01-test-good-abcd";
    let state = f.models.set_key(key("anthropic", token)).await.unwrap();
    assert!(!serde_json::to_string(&state).unwrap().contains(token));
    let anthropic = row(&state, "anthropic");
    let stored = anthropic.key.as_ref().unwrap();
    assert_eq!(
        (stored.kind, stored.last4.as_str()),
        (KeyKind::SubscriptionToken, "abcd")
    );
    assert_eq!(anthropic.token_prefix.as_deref(), Some("sk-ant-oat"));
    assert_eq!(row(&state, "openai").token_prefix, None);

    let route = f.models.route("anthropic").unwrap();
    assert_eq!(
        (route.header.as_str(), route.format.as_str()),
        ("authorization", "Bearer {}")
    );
    let configured = f.models.configuration(&["anthropic".into()]).await.unwrap();
    let anthropic = &configured.providers[0];
    assert_eq!(
        (anthropic.api.as_deref(), anthropic.base_url.as_str()),
        (None, "http://anthropic.models.internal")
    );
    assert_eq!(anthropic.stand_in, format!("sk-ant-oat01-{PLACEHOLDER}"));
    assert!(!anthropic.sign_in);

    // The test: the model list, Bearer and the headers pi sends with subscription tokens.
    let ctx = f.models.context().unwrap();
    let resolved = f.models.resolve(&ctx, "anthropic").ok().unwrap();
    let test = resolved.probe.as_ref().unwrap();
    assert_eq!(test.path, "/v1/models");
    assert_eq!(
        test.unauthorized,
        Some("token rejected (expired or revoked?)")
    );
    let (origin, task) = one_request_server("authorization: bearer sk-ant-oat01-test-good").await;
    let request = super::probe::ProbeRequest {
        url: format!("{origin}{}", test.path),
        header: resolved.route.header.clone(),
        format: resolved.route.format.clone(),
        extra: test
            .headers
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        unauthorized: test.unauthorized,
    };
    assert_eq!(
        super::probe::probe(&request, token).await.unwrap(),
        "HTTP 200 OK"
    );
    let sent = task.await.unwrap();
    for header in [
        "anthropic-version: 2023-06-01",
        "anthropic-beta: claude-code-20250219,oauth-2025-04-20",
        "user-agent: claude-cli/",
        "x-app: cli",
    ] {
        assert!(sent.contains(header), "{header}: {sent}");
    }
    assert!(!sent.contains("x-api-key"), "{sent}");

    // Elsewhere it's refused, naming where it goes.
    let err = f.models.set_key(key("openai", token)).await.unwrap_err();
    assert_eq!(err.data, Some(ErrorData::InvalidParams));
    assert!(
        err.message.contains("add it to Anthropic"),
        "{}",
        err.message
    );
    let err = f
        .models
        .set_gateway(gateway("gw", "https://gw.example.com/v1", Some(token)))
        .await
        .unwrap_err();
    assert!(
        err.message.contains("add it to Anthropic"),
        "{}",
        err.message
    );

    // A sign-in and a token exclude each other, as with keys.
    let start = LoginStartParams {
        provider: "anthropic".into(),
        by: laptop(),
    };
    let err = f.models.login_start(start).await.unwrap_err();
    assert!(err.message.contains("remove it first"), "{}", err.message);
    f.models.remove(provider("anthropic")).await.unwrap();
    sign_in(&f.dirs.pi_agent_dir(), "anthropic", "sk-ant-oat01-x", 60);
    let err = f.models.set_key(key("anthropic", token)).await.unwrap_err();
    assert!(err.message.contains("sign out first"), "{}", err.message);
}

/// A gateway's key is tested on its model list, through its route's rules.
#[tokio::test]
async fn a_gateway_key_is_tested_on_its_route() {
    let f = fixture();
    let (origin, task) = one_request_server("x-api-key: good-key").await;
    f.models
        .set_gateway(gateway("gw", &format!("{origin}/v1"), Some("good-key")))
        .await
        .unwrap();
    let state = f.models.test(provider("gw")).await.unwrap();
    let test = row(&state, "gw").test.clone().unwrap();
    assert!(test.ok, "{}", test.message);
    assert_eq!(test.message, "HTTP 200 OK");
    assert!(task.await.unwrap().starts_with("get /v1/models "));
}

/// A token stored before kinds existed is recognized from the key itself.
#[tokio::test]
async fn stored_tokens_are_reclassified() {
    let f = fixture();
    std::fs::create_dir_all(f.dirs.models().as_path()).unwrap();
    std::fs::write(
        f.dirs.models().join("keys.json").as_path(),
        json!({"anthropic": "sk-ant-oat01-test-abcd"}).to_string(),
    )
    .unwrap();
    std::fs::write(
        f.dirs.models().join("providers.json").as_path(),
        json!({"providers": {"anthropic": {"key": {"kind": "api_key", "last4": "abcd", "added_at": 1, "added_by": null}}}})
            .to_string(),
    )
    .unwrap();
    let state = f.models.list().await.unwrap();
    assert_eq!(
        row(&state, "anthropic").key.as_ref().unwrap().kind,
        KeyKind::SubscriptionToken
    );
    assert_eq!(f.models.route("anthropic").unwrap().header, "authorization");
}

/// The credential stored before accounts existed is the provider's account `default`; more
/// accounts are added, set up, renamed and removed, each with its own key.
#[tokio::test]
async fn accounts_are_added_renamed_and_removed() {
    let f = fixture();
    // Before accounts: one key, no names.
    std::fs::create_dir_all(f.dirs.models().as_path()).unwrap();
    std::fs::write(
        f.dirs.models().join("keys.json").as_path(),
        json!({"anthropic": "sk-ant-api03-personal"}).to_string(),
    )
    .unwrap();
    std::fs::write(
        f.dirs.models().join("providers.json").as_path(),
        json!({"providers": {"anthropic": {"key": {"kind": "api_key", "last4": "onal", "added_at": 1, "added_by": null}}}})
            .to_string(),
    )
    .unwrap();
    let state = f.models.list().await.unwrap();
    let first = row(&state, "anthropic");
    assert_eq!(first.account.as_deref(), Some("default"));
    assert_eq!(
        (first.account_of.as_deref(), first.can_add_account),
        (None, true)
    );
    assert_eq!(first.key.as_ref().unwrap().last4, "onal");
    assert!(f.models.accounts().unwrap().accounts.is_empty());

    // Add `work`: a provider of its own, defined with pi's Anthropic models once it has a key.
    let state = f
        .models
        .add_account(add_account("anthropic", "work"))
        .await
        .unwrap();
    let work = row(&state, "anthropic-work");
    assert_eq!(work.account.as_deref(), Some("work"));
    assert_eq!(work.account_of.as_deref(), Some("anthropic"));
    assert_eq!(work.source, ProviderSource::Ui);
    assert!(work.takes_key && work.can_sign_in && !work.can_add_account);
    assert_eq!(work.token_prefix.as_deref(), Some("sk-ant-oat"));
    assert!(work.key.is_none());
    let ids: Vec<&str> = state.providers.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        &ids[..2],
        ["anthropic", "anthropic-work"],
        "after its provider"
    );
    for name in ["work", "default", "Bad Name"] {
        assert!(
            f.models
                .add_account(add_account("anthropic", name))
                .await
                .is_err(),
            "{name}"
        );
    }
    let token = "sk-ant-oat01-test-work-abcd";
    let state = f
        .models
        .set_key(key("anthropic-work", token))
        .await
        .unwrap();
    assert_eq!(
        row(&state, "anthropic-work").key.as_ref().unwrap().kind,
        KeyKind::SubscriptionToken
    );
    assert!(!serde_json::to_string(&state).unwrap().contains(token));
    let keys = std::fs::read_to_string(f.dirs.models().join("keys.json").as_path()).unwrap();
    assert!(keys.contains("sk-ant-api03-personal") && keys.contains(token));
    assert_eq!(
        f.models.route("anthropic-work").unwrap().header,
        "authorization"
    );
    assert_eq!(f.models.route("anthropic").unwrap().header, "x-api-key");
    let configured = f
        .models
        .configuration(&["anthropic".into(), "anthropic-work".into()])
        .await
        .unwrap();
    let work = &configured.providers[1];
    assert_eq!(work.label, "Anthropic (work)");
    assert_eq!(work.base_url, "http://anthropic-work.models.internal");
    assert_eq!(
        work.models,
        [json!({"id": "anthropic-model", "api": "x"})],
        "pi's definitions, at the account's route"
    );
    assert_eq!(work.stand_in, format!("sk-ant-oat01-{PLACEHOLDER}"));
    assert_eq!(configured.providers[0].stand_in, PLACEHOLDER);

    // Rename both; the ids stay.
    f.models
        .rename_account(rename("anthropic", "personal"))
        .await
        .unwrap();
    let state = f
        .models
        .rename_account(rename("anthropic-work", "acme"))
        .await
        .unwrap();
    assert_eq!(
        row(&state, "anthropic").account.as_deref(),
        Some("personal")
    );
    assert_eq!(
        row(&state, "anthropic-work").account.as_deref(),
        Some("acme")
    );
    assert!(
        f.models
            .rename_account(rename("anthropic-work", "personal"))
            .await
            .is_err()
    );
    assert!(f.models.rename_account(rename("mock", "x")).await.is_err());
    let accounts: Vec<(String, String)> = f
        .models
        .accounts()
        .unwrap()
        .accounts
        .into_iter()
        .map(|a| (a.provider, a.name))
        .collect();
    assert_eq!(
        accounts,
        [
            ("anthropic".to_owned(), "personal".to_owned()),
            ("anthropic-work".to_owned(), "acme".to_owned())
        ]
    );

    // Accounts only for presets and gateways, never of an account, never a taken id.
    assert!(
        f.models
            .add_account(add_account("mock", "work"))
            .await
            .is_err()
    );
    assert!(
        f.models
            .add_account(add_account("anthropic-work", "x"))
            .await
            .is_err()
    );
    let state = f
        .models
        .add_account(add_account("openai", "codex"))
        .await
        .unwrap();
    assert!(
        state.providers.iter().any(|p| p.id == "openai-codex-2"),
        "pi's openai-codex is taken"
    );
    f.models.remove(provider("openai-codex-2")).await.unwrap();

    // Removing an account removes its key and the defaults naming it.
    f.models
        .set_defaults(ModelsSetDefaultsParams {
            defaults: ModelDefaults {
                provider: Some("anthropic-work".into()),
                model: Some("anthropic-model".into()),
                thinking: None,
            },
            by: laptop(),
        })
        .await
        .unwrap();
    let state = f.models.remove(provider("anthropic-work")).await.unwrap();
    assert!(state.providers.iter().all(|p| p.id != "anthropic-work"));
    assert_eq!(state.defaults, ModelDefaults::default());
    let keys = std::fs::read_to_string(f.dirs.models().join("keys.json").as_path()).unwrap();
    assert!(!keys.contains(token));
    assert!(f.models.accounts().unwrap().accounts.is_empty());
    // The first account's key goes; its name stays.
    let state = f.models.remove(provider("anthropic")).await.unwrap();
    let first = row(&state, "anthropic");
    assert!(first.key.is_none());
    assert_eq!(first.account.as_deref(), Some("personal"));
}

/// An added account signs in with its own directory: its sign-in shows, its route and token are
/// its own, and its stand-in carries only the claim pi reads.
#[tokio::test]
async fn an_account_signs_in_with_its_own_dir() {
    let f = fixture();
    let state = f
        .models
        .add_account(add_account("openai-codex", "work"))
        .await
        .unwrap();
    let work = row(&state, "openai-codex-work");
    assert!(work.can_sign_in && !work.takes_key && work.signed_in.is_none());
    let start = LoginStartParams {
        provider: "openai-codex-work".into(),
        by: laptop(),
    };
    let login = f.models.login_start(start).await.unwrap();
    let login = f
        .models
        .login_wait(LoginWaitParams {
            login_id: login.login_id,
            after: login.seq,
        })
        .await
        .unwrap();
    let account_dir = f.dirs.models().join("accounts/openai-codex-work");
    let LoginStep::Failed { message } = login.step else {
        panic!("{:?}", login.step);
    };
    assert_eq!(
        message,
        format!("login login --agent-dir {account_dir} --provider openai-codex")
    );

    // pi signed in there (as the helper would).
    let access = codex_token();
    sign_in(&account_dir, "openai-codex", &access, 60);
    let state = f.models.list().await.unwrap();
    let work = row(&state, "openai-codex-work");
    assert_eq!(
        work.signed_in.as_ref().unwrap().account.as_deref(),
        Some("alice@example.com")
    );
    assert!(row(&state, "openai-codex").signed_in.is_none());
    let token = f.models.token("openai-codex-work", 600).await.unwrap();
    assert_eq!(token.token, access);
    assert!(token.expires_at.is_some());
    assert!(
        f.models.token("openai-codex", 600).await.is_err(),
        "not its"
    );
    let configured = f
        .models
        .configuration(&["openai-codex-work".into()])
        .await
        .unwrap();
    let work = &configured.providers[0];
    assert!(work.sign_in);
    assert_eq!(
        work.base_url,
        "http://openai-codex-work.models.internal/backend-api"
    );
    assert_ne!(work.stand_in, access);
    assert_eq!(
        serde_json::Value::Object(jwt_payload(&work.stand_in).unwrap())["https://api.openai.com/auth"],
        json!({"chatgpt_account_id": "acct-work"})
    );
    assert!(!work.stand_in.contains("alice"));
    // A key is refused while signed in; removing the account removes its sign-in.
    assert!(
        f.models
            .set_key(key("openai-codex-work", "k"))
            .await
            .is_err()
    );
    f.models
        .remove(provider("openai-codex-work"))
        .await
        .unwrap();
    assert!(!account_dir.as_path().exists());
}

/// A sign-in is tested through the token broker with the validity the egress asks for (600 s):
/// a token with 4 minutes left that can't be refreshed fails the test as it fails the agents'
/// requests, and Settings › Models says why.
#[tokio::test]
async fn a_sign_in_is_tested_as_the_egress_gets_it() {
    let f = fixture();
    let agent = f.dirs.pi_agent_dir();
    let token = |access: &str, minutes: i64| {
        let expires = controlroom_protocol::UnixMillis::now().0 + minutes * 60_000;
        json!({"openai-codex": {"type": "oauth", "access": access, "refresh": "r", "expires": expires}})
            .to_string()
    };
    std::fs::create_dir_all(agent.as_path()).unwrap();
    std::fs::write(agent.join("auth.json").as_path(), token("a-1", 4)).unwrap();
    std::fs::write(agent.join("next-auth.json").as_path(), token("a-2", 60)).unwrap();
    std::fs::write(agent.join("fail").as_path(), "").unwrap();

    let state = f.models.test(provider("openai-codex")).await.unwrap();
    let codex = row(&state, "openai-codex");
    let test = codex.test.as_ref().unwrap();
    assert!(!test.ok);
    assert_eq!(
        test.message,
        "Sign-in needs attention: refreshing openai-codex failed: invalid_grant"
    );
    let signed_in = codex.signed_in.as_ref().unwrap();
    assert_eq!(
        signed_in.problem.as_deref(),
        Some("refreshing openai-codex failed: invalid_grant")
    );
    let runs = std::fs::read_to_string(agent.join("refreshes").as_path()).unwrap();
    assert!(runs.contains("--valid-for-secs 600"), "{runs}");

    // Once the refresh works, the test passes and the sign-in shows its refresh.
    std::fs::remove_file(agent.join("fail").as_path()).unwrap();
    let state = f.models.test(provider("openai-codex")).await.unwrap();
    let codex = row(&state, "openai-codex");
    let test = codex.test.as_ref().unwrap();
    assert!(test.ok, "{}", test.message);
    assert_eq!(
        test.message,
        "signed in; the token is valid for at least 10 min"
    );
    let signed_in = codex.signed_in.as_ref().unwrap();
    assert!(signed_in.problem.is_none() && signed_in.refreshed_at.is_some());
}

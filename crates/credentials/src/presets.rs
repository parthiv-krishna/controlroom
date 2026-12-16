//! The preset table (spec §11.3): for each provider Settings › Models offers, and for custom
//! gateways, where an account's credential goes (the upstream origin, the header and its format,
//! the `METHOD /path-glob` rules), what pi is told (pi's base path below the origin), how a
//! credential is tested, and what stands in for it in the agent ([`crate::stand_ins`]).
//!
//! Each preset was checked against pi 1.2.0's providers (`pi-ai`): the base URL of pi's models,
//! the endpoints pi calls below it, and the header its SDK puts the credential in. The egress
//! replaces that header's stand-in with the real credential. Every route also allows its test
//! request, since the accounts service tests a credential through the same rules. Models come
//! from pi, never from here.

use controlroom_protocol::accounts::{AuthHeader, KeyKind};

use crate::credentials_socket::AccountRoute;

/// How long the egress may cache an account's route and token.
pub const CACHE_TTL_SECS: u32 = 300;

/// Where a credential goes and in which header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteSpec {
    /// The origin.
    pub upstream: &'static str,
    /// `METHOD /path-glob` rules the credential may be sent on.
    pub allow: &'static [&'static str],
    /// The header the credential goes in.
    pub header: &'static str,
    /// Its value template.
    pub format: &'static str,
}

impl RouteSpec {
    /// The route as the credentials socket answers it.
    pub fn account_route(&self) -> AccountRoute {
        AccountRoute {
            upstream: self.upstream.to_owned(),
            header: self.header.to_owned(),
            format: self.format.to_owned(),
            allow: self.allow.iter().map(|r| (*r).to_owned()).collect(),
            cache_ttl_secs: CACHE_TTL_SECS,
        }
    }
}

/// A cheap authenticated request that tells whether a credential works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probe {
    /// The path, on the route's upstream (a `GET`).
    pub path: &'static str,
    /// Extra headers the API requires.
    pub headers: &'static [(&'static str, &'static str)],
}

/// Access by subscription (pi's `/login`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subscription {
    /// The route of the access token.
    pub route: RouteSpec,
    /// JWT claims the agent's stand-in keeps ([`crate::stand_ins::synthetic_access`]).
    pub claims: &'static [&'static str],
    /// Long-lived subscription tokens pasted in place of an API key, if the provider has them.
    pub pasted: Option<PastedToken>,
}

/// A subscription token pasted in place of an API key (e.g. from `claude setup-token`). It
/// takes the subscription's route and is used as is: there is nothing to refresh it with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PastedToken {
    /// The prefix pi tells these tokens from API keys by.
    pub prefix: &'static str,
    /// Its test.
    pub probe: Probe,
}

/// A provider Settings › Models offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    /// pi's provider id.
    pub id: &'static str,
    /// Display name.
    pub label: &'static str,
    /// pi's base URL path below the origin (its models' `baseUrl`), kept on the route.
    pub base_path: &'static str,
    /// Access with an API key, and its test.
    pub api_key: Option<(RouteSpec, Probe)>,
    /// Access with a subscription.
    pub subscription: Option<Subscription>,
}

const BEARER: &str = "Bearer {}";
const RAW: &str = "{}";

/// The headers pi 1.2.0 sends with an Anthropic subscription token besides `Authorization`
/// (pi-ai `api/anthropic-messages.js`: `createClient` and `getBetaFeatures`), so a test looks
/// like a session's requests.
const ANTHROPIC_SUBSCRIPTION_HEADERS: &[(&str, &str)] = &[
    ("anthropic-version", "2023-06-01"),
    ("anthropic-beta", "claude-code-20250219,oauth-2025-04-20"),
    ("user-agent", "claude-cli/2.1.280"),
    ("x-app", "cli"),
];

/// The presets, in display order.
pub const PRESETS: &[Preset] = &[
    // pi's Anthropic Messages API: the SDK sends API keys as `x-api-key` and subscription tokens
    // (which pi recognizes by their `sk-ant-oat` prefix) as `Authorization: Bearer`.
    Preset {
        id: "anthropic",
        label: "Anthropic",
        base_path: "",
        api_key: Some((
            RouteSpec {
                upstream: "https://api.anthropic.com",
                allow: &["POST /v1/messages", "GET /v1/models"],
                header: "x-api-key",
                format: RAW,
            },
            Probe {
                path: "/v1/models",
                headers: &[("anthropic-version", "2023-06-01")],
            },
        )),
        subscription: Some(Subscription {
            route: RouteSpec {
                upstream: "https://api.anthropic.com",
                allow: &["POST /v1/messages", "GET /v1/models"],
                header: "authorization",
                format: BEARER,
            },
            claims: &[],
            // `claude setup-token`'s tokens. The model list answers them as it answers keys.
            pasted: Some(PastedToken {
                prefix: "sk-ant-oat",
                probe: Probe {
                    path: "/v1/models",
                    headers: ANTHROPIC_SUBSCRIPTION_HEADERS,
                },
            }),
        }),
    },
    Preset {
        id: "openai-codex",
        label: "ChatGPT (Codex)",
        base_path: "/backend-api",
        api_key: None,
        subscription: Some(Subscription {
            route: RouteSpec {
                upstream: "https://chatgpt.com",
                allow: &["POST /backend-api/codex/responses"],
                header: "authorization",
                format: BEARER,
            },
            // pi reads the account id from the token.
            claims: &["https://api.openai.com/auth"],
            pasted: None,
        }),
    },
    // pi's OpenAI provider uses the Responses API.
    Preset {
        id: "openai",
        label: "OpenAI",
        base_path: "/v1",
        api_key: Some((
            RouteSpec {
                upstream: "https://api.openai.com",
                allow: &["POST /v1/responses", "GET /v1/models"],
                header: "authorization",
                format: BEARER,
            },
            Probe {
                path: "/v1/models",
                headers: &[],
            },
        )),
        subscription: None,
    },
    // `@google/genai` sends the key as `x-goog-api-key` and streams with
    // `POST /v1beta/models/<model>:streamGenerateContent`.
    Preset {
        id: "google",
        label: "Google (Gemini)",
        base_path: "/v1beta",
        api_key: Some((
            RouteSpec {
                upstream: "https://generativelanguage.googleapis.com",
                allow: &["POST /v1beta/models/*", "GET /v1beta/models"],
                header: "x-goog-api-key",
                format: RAW,
            },
            Probe {
                path: "/v1beta/models",
                headers: &[],
            },
        )),
        subscription: None,
    },
    // Chat completions, the Anthropic-compatible messages some models use, the per-key model
    // list pi personalizes its catalog with, and the key's own info (the test).
    Preset {
        id: "openrouter",
        label: "OpenRouter",
        base_path: "/api/v1",
        api_key: Some((
            RouteSpec {
                upstream: "https://openrouter.ai",
                allow: &[
                    "POST /api/v1/chat/completions",
                    "POST /api/v1/messages",
                    "GET /api/v1/models/user",
                    "GET /api/v1/key",
                ],
                header: "authorization",
                format: BEARER,
            },
            Probe {
                path: "/api/v1/key",
                headers: &[],
            },
        )),
        subscription: None,
    },
];

/// The preset `id`.
pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// The subscription tokens `id` takes in place of an API key.
pub fn pasted_token(id: &str) -> Option<PastedToken> {
    preset(id)?.subscription?.pasted
}

/// What `key` is as `provider`'s key: a subscription token when it has the prefix of the ones
/// the provider takes.
pub fn key_kind(provider: &str, key: &str) -> KeyKind {
    match pasted_token(provider) {
        Some(token) if key.starts_with(token.prefix) => KeyKind::SubscriptionToken,
        _ => KeyKind::ApiKey,
    }
}

/// [`key_kind`], refusing another preset's subscription token: no other provider takes it, and
/// pi would send it as an API key.
pub fn check_key(provider: &str, key: &str) -> Result<KeyKind, String> {
    for p in PRESETS {
        if let Some(token) = p.subscription.and_then(|s| s.pasted)
            && p.id != provider
            && key.starts_with(token.prefix)
        {
            return Err(format!(
                "{}… is a subscription token for {}; add it to {} instead",
                token.prefix, p.label, p.label
            ));
        }
    }
    Ok(key_kind(provider, key))
}

/// pi's API for custom OpenAI-compatible gateways.
pub const GATEWAY_API: &str = "openai-completions";

/// A custom gateway's base URL split into its origin and path (without a trailing `/`).
pub fn split_base_url(url: &str) -> Result<(String, String), String> {
    let invalid = || format!("{url:?} is not an http(s) URL without query or fragment");
    let (scheme, rest) = url.split_once("://").ok_or_else(invalid)?;
    if !matches!(scheme, "https" | "http") || url.contains(['?', '#', '*', ' ']) {
        return Err(invalid());
    }
    let (authority, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(invalid());
    }
    Ok((
        format!("{scheme}://{authority}"),
        path.trim_end_matches('/').to_owned(),
    ))
}

/// A custom gateway's header and value template.
pub fn gateway_header(auth: AuthHeader) -> Option<(&'static str, &'static str)> {
    match auth {
        AuthHeader::Bearer => Some(("authorization", BEARER)),
        AuthHeader::XApiKey => Some(("x-api-key", RAW)),
        AuthHeader::ApiKey => Some(("api-key", RAW)),
        AuthHeader::Unknown => None,
    }
}

/// A custom gateway at `base_url` taking its key per `auth`: its route (chat completions and the
/// model list, the test, under its base path) and pi's base path.
pub fn gateway_route(base_url: &str, auth: AuthHeader) -> Result<(AccountRoute, String), String> {
    let (origin, path) = split_base_url(base_url)?;
    let (header, format) = gateway_header(auth).ok_or("unknown auth header style")?;
    let route = AccountRoute {
        upstream: origin,
        header: header.to_owned(),
        format: format.to_owned(),
        allow: vec![
            format!("POST {path}/chat/completions"),
            format!("GET {path}/models"),
        ],
        cache_ttl_secs: CACHE_TTL_SECS,
    };
    Ok((route, path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::{Endpoint, RoutePath, Upstream};

    /// The route takes the probe's request, and every rule parses.
    fn check(route: &AccountRoute, probe: Option<&Probe>) {
        Upstream::new(&route.upstream).unwrap();
        let rules: Vec<Endpoint> = route
            .allow
            .iter()
            .map(|r| Endpoint::parse(r).unwrap())
            .collect();
        assert!(!rules.is_empty());
        if let Some(probe) = probe {
            let path = RoutePath::normalize(probe.path).unwrap();
            assert!(rules.iter().any(|r| r.matches("GET", &path)), "{probe:?}");
        }
    }

    #[test]
    fn every_preset_route_is_valid_and_takes_its_test() {
        for p in PRESETS {
            if let Some((route, probe)) = p.api_key {
                check(&route.account_route(), Some(&probe));
            }
            if let Some(sub) = p.subscription {
                check(
                    &sub.route.account_route(),
                    sub.pasted.map(|t| t.probe).as_ref(),
                );
            }
            assert!(p.api_key.is_some() || p.subscription.is_some());
            assert!(p.base_path.is_empty() || p.base_path.starts_with('/'));
        }
        assert_eq!(preset("anthropic").unwrap().label, "Anthropic");
        assert!(preset("gateway").is_none());
    }

    #[test]
    fn subscription_tokens_are_told_by_their_prefix() {
        let token = "sk-ant-oat01-test-abcd";
        assert_eq!(key_kind("anthropic", token), KeyKind::SubscriptionToken);
        assert_eq!(
            check_key("anthropic", token),
            Ok(KeyKind::SubscriptionToken)
        );
        for key in [
            "sk-ant-api03-test-abcd",
            "sk-ant-test",
            "x-sk-ant-oat01-test",
        ] {
            assert_eq!(check_key("anthropic", key), Ok(KeyKind::ApiKey), "{key}");
        }
        // Another provider's or a gateway's: refused, naming where it goes.
        for provider in ["openai", "openrouter", "google", "my-gateway"] {
            let err = check_key(provider, token).unwrap_err();
            assert!(err.contains("add it to Anthropic"), "{err}");
            assert_eq!(key_kind(provider, token), KeyKind::ApiKey);
        }
        assert_eq!(check_key("openai", "sk-test"), Ok(KeyKind::ApiKey));
        // The token's route is the sign-in's.
        let sub = preset("anthropic").unwrap().subscription.unwrap();
        assert_eq!(
            (sub.route.header, sub.route.format),
            ("authorization", BEARER)
        );
    }

    #[test]
    fn gateways() {
        let (route, path) =
            gateway_route("https://gw.example.com/v1/", AuthHeader::XApiKey).unwrap();
        assert_eq!(path, "/v1");
        assert_eq!(route.upstream, "https://gw.example.com");
        assert_eq!(route.header, "x-api-key");
        assert_eq!(route.allow, ["POST /v1/chat/completions", "GET /v1/models"]);
        check(&route, None);
        assert_eq!(
            split_base_url("http://127.0.0.1:4000").unwrap(),
            ("http://127.0.0.1:4000".into(), String::new())
        );
        for bad in [
            "gw.example.com",
            "ftp://x/y",
            "https://",
            "https://x/v1?k=1",
            "https://x/*",
        ] {
            assert!(split_base_url(bad).is_err(), "{bad}");
        }
        assert!(gateway_route("https://x/v1", AuthHeader::Unknown).is_err());
    }
}

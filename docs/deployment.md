# Deploying controlroom

controlroom runs on **one always-on NixOS server** behind your reverse proxy and identity
provider, as two services: the web server (`controlroom-web`), which holds tasks, schedules and
devices and serves the UI, and the agent daemon (`controlroom-agentd`), which runs every pi
session with the model credentials.

> **Temporary:** pi runs unconfined as the agent daemon's user, in each session's directory, until
> agents run in VMs; run only trusted work. Model requests carry the sessions' stand-in
> credentials until the credential proxy injects the real ones, so only a provider that accepts
> them answers.

The examples use `controlroom.example.com` for the app, `id.example.com` for the identity
provider (Authelia here) and `alice` for the user. Adapt them.

## 1. The web server: `services.controlroom`

Add the flake and its module:

```nix
# flake.nix
inputs.controlroom.url = "git+https://git.example.com/alice/controlroom?ref=main";
# No `inputs.nixpkgs.follows`: controlroom pins the pi it is validated against.
```

```nix
# the server's NixOS configuration
{ inputs, config, ... }:
{
  imports = [ inputs.controlroom.nixosModules.default ];

  services.controlroom = {
    enable = true;
    listenAddress = "127.0.0.1"; # the default; the reverse proxy terminates TLS
    port = 8080;
    publicUrl = "https://controlroom.example.com";
    auth.oidc = {
      issuer = "https://id.example.com";
      clientIdFile = config.sops.secrets."controlroom/oidc_client_id".path; # or clientId = "…";
      clientSecretFile = config.sops.secrets."controlroom/oidc_client_secret".path;
      allowedGroups = [ "admin" ]; # and/or allowedSubjects
    };
    push.vapidPrivateKeyFile = config.sops.secrets."controlroom/vapid_key".path;
  };
}
```

| Option | Meaning |
| --- | --- |
| `listenAddress`, `port` | Where the server listens (default `127.0.0.1:8080`). A non-loopback address requires OIDC. |
| `publicUrl` | The bare https origin browsers use. It defines the OIDC redirect URI `<publicUrl>/auth/callback`, the Host allowlist and the expected Origin. Forwarded headers are never trusted. |
| `auth.mode` | `oidc` (default) or `dev-token` (loopback only; development and tests). |
| `auth.oidc.*` | `issuer`, `clientId` or `clientIdFile`, `clientSecretFile`, `allowedSubjects`, `allowedGroups`. The allow-list is re-checked on every request. |
| `push.vapidPrivateKeyFile`, `push.subject` | Web Push. The VAPID public key is derived from the private key. The subject defaults to `publicUrl`. |
| `settings` | Any other key of the TOML configuration, e.g. `settings.session_ttl_days = 14` (default 30, sliding). |
| `package` | Defaults to the flake's `controlroom-web` (the UI embedded). |

Secret options take paths **outside the Nix store**, such as sops-nix or agenix outputs. They
can stay root-only (`0400`): systemd reads them as root and hands them to the service with
`LoadCredential=`. The generated configuration names them by credential, so it holds no secret.

The service runs as a `DynamicUser` with `ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`,
`PrivateDevices`, `PrivateUsers`, `NoNewPrivileges`, an empty capability bounding set,
`RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX`, `SystemCallFilter=@system-service` (without
`@privileged` and `@resources`), `MemoryDenyWriteExecute` and more. `systemd-analyze security
controlroom` rates it about 1.1 ("OK"); what remains is network access, which it needs. It
restarts on failure, including while a credential file is still missing.

State lives in `/var/lib/private/controlroom` (`$STATE_DIRECTORY`): the database
`controlroom.sqlite`. On an impermanent root, persist that directory.

### The agent daemon: `services.controlroom.agent`

Enabled with `services.controlroom` (`agent.enable`, default on). Sessions run pi through the
`controlroom-pi` bundle on this server, with pi's builtin tools, each in its own directory
(`/var/lib/controlroom-agent/sessions/<id>/work`).

Sessions need a model provider. There are two ways to configure them, and they combine.

**In the UI: Settings › Models** (recommended to start with):

- **API keys** for Anthropic, OpenAI, Google (Gemini) and OpenRouter: *Add key*. The key goes
  from the browser to the agent daemon once and is never shown again (only its last four
  characters, when and from which device it was added).
- **Subscriptions** (Anthropic Claude Pro/Max, ChatGPT/Codex): *Sign in*. pi's own sign-in runs
  on the server; open the sign-in page, then paste the URL your browser ends on (it can't reach
  the server's callback listener) or enter the device code if the provider offers one. *Sign out*
  removes it.
- **Anthropic subscription tokens** (`sk-ant-oat…`, e.g. from `claude setup-token`): paste one
  into Anthropic's key field instead of signing in. It shows as *token set …abcd* and is used
  like a sign-in (`Authorization: Bearer`, with the headers pi sends for subscriptions), but as
  is: these tokens are long-lived and nothing refreshes them. When Anthropic stops accepting it
  (expired or revoked), *Test* says *HTTP 401: token rejected*; paste a new one with *Replace
  token*. A token pasted earlier, before controlroom told tokens from keys, is recognized
  automatically. Other providers and gateways refuse these tokens. A sign-in and a pasted token
  or key for the same provider exclude each other: remove one to add the other.
- **Custom gateways** (OpenAI-compatible): a name, the base URL (`https://…/v1`), its model ids,
  the key header (`Authorization: Bearer`, `x-api-key` or `api-key`) and the key.
- **Accounts** (e.g. a personal and a work subscription): *+ Account* on a preset or a gateway
  adds a named account (lowercase letters, digits and dashes) under it, with its own key, pasted
  token or sign-in: *Add key* or *Sign in* on the account's row. What was set up before is the
  provider's first account, named *default* (*Rename* it, e.g. to *personal*); nothing needs
  re-entering. For pi, each added account is a provider of its own (`anthropic-work`, chosen when
  it is added and kept on rename) with its provider's models, so the session header's model
  picker lists every model once per account (*Model · work*), switching account is switching
  model, and the header's usage line names the account (`… $0.420 work 12.0%/200k`). Each
  account's sign-in lives in its own directory (`models/accounts/<id>/auth.json`) and is refreshed
  there only. Each row shows what the server's sessions used through it (last 24 hours, 7 days,
  all time; deleted sessions no longer count). *Remove* on an account deletes it with its key or
  sign-in (and the defaults, if they named it). The defaults can name an account.
  A provider the server's config declares keeps its server credential (read-only) and can still
  get UI accounts next to it; an account never takes a server-declared provider's id.
- **Test** sends one cheap request (e.g. the model list) with the key or token, through the
  provider's route, and shows *ok* or the HTTP status. A sign-in's test gets its token as a
  session does (from the agent daemon's token broker, valid as long as a session asks for), so
  it can't pass while sessions fail.
- **Sign-ins stay fresh in the agent daemon.** It holds each sign-in's access token in memory
  and refreshes it about 15 minutes before it expires (pi's own refresh, under pi's
  `auth.json` lock); sessions get the cached token. A sign-in's row shows when its token was
  last refreshed, and *refresh failed* with *Sign-in needs attention: <reason>* while its
  refresh fails (it retries with a backoff). A session whose requests can't get their
  credential pins *<provider> sign-in needs attention* with a link here. Sign in again (or run
  `controlroom-agentd login`) to fix it: the agent daemon picks the new token up at once.
- **Defaults**: the provider, model and thinking level of new sessions, from the models pi
  offers with what is configured.

Changes apply to new launches. Agents outlive restarts of both services, so restarting
`controlroom` or `controlroom-agent` doesn't relaunch them; instead the agent daemon replaces a
running agent launched before a key, sign-in or route changed in Settings › Models right before
its next run, resuming its conversation with the same model, so nothing needs a manual restart.
It also restarts an agent once whose model requests fail at the connection level. Changes to the
server's own files (`credentials.toml` routes, `LoadCredential`) aren't tracked: use the
session's *⋯ › Restart agent* after them (it relaunches the agent with a fresh launch and resumes
its conversation; a running turn stops, after a confirm).
They are stored in `/var/lib/controlroom-agent/models/` (`keys.json` is mode
0600, `accounts/` 0700, readable by the agent user only) and logged by both services with the
device that made them, never with a key. An added account's models are pi's own model list of
its provider, fetched when Settings › Models is opened or changed (kept in
`models/definitions.json`); after a pi upgrade, open Settings › Models once to refresh it. Only the presets and gateways you add get credential routes from the UI, so
the proxy's allow-list stays deliberate.

**Declaratively, in Nix** (the alternative, or for what the UI shouldn't change):

```nix
services.controlroom.agent = {
  # credentials.toml: one credential route per model provider.
  credentialsConfig.routes = [
    {
      provider = "gateway";
      upstream = "https://llm.example.com";
      allow = [ "POST /v1/chat/completions" ];
    }
  ];
  # pi's models.json and settings.json in the agent dir (or manage them by hand: null).
  pi.models.providers.gateway = {
    baseUrl = "https://llm.example.com/v1";
    api = "openai-completions";
    apiKey = "!cat $CREDENTIALS_DIRECTORY/gateway"; # resolved by the agent daemon only
    models = [ { id = "some-model"; name = "Some model"; } ];
  };
  pi.settings = {
    defaultProvider = "gateway";
    defaultModel = "some-model";
  };
  credentials.gateway = config.sops.secrets."controlroom/gateway_key".path;
};
```

| Option | Meaning |
| --- | --- |
| `credentials` | Model API keys: name → a root-only file outside the store, loaded with `LoadCredential=`. `models.json` names them as `"!cat $CREDENTIALS_DIRECTORY/<name>"`; only the credential helper (`controlroom-agentd credential`) reads them, and a session's agent dir holds a placeholder (until the VM lane, pi runs unconfined as the agent daemon's user and can read the real ones). |
| `credentialsConfig` | `credentials.toml` (`crates/agentd/src/config/credentials.rs`): `routes`, `keep`, `oauth_claims`, …; `oauth_helper` and `models_helper` default to the bundle's. |
| `agents` | `agents.toml`; by default sessions run the bundle's `controlroom-pi` (add a keep-list with `agents.agents.pi.command = "controlroom-pi --keep …"`). |
| `pi.models`, `pi.settings` | pi's `models.json` and `settings.json`, installed into the agent dir at every start (`null`: left alone). Settings › Models keeps its own files, so these copies never wipe it. |
| `extraPackages` | More programs on the agent user's PATH. |
| `package`, `piBundle` | Default to the flake's `controlroom-agentd` and `controlroom-pi`. |

How the two combine: a provider is the **server's** when `credentialsConfig.routes` routes it,
`pi.models` defines it or pi's `auth.json` holds a key for it. The UI shows server providers
read-only ("from server config"), refuses keys and gateways under their names, and if one was
added before the server took the name, the server's wins and the UI shows the clash. The defaults
set in the UI win over `pi.settings`' `defaultProvider`, `defaultModel` and
`defaultThinkingLevel` (each new session gets them; the file itself is never rewritten). A
subscription signed in from the UI can use a route declared in `credentialsConfig.routes` (for a
provider pi can sign in to that isn't a preset).

It runs as the static user `controlroom-agent` with its state in `/var/lib/controlroom-agent`
(sessions, transcripts and pi's agent dir, including `auth.json`; persist and back it up with
the web server's state) and its configuration in `/etc/controlroom-agent`. `KillMode=process`
keeps running sessions alive across restarts and upgrades of the daemon. There is no
`MemoryDenyWriteExecute` (pi is Node) and no system call filter of its own. The daemon's
socket `/run/controlroom-agent/agentd.sock` is shared with the web server through the
`controlroom-agent` group, and `services.controlroom` points `agentd_socket` at it.

pi loads context files (`AGENTS.md`) and skills as it does anywhere: from the session's agent dir
and from its work directory and every directory above it. This is intentional (the agent's own
environment is its context), so an `AGENTS.md` above the daemon's state directory applies to
every session.

Each session gets its own agent dir with stand-ins, never the daemon's: a sign-in in the daemon's
agent dir (`controlroom-agentd login` below) reaches sessions only through a credential route,
i.e. a Settings › Models preset or account, or a `credentialsConfig.routes` entry. The daemon
removes provider keys (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, …: every variable pi reads a key
from) from its environment at startup, so put keys in Settings › Models or the agent dir's
`models.json` (e.g. `!cat $CREDENTIALS_DIRECTORY/<name>`), never in the unit's environment.

To sign in to a subscription from a terminal instead of the UI (pi asks for `/login <provider>`):

```sh
sudo -u controlroom-agent -i controlroom-agentd login <provider>
```

The agent daemon's CLI (`login`, `doctor`, `ctl`) run as `controlroom-agent` finds the daemon's
directories through `/etc/controlroom-agent/agentd.toml`, which the module installs; flags
(`--state-dir`, `--config-dir`, `--socket`) still override it. An unreadable or invalid file, or
one that disagrees with the service's directories, is an error rather than a fallback to
`~/.local/state`.

## 2. Secrets

Generate each secret once and store it with your secrets tool.

| Secret | Command | Notes |
| --- | --- | --- |
| VAPID private key | `openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256` | A PKCS#8 PEM key (multi-line; YAML block scalars work). Changing it invalidates every push subscription: each device has to turn push off and on again. |
| OIDC client id | `authelia crypto rand --length 72 --charset rfc3986` | Or any fixed name with `clientId`. |
| OIDC client secret | `authelia crypto hash generate pbkdf2 --variant sha512 --random --random.length 72 --random.charset rfc3986` | Prints the random secret (`Random Password`, for controlroom) and its hash (`Digest`, for Authelia's client registration). |

`authelia` is available with `nix shell nixpkgs#authelia`, and `openssl` with
`nix shell nixpkgs#openssl`.

## 3. Reverse proxy

Proxy the public name to the loopback listener. WebSockets (`/api/ws`) need nothing special.
For example, with Caddy:

```caddyfile
controlroom.example.com {
 reverse_proxy 127.0.0.1:8080
}
```

- The app is served at `/`; a path prefix is not supported.
- The Host must be `publicUrl`'s host. Requests for any other name (for example a second,
  internal name for the same proxy) are refused with `421`. `/healthz` is exempt, for probes.

## 4. Identity provider (Authelia)

Register a confidential client with PKCE:

```yaml
identity_providers:
  oidc:
    clients:
      - client_id: '<client id>'
        client_name: 'controlroom'
        client_secret: '<the pbkdf2 digest>'
        public: false
        authorization_policy: 'one_factor'
        require_pkce: true
        pkce_challenge_method: 'S256'
        redirect_uris:
          - 'https://controlroom.example.com/auth/callback'
        scopes: ['openid', 'profile', 'email', 'groups']
        response_types: ['code']
        grant_types: ['authorization_code']
        token_endpoint_auth_method: 'client_secret_basic'
        userinfo_signed_response_alg: 'none'
```

Prefer `allowedGroups`: Authelia's `sub` is an opaque identifier you only learn after a first
sign-in. The `groups` scope is requested whenever `allowedGroups` is set.

## 5. Phone: the installed app and push

1. Open the public URL in Safari and sign in.
2. Share › **Add to Home Screen**, then open controlroom from the Home Screen icon and sign in
   there too: the installed app has its own cookies.
3. **Settings › Notifications › Enable on this device** (iOS asks for permission only after a
   tap inside the installed app).

Notifications only carry metadata (the session's name and what it needs); tapping one opens the
session. When the server can't be reached from the phone, the app shows "can't reach server" and
retries.

## 6. Checks after deploying

```sh
systemctl status controlroom controlroom-agent
curl -fsS http://127.0.0.1:8080/healthz
systemd-analyze security controlroom
journalctl -u controlroom -u controlroom-agent -e
```

## 7. Upgrades and rollback

- The server is upgraded with the system. Running agents outlive restarts of both services.
- To roll the server back: `nixos-rebuild switch --rollback` (or boot the previous generation).
- Both stores are at schema version 1 and have no migrations yet: a server version with a
  different schema refuses to start ("delete the database file to start over", "delete the agent
  daemon's state to start over"). Moving to it means starting over:
  - delete or close every session in the UI, so that no agent runs (supervisors outlive the
    service; otherwise stop them with `pkill -u controlroom-agent -f 'controlroom-agentd
    supervise'`);
  - stop both services;
  - delete `/var/lib/private/controlroom/controlroom.sqlite` and, from
    `/var/lib/controlroom-agent`, `agent.sqlite` (with its `-wal` and `-shm` files),
    `sessions/` and `run/`. That deletes every session and transcript; keep `agent/` and
    `models/`;
  - after the upgrade, recreate tasks and schedules; devices sign in again and re-enable push.

  Model accounts and keys (Settings › Models) live in the agent daemon's state and stay.

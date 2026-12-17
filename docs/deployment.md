# Deploying controlroom

controlroom runs on **one always-on NixOS server** behind your reverse proxy and identity
provider: the web server (`controlroom-web`), which holds tasks, schedules and devices and serves
the UI; the accounts service (`controlroom-accounts`), which holds the model accounts; and the
agents, each a microVM whose agent daemon (`controlroom-agentd`) runs its pi sessions, with one
egress proxy per agent as its only way out.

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

The service runs as the static user `controlroom` (in the groups of the agents' sockets and the
accounts service's models socket) with `ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`,
`PrivateDevices`, `NoNewPrivileges`, an empty capability bounding set,
`RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX`, `SystemCallFilter=@system-service` (without
`@privileged` and `@resources`), `MemoryDenyWriteExecute` and more. `systemd-analyze security
controlroom` rates it about 1.1 ("OK"); what remains is network access, which it needs. It
restarts on failure, including while a credential file is still missing. The only process it
starts is `systemctl`, for the agents' VM units (polkit allows its user to start, stop and
restart exactly the declared ones).

State lives in `/var/lib/controlroom` (`$STATE_DIRECTORY`): the database
`controlroom.sqlite`. On an impermanent root, persist that directory.

### Agents: `services.controlroom.agents`

Each agent is a microVM declared in its own Nix file (architecture §14.1), with its own sessions,
disks, model accounts and egress. The controller reaches every declared agent; with none, the UI
says *No agent* and sessions can't be created. The server needs KVM. Two agents, each in its own
file, imported from the host's configuration:

```nix
# agents/agent-alpha.nix
{
  services.controlroom.agents.agent-alpha = {
    autostart = true;
    memory = 4096;
    models.accounts = [ "anthropic" "openai-codex" ]; # what it may use from Settings › Models
    egress.allow = [ "registry.npmjs.org" "*.github.com" ];
    pi.agentsMd = ''
      Work in the session's directory and commit as you go.
    '';
  };
}
```

```nix
# agents/agent-beta.nix
{ pkgs, ... }:
{
  services.controlroom.agents.agent-beta = {
    memory = 2048; # not started with the host: start it from its group in the session list
    idleStop = 120; # minutes without work before it sleeps (default 30; null: never)
    models.accounts = [ "anthropic-work" ];
    packages = [ pkgs.ripgrep ];
    forge = {
      upstream = "https://forge.example.com";
      secretFile = "/run/secrets/forge-token";
      allow = [ "GET /api/v1/**" "POST /api/v1/repos/*/*/pulls" ];
      gitName = "agent-beta";
      gitEmail = "agent-beta@example.com";
    };
  };
}
```

```nix
# configuration.nix
{ imports = [ ./agents/agent-alpha.nix ./agents/agent-beta.nix ]; }
```

With two or more agents, the session list is grouped by agent: each group's header shows the
agent's state (*Starting*, *Stopped*, *Sleeping*, *Failed* with its reason) and offers *Start*,
*Wake*, *Stop* and *Restart*; *New session* picks the agent and a session's header names its
agent. With one, the UI looks as it does without agents. Each agent has a page (**Settings ›
Agents**, or its group's header): its declaration (memory, vCPUs, model accounts, routes, allowed hosts), its session
settings and its egress log, with the refusals a toggle away. A call to a stopped agent says so
and offers *Start*. Nothing starts a stopped agent but the user. Every lifecycle action is logged
in the controller's journal with the device that made it. A session belongs to its agent for
good: calls about it, its schedules and its pushes go through that agent, and sessions of two
agents can never contact each other.

**Idle stop.** An agent without work for its `idleStop` minutes (default 30; `null` or 0: never)
is stopped to free its memory: it *sleeps*. Without work means no session starting, working or
waiting on a blocking request, nothing queued, no terminal open (in the browser or not: a shell
left running keeps it awake until it is closed with ×), and none of its schedules due within the
next two minutes (a schedule due later wakes it when due, so an hourly one doesn't keep it
awake). Anything addressed to it starts it again, a cold boot of several seconds: sending a
message, answering, opening its session, creating a session on it, opening a terminal, a
schedule's due time, or *Wake* in its group's header or on its page. The call waits for it (at
most a minute) and goes through; the open session says *Waking agent-beta…* meanwhile. Loading,
reloading or reconnecting the page never wakes an agent: a sleeping agent's open session keeps
what it showed (or offers *Load transcript*) until it is opened, sent to or loaded.
With one agent nothing else shows that it sleeps (**Settings › Agents** and its page do). An agent
that doesn't come back in time shows *Failed* ("it didn't wake in time") until it connects or is
restarted. Each idle stop and wake is logged in the controller's journal (`stopping the agent: it
is idle`, `waking the agent`); a sleeping agent stays asleep across a controller restart (also
one while it wakes), with its last models in **Settings › Models**, and is never confused with
one the user stopped. Its VM is cold-booted: `/home` and
`/var/lib/controlroom` (sessions and transcripts) stay, running shells and the terminals'
scrollback don't.

Inside the VM the agent daemon runs as `controlroom` (state on its own volume,
`/var/lib/controlroom`) and starts pi as `agent`, with pi's builtin tools and no capability.
`agent` has passwordless sudo: the VM is the boundary, not the user. A session works in
`~/work/<name>-<id8>` by default, or in the directory given in *New session › Directory*
(absolute or under `~/`). pi's agent dir is `/home/agent/.pi/agent`: the agent's `pi.settings`,
`AGENTS.md` and skills, with the accounts it may use. pi loads context files and skills as it
does anywhere, from there and from the work directory and every directory above it.

### Model accounts: the accounts service

`controlroom-accounts` holds every model account (user `controlroom-accounts`, state in
`/var/lib/controlroom-accounts`, 0700: persist and back it up with the web server's state). It
gives an agent's egress the key or token of each account the agent declares (`models.accounts`),
and the agent's pi only stand-ins: no agent ever holds a real credential. Configure accounts in
the UI: **Settings › Models**.

- **API keys** for Anthropic, OpenAI, Google (Gemini) and OpenRouter: *Add key*. The key goes
  from the browser to the accounts service once and is never shown again (only its last four
  characters, when and from which device it was added).
- **Subscriptions** (Anthropic Claude Pro/Max, ChatGPT/Codex): *Sign in*. pi's own sign-in runs
  on the server; open the sign-in page, then paste the URL your browser ends on (it can't reach
  the server's callback listener) or enter the device code if the provider offers one. *Sign out*
  removes it. From a terminal instead (pi asks for `/login <provider>`):

  ```sh
  sudo -u controlroom-accounts controlroom-accounts login <provider>
  ```

- **Anthropic subscription tokens** (`sk-ant-oat…`, e.g. from `claude setup-token`): paste one
  into Anthropic's key field instead of signing in. It shows as *token set …abcd* and is used
  like a sign-in, but as is: these tokens are long-lived and nothing refreshes them. When
  Anthropic stops accepting it, *Test* says *HTTP 401: token rejected*; paste a new one with
  *Replace token*. Other providers and gateways refuse these tokens. A sign-in and a pasted token
  or key for the same provider exclude each other: remove one to add the other.
- **Custom gateways** (OpenAI-compatible): a name, the base URL (`https://…/v1`), its model ids,
  the key header (`Authorization: Bearer`, `x-api-key` or `api-key`) and the key. An agent
  declares a gateway by its name.
- **Accounts** (e.g. a personal and a work subscription): *+ Account* on a preset or a gateway
  adds a named account (lowercase letters, digits and dashes) under it, with its own key, pasted
  token or sign-in. The provider itself is its first account, *default* (*Rename* it). For pi,
  each added account is a provider of its own (`anthropic-work`, chosen when it is added and kept
  on rename; declare that id in an agent's `models.accounts`) with its provider's models, so the
  session header's model picker lists every model once per account (*Model · work*). Each row
  shows what sessions used through it (last 24 hours, 7 days, all time).
- **Test** sends one cheap request (e.g. the model list) through the provider's route, with the
  key or the token the egress would get, and shows *ok* or the HTTP status.
- **Sign-ins stay fresh in the accounts service.** It holds each sign-in's access token in
  memory and refreshes it about 15 minutes before it expires (pi's own refresh, under pi's
  `auth.json` lock). A sign-in's row shows when its token was last refreshed, and *Sign-in needs
  attention: <reason>* while its refresh fails (it retries with a backoff). A session whose model
  calls can't get their credential shows *<provider> sign-in needs attention*, and isn't
  restarted. Sign in again to fix it: the next request gets the new token.
- **Defaults**: the provider, model and thinking level of new sessions, from the models the
  agent's pi offers with its accounts.

Keys and sign-ins are injected by the agent's egress on each request, so a new key or token
applies at once. A new account, gateway or default changes the agent's pi files: the agent
daemon replaces a running agent launched before such a change right before its next run,
resuming its conversation with the same model, so nothing needs a manual restart. Changes are
stored in `/var/lib/controlroom-accounts/models/` (`keys.json` 0600, `accounts/` 0700) and logged
by the web server and the accounts service with the device that made them, never with a key.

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
systemctl status controlroom controlroom-accounts 'microvm@*' 'controlroom-egress-*'
curl -fsS http://127.0.0.1:8080/healthz
systemd-analyze security controlroom controlroom-accounts
journalctl -u controlroom -u controlroom-accounts -e
```

## 7. Upgrades and rollback

- The server is upgraded with the system. Running agents outlive restarts of the web server and
  the accounts service; a host switch never restarts an agent's VM. When an agent's declaration
  changed, its page (and its group's menu) shows *Update waiting*, and the controller restarts
  the agent on its new configuration as soon as none of its sessions is busy and nothing is
  queued (at once when the running guest's agent daemon can't talk to the new controller).
  *Restart* applies it at once. A restart keeps the agent's home, its agent daemon's state and pi's sessions; a run
  cut off by a restart is sent again once.
- To roll the server back: `nixos-rebuild switch --rollback` (or boot the previous generation).
- The stores are at schema version 1 and have no migrations yet: a version with a different
  schema refuses to start ("delete the database file to start over", "delete the agent daemon's
  state to start over"). Moving to it means starting over:
  - delete or close every session in the UI, so that no agent runs;
  - stop `controlroom` and the agents (`systemctl stop 'microvm@*'`);
  - delete `/var/lib/controlroom/controlroom.sqlite` and, in each agent's VM, the agent daemon's
    state (`/var/lib/controlroom`: `agent.sqlite` with its `-wal` and `-shm` files, `sessions/`
    and `run/`). That deletes every session and transcript;
  - after the upgrade, recreate tasks and schedules; devices sign in again and re-enable push.

  Model accounts and keys (Settings › Models) live in the accounts service's state and stay.

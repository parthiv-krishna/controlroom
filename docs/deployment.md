# Deploying controlroom

controlroom runs on **one always-on NixOS server** behind your reverse proxy and identity
provider:

- the web server (`controlroom-web`, unit `controlroom`), which holds tasks, schedules and devices,
  serves the UI and manages the agents;
- the accounts service (`controlroom-accounts`), which holds the model accounts;
- the agents, each a microVM (`microvm@<agent>`) whose agent daemon (`controlroom-agentd`) runs its
  pi sessions, with one egress proxy per agent (`controlroom-egress-<agent>`) as its only way out.

The examples use `controlroom.example.com` for the app, `id.example.com` for the identity
provider (Authelia here), `devbox` for the host, `alice` for the user and `agent-alpha` for an
agent. Adapt them. The example files below are `nix/examples/` in the repository; the
`module-eval` check evaluates them as shown here.

## 1. The host

- **NixOS on x86_64-linux** (what the tests run on).
- **KVM:** `/dev/kvm`, i.e. hardware virtualization enabled and the `kvm-intel` or `kvm-amd` module
  loaded (a NixOS hardware configuration usually has it). Nested virtualization is needed only
  to run controlroom's own VM tests, not to deploy it.
- **Memory:** each agent's VM takes its `memory` plus up to 512 MiB for its VMM (the unit's
  `MemoryMax`); an agent that sleeps (idle stop, §3) takes none. The web server and the accounts
  service are small, and protected from the OOM killer (`OOMScoreAdjust=-500`).
- **The clock source:** an agent's VM keeps its clock with `ptp_kvm`, which needs the host's
  clock source to be the TSC: `cat /sys/devices/system/clocksource/clocksource0/current_clocksource`
  says `tsc` on most hardware. A host that is itself a VM may need `boot.kernelParams = [
  "clocksource=tsc" "tsc=reliable" ]`. Without it a guest has no `/dev/ptp0` and its clock drifts.
- **btrfs (optional):** when `/var/lib/microvms` is on btrfs, each agent's volumes are a
  subvolume, so `btrfs subvolume snapshot` takes an agent's disks at once.

## 2. The flake and the host's configuration

Add controlroom to the host's flake and import its module, `nixosModules.default`, which brings
microvm.nix's host module and controlroom's packages:

```nix
# flake.nix: the host's flake.
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # No `inputs.nixpkgs.follows`: controlroom pins the pi it is validated against.
    controlroom.url = "git+https://git.example.com/alice/controlroom?ref=main";
  };

  outputs =
    { nixpkgs, controlroom, ... }@inputs:
    {
      nixosConfigurations.devbox = nixpkgs.lib.nixosSystem {
        system = "x86_64-linux";
        # The agents' files use `inputs.nixpkgs` (their `nix` command's `nixpkgs`).
        specialArgs = { inherit inputs; };
        modules = [
          # services.controlroom, with microvm.nix's host module and controlroom's packages.
          controlroom.nixosModules.default
          ./configuration.nix
        ];
      };
    };
}
```

The host's configuration enables the web server and imports each agent's file:

```nix
# configuration.nix: the host's NixOS configuration (next to its hardware and other services).
{
  # Each agent in its own file.
  imports = [ ./agents/agent-alpha.nix ];

  services.controlroom = {
    enable = true;
    # The default listener: loopback, behind the reverse proxy below.
    listenAddress = "127.0.0.1";
    port = 8080;
    publicUrl = "https://controlroom.example.com";
    auth.oidc = {
      issuer = "https://id.example.com";
      clientId = "controlroom";
      # Secrets are root-only files outside the Nix store (sops-nix, agenix or any other tool).
      clientSecretFile = "/run/secrets/controlroom/oidc-client-secret";
      # Members of `controlroom` sign in; those of `controlroom-admins` too, and they manage the
      # model accounts (Settings › Models) and the agents without an access list.
      allowedGroups = [ "controlroom" ];
      adminGroups = [ "controlroom-admins" ];
    };
    push.vapidPrivateKeyFile = "/run/secrets/controlroom/vapid-key";
  };

  # TLS and the public name: any reverse proxy to 127.0.0.1:8080 (WebSockets included).
  services.caddy = {
    enable = true;
    virtualHosts."controlroom.example.com".extraConfig = ''
      reverse_proxy 127.0.0.1:8080
    '';
  };
}
```

| Option | Meaning |
| --- | --- |
| `listenAddress`, `port` | Where the server listens (default `127.0.0.1:8080`). A non-loopback address requires OIDC. |
| `publicUrl` | The bare https origin browsers use. It defines the OIDC redirect URI `<publicUrl>/auth/callback`, the Host allowlist and the expected Origin. Forwarded headers are never trusted. |
| `auth.mode` | `oidc` (default) or `dev-token` (loopback only; development and tests). The dev-token identity is one admin: it sees only the agents without an `access` list. |
| `auth.oidc.*` | `issuer`, `clientId` or `clientIdFile`, `clientSecretFile`; who signs in: `allowedSubjects`, `allowedGroups` (users) and `adminSubjects`, `adminGroups` (admins, who may sign in too). Both are re-checked on every request (§3, *Users and sharing*). |
| `push.vapidPrivateKeyFile`, `push.subject` | Web Push. The VAPID public key is derived from the private key. The subject defaults to `publicUrl`. |
| `settings` | Any other key of the TOML configuration, e.g. `settings.session_ttl_days = 14` (default 30, sliding). |
| `package`, `accounts.package`, `accounts.piBundle`, `agentHost.*` | The packages; `nixosModules.default` sets them to the flake's own. |
| `agents.<name>` | The agents (§3). |

The web server runs as the static user `controlroom` (in the groups of the agents' sockets and
the accounts service's models socket) with `ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`,
`PrivateDevices`, `NoNewPrivileges`, an empty capability bounding set,
`RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX`, `SystemCallFilter=@system-service` (without
`@privileged` and `@resources`), `MemoryDenyWriteExecute` and more. `systemd-analyze security
controlroom` rates it about 1.1 ("OK"); what remains is network access, which it needs. It
restarts on failure, including while a credential file is still missing. The only process it
starts is `systemctl`, for the agents' VM units: polkit allows its user to start, stop and
restart exactly the declared ones.

## 3. Agents

Each agent is a microVM declared in its own Nix file, with its own sessions, disks, model
accounts and egress (architecture §11, §14.1). Sessions, files and accounts never cross agents.
This file declares one with everything an agent can have:

```nix
# agents/agent-alpha.nix: one agent, a microVM with its own disks, accounts and egress.
{ inputs, pkgs, ... }:
{
  services.controlroom.agents.agent-alpha = {
    # Resources: RAM in MiB (about 280 per concurrent pi session, plus the guest's base),
    # virtual CPUs, and the /home volume in MiB.
    memory = 4096;
    vcpus = 4;
    homeSize = 32768;
    # Minutes without work before controlroom stops the VM (it sleeps; anything addressed to
    # it starts it again); null: never.
    idleStop = 60;

    # Who may use it (its sessions, terminals and egress log, and so its accounts and routes):
    # OIDC subjects and groups. Without `access`, only admins may.
    access = {
      users = [ "alice" ];
      groups = [ "controlroom" ];
    };

    # The model accounts it may use, by name, as set up in Settings › Models.
    models.accounts = [
      "anthropic"
      "openai-codex"
    ];

    # The forge, through its service account: clone, push branches, open pull requests.
    forge = {
      upstream = "https://forge.example.com";
      secretFile = "/run/secrets/agent-alpha/forge-token";
      allow = [
        "GET /*/*.git/info/refs"
        "POST /*/*.git/git-upload-pack"
        "POST /*/*.git/git-receive-pack"
        "GET /api/v1/**"
        "POST /api/v1/repos/*/*/pulls"
      ];
      gitName = "agent-alpha";
      gitEmail = "agent-alpha@example.com";
    };

    routes = {
      # A read-only HTTP API, at http://api.internal in the VM.
      api = {
        upstream = "https://api.example.com";
        methods = [ "GET" ];
        allow = [ "GET /api/v1/**" ];
        secretFile = "/run/secrets/agent-alpha/api-token";
      };
      # A binary cache, at http://cache.internal in the VM.
      cache = {
        upstream = "https://cache.example.com";
        methods = [
          "GET"
          "HEAD"
        ];
      };
    };
    substituters = [ "http://cache.internal" ];
    trustedPublicKeys = [ "cache.example.com-1:zg/x8JGMgkdbbhKPIdqQqCkcosGx3IQQiHpKEgjn+Oc=" ];
    nixpkgs = inputs.nixpkgs;

    # HTTPS hosts it may reach directly (CONNECT, port 443 unless given).
    egress.allow = [
      "packages.example.org"
      "*.example.net"
    ];

    packages = [
      pkgs.ripgrep
      pkgs.nodejs
    ];
    pi = {
      settings.defaultThinkingLevel = "medium";
      agentsMd = ''
        Work in the session's directory and commit as you go.
        Clone repositories from http://forge.internal; open pull requests there.
      '';
    };
  };
}
```

- **Resources:** `memory` (MiB), `vcpus`, and the volumes `homeSize` (`/home`: the agent's home,
  its work directories and pi's sessions), `stateSize` (`/var/lib/controlroom`: the agent daemon's
  state, default 1 GiB) and `storeOverlaySize` (the writable layer over the host's store,
  recreated at every start, default 8 GiB).
- **`models.accounts`:** the accounts of Settings › Models (§5) the agent may use, by name. Each
  is served to the agent at `<account>.models.internal`, where its egress injects the real key or
  token; the agent's pi holds stand-ins only. An account that isn't set up yet (no such account,
  or no key or sign-in) is marked *Not set up* on the agent's page, and its models aren't offered.
- **`forge`:** the forge's service account for this agent: a route at `forge.internal` whose
  token the egress sets (`Authorization: token …` by default), and the agent's git identity.
  The agent clones from `http://forge.internal/<owner>/<repo>.git`, pushes branches and opens
  pull requests through the API; the `allow` rules (`METHOD path-glob`, default-deny) are all it
  may do with the token. Give the account only the repositories it needs, and protect the
  branches it must not push to on the forge.
- **`routes.<name>`:** an HTTP API at `<name>.internal` (or `host`), forwarded to `upstream`
  with the secret from `secretFile` in `header` (`format`, default `Bearer {}`). With
  `methods = [ "GET" ]` and `GET` rules it is read-only. A route without a secret passes the
  agent's own headers, like the binary cache here, which `substituters` and `trustedPublicKeys`
  point the guest's Nix at (`nixpkgs`: what `nixpkgs` means to its `nix` command).
- **`egress.allow`:** hosts the agent may reach directly (`CONNECT host[:port]`, 443 by default;
  `*.domain` for subdomains). TLS passes through uninspected. Private, loopback and other local
  networks, and the host's own addresses, stay closed whatever the list says
  (`egress.denyNetworks` changes the networks). Cleartext HTTP to anything that isn't a route is
  refused. Every request is logged (§10).
- **`access`:** who may use the agent: OIDC subjects (`users`) and groups (`groups`). Without
  it, only admins may (below). With `groups`, every sign-in asks for the user's groups (§7).
- **`idleStop`:** minutes without work before the VM is stopped (below).
- **`packages`, `modules`:** the guest's packages and extra NixOS modules. The guest has `git`
  and `curl`; tools it should keep belong here, not in an install inside the VM (only `/home`
  and `/var/lib/controlroom` persist).
- **`pi.settings`, `pi.agentsMd`, `pi.skills`:** pi's settings, `AGENTS.md` and skills for every
  session of the agent.
- **`autostart`:** start with the host (default off: controlroom starts it when something needs
  it, §3 below).

Everything in a Nix file lands in the Nix store, which every agent's VM can read: never put a
secret in one (use `secretFile`), and don't rely on one agent's configuration staying private
from another, nor on who may use each agent (its `access`, in the agent manifest).

Declare more agents the same way, one file each, imported from the host's configuration. Agent
names match `^[a-z][a-z0-9-]{0,20}$`. With none, the UI says *No agents* and sessions can't be
created.

**In the UI.** With two or more agents, the session list is grouped by agent: each group's
header shows the agent's state (*Starting*, *Stopped*, *Sleeping*, *Failed* with its reason) and
offers *Start*, *Wake*, *Stop* and *Restart*; *New session* picks the agent and a session's
header names its agent. With one, the UI looks as it does without agents. Each agent has a page
(**Settings › Agents**, or its group's header): its declaration (memory, vCPUs, model accounts,
routes, allowed hosts), its session settings, its checks and its egress log, with the refusals a
toggle away, and a *Terminal*: a login shell as the VM's user `agent` (passwordless sudo). A call
to an agent you stopped says so and offers *Start*: an agent you stopped stays stopped until you
start it. Any other agent whose VM doesn't run (never started, after a host reboot, or idle)
*sleeps*, and anything addressed to it starts it (below).
Every lifecycle action is logged in the controller's journal with the user and the device that
made it.

**Idle stop.** An agent without work for its `idleStop` minutes (default 30; `null` or 0: never)
is stopped to free its memory: it *sleeps*. Without work means no session starting, working or
waiting on a blocking request, nothing queued, no terminal open (in the browser or not: a shell
left running keeps it awake until it is closed with ×), and none of its schedules due within the
next two minutes (a schedule due later wakes it when due, so an hourly one doesn't keep it
awake). Anything addressed to it starts it again, a cold boot of several seconds: sending a
message, answering, opening its session, creating a session on it, opening a terminal, a
schedule's due time, or *Wake* in its group's header or on its page. The call waits for it (at
most a minute) and goes through; the open session says *Waking agent-alpha…* meanwhile. Loading,
reloading or reconnecting the page never wakes an agent: a sleeping agent's open session keeps
what it showed (or offers *Load transcript*) until it is opened, sent to or loaded. An agent
that doesn't come back in time shows *Failed* ("it didn't wake in time") until it connects or is
restarted. Each idle stop and wake is logged in the controller's journal (`stopping the agent: it
is idle`, `waking the agent`); an agent you stopped stays stopped across a controller or host
restart (unless `autostart` boots it with the host). Its VM is cold-booted: `/home` and
`/var/lib/controlroom` (sessions and transcripts) stay, running shells and the terminals'
scrollback don't.

**Users and sharing.** Everyone the identity provider signs in is a *user*, by their OIDC
subject: `allowedSubjects` and `allowedGroups` admit users, `adminSubjects` and `adminGroups`
admins (who are users too). Each user has their own devices, push subscriptions, notification
settings, read marks and task board. An agent is used by the users its `access` lists, by
subject or by group; it is shared whole: every member sees and runs its sessions, answers its
requests, edits its todos and schedules (a schedule records who made it), opens its terminals,
reads its egress log and starts, stops and restarts it. Using an agent is using what its
credentials can do (its forge account, its HTTP APIs, its model accounts): share an agent only
with users you would give those to. An agent without `access` is the admins' only; an admin
isn't a member of an agent with an `access` list unless listed. Admins alone manage the model
accounts (**Settings › Models**, which others don't see; it lists the models of the admin's own
agents, and each account's usage over every agent); an agent uses the accounts its file declares,
whoever prompts it. Admins are who their latest sign-in says: one signed in again without the
admin group is no admin on older logins either. A user taken off the sign-in lists (at the next
start) may use no agent: nothing of one reaches them, pushes included. A user sees nothing of the agents they may not use (with none,
the UI says *No agents shared with you*); an agent that may have more than one user says whom it
is shared with on its page. Access is re-checked on every call: a changed `access` (a host
switch) or a user's groups at their next sign-in take effect at once, live in their open tabs.
The journal names the user, with their device, for every lifecycle action, session created,
schedule change, terminal and Settings › Models change. In `dev-token` mode the one
development identity is an admin and sees only the agents without `access`.

**Inside the VM** the agent daemon runs as `controlroom` (state on its own volume,
`/var/lib/controlroom`) and starts pi as `agent`, with pi's builtin tools and no capability.
`agent` has passwordless sudo: the VM is the boundary, not the user. A session works in
`~/work/<name>-<id8>` by default, or in the directory given in *New session › Directory*
(absolute or under `~/`). pi's agent dir is `/home/agent/.pi/agent`: the agent's `pi.settings`,
`AGENTS.md` and skills, with the accounts it may use. pi loads context files and skills as it
does anywhere, from there and from the work directory and every directory above it.

## 4. Secrets

Secret options take **paths to files outside the Nix store**, readable by root only (`0400`):
the outputs of sops-nix, agenix or any other secrets tool, or files you put there yourself.
systemd reads them as root and hands them to the one service that needs them with
`LoadCredential=`; the generated configurations name them by credential, so the store holds no
secret.

| Secret | Option | Notes |
| --- | --- | --- |
| OIDC client secret | `auth.oidc.clientSecretFile` | `clientIdFile` too, if your client id is generated. |
| VAPID private key | `push.vapidPrivateKeyFile` | `openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256` (a PKCS#8 PEM key; YAML block scalars work). Changing it invalidates every push subscription: each device has to turn push off and on again. |
| An agent's forge token, API keys | `agents.<a>.forge.secretFile`, `agents.<a>.routes.<name>.secretFile` | Only that agent's egress gets it. After rotating one: `systemctl reload controlroom-egress-<a>` (no restart of the agent). A file missing when the egress starts keeps it from starting. |

Model keys and sign-ins are not files: they live in the accounts service (§5).

For the OIDC client with Authelia (§7): `authelia crypto rand --length 72 --charset rfc3986`
makes a client id, and `authelia crypto hash generate pbkdf2 --variant sha512 --random
--random.length 72 --random.charset rfc3986` a client secret (`Random Password`, for controlroom)
with its hash (`Digest`, for Authelia's client registration). `nix shell nixpkgs#authelia` and
`nix shell nixpkgs#openssl` provide the tools.

## 5. Model accounts: the accounts service

`controlroom-accounts` holds every model account (user `controlroom-accounts`, state in
`/var/lib/controlroom-accounts`, 0700). It gives an agent's egress the key or token of each
account the agent declares (`models.accounts`), and the agent's pi only stand-ins: no agent
ever holds a real credential. Admins configure accounts in the UI: **Settings › Models**.

- **API keys** for Anthropic, OpenAI, Google (Gemini) and OpenRouter: *Add key*. The key goes
  from the browser to the accounts service once and is never shown again (only its last four
  characters, when and from which device it was added).
- **Subscriptions** (Anthropic Claude Pro/Max, ChatGPT/Codex): *Sign in*. pi's own sign-in runs
  on the server; open the sign-in page, then paste the URL your browser ends on (it can't reach
  the server's callback listener) or enter the device code if the provider offers one. *Sign out*
  removes it. From a terminal on the host instead (pi starts; sign in with `/login <provider>`,
  then `/quit`):

  ```sh
  sudo su -s /bin/sh -l controlroom-accounts -c 'controlroom-accounts login <provider>'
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
  shows what sessions used through it (last 24 hours, 7 days, all time) and, with two or more
  agents, which agents may use it.
- **Test** sends one cheap request (e.g. the model list) through the provider's route, with the
  key or the token the egress would get, and shows *ok* or the HTTP status.
- **Sign-ins stay fresh in the accounts service.** It holds each sign-in's access token in
  memory and refreshes it about 15 minutes before it expires (pi's own refresh, under pi's
  `auth.json` lock). A sign-in's row shows when its token was last refreshed, and *Sign-in needs
  attention: <reason>* while its refresh fails (it retries with a backoff). A session whose model
  calls can't get their credential shows *<provider> sign-in needs attention*, and isn't
  restarted. Sign in again to fix it: the next request gets the new token.
- **Defaults**: the provider, model and thinking level of new sessions, from the models the
  agents' pi offers with their accounts.

Keys and sign-ins are injected by the agent's egress on each request, so a new key or token
applies at once. A new account, gateway or default changes the agent's pi files: the agent
daemon replaces a running agent launched before such a change right before its next run,
resuming its conversation with the same model, so nothing needs a manual restart. Changes are
stored in `/var/lib/controlroom-accounts/models/` (`keys.json` 0600, `accounts/` 0700) and logged
by the web server and the accounts service with the device (and the web server with the user)
that made them, never with a key.

## 6. Reverse proxy

The example's Caddy proxies the public name to the loopback listener; any reverse proxy that
terminates TLS will do. WebSockets (`/api/ws`, `/api/stream/terminal/…`) need nothing special.

- The app is served at `/`; a path prefix is not supported.
- The Host must be `publicUrl`'s host. Requests for any other name (for example a second,
  internal name for the same proxy) are refused with `421`. `/healthz` is exempt, for probes.

## 7. Identity provider (Authelia)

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

Prefer groups (`allowedGroups`, `adminGroups`, and an agent's `access.groups`): Authelia's `sub`
is an opaque identifier you only learn after a first sign-in. The `groups` scope is requested
whenever `allowedGroups` or `adminGroups` is set, or an agent's `access.groups` is (also with
`allowedSubjects` alone), and so are userinfo's groups when the ID token has none. A user's groups are those of their latest
sign-in: after changing them in the identity provider, the user signs in again.

## 8. Phone: the installed app and push

1. Open the public URL in Safari and sign in.
2. Share › **Add to Home Screen**, then open controlroom from the Home Screen icon and sign in
   there too: the installed app has its own cookies.
3. **Settings › Notifications › Enable on this device** (iOS asks for permission only after a
   tap inside the installed app).

Notifications only carry metadata (the session's name, what it needs and, with two or more
agents, its agent); tapping one opens the session. When the server can't be reached from the
phone, the app shows "can't reach server" and retries.

## 9. Checks after deploying

```sh
systemctl status controlroom controlroom-accounts 'microvm@*' 'controlroom-egress-*'
curl -fsS http://127.0.0.1:8080/healthz
systemd-analyze security controlroom controlroom-accounts
journalctl -u controlroom -u controlroom-accounts -e
```

Then sign in as an admin, add a model account in **Settings › Models**, and start a session on an
agent:
its page shows the agent *Running* and its checks.

## 10. Troubleshooting

- **The journal.** On the host: `controlroom` (the web server and the agent manager: agent
  states, lifecycle actions, idle stops and wakes, restarts for a new configuration),
  `controlroom-accounts` (sign-ins and refreshes), `microvm@<a>` (the VM's console and boot),
  `microvm-virtiofsd@<a>` (its store share) and `controlroom-egress-<a>` (every request, as in the
  egress log). In an agent's VM (its *Terminal*, then `sudo journalctl -u …`):
  `controlroom-agentd` (sessions, pi launches, models) and `controlroom-vmbridge` (the way to
  the egress).
- **The egress log.** What the agent tried to reach and what was refused: the agent's page ›
  *Egress log* (*Denied only* for the refusals), or on the host
  `/var/log/controlroom-egress/<a>/egress.jsonl` and its rotated files, one JSON line per request
  (e.g. `jq -c 'select(.decision == "denied")'`). A refusal names its reason: not on the
  allowlist, a denied network, a route's method or path rule, an account the agent doesn't
  declare. A `503` with reason `credential problem: …` is a key, token or secret that couldn't be
  had: see the account in Settings › Models, or the route's `secretFile`.
- **The doctor.** The agent's page › *Checks* lists its daemon's checks (pi and its
  configuration); in its VM, `sudo -u controlroom controlroom-agentd doctor --human` prints them.
- **An agent that doesn't start:** `systemctl status microvm@<a>` and its journal (KVM missing,
  not enough memory); the agent's state on its page says why it failed.
- **A guest's clock:** in its VM, `chronyc tracking` names `PHC0` as its reference; if not, see
  the clock source in §1.

## 11. Backups, upgrades and rollback

**Back up** (and, on an impermanent root, persist):

- `/var/lib/controlroom`: the web server's database (`controlroom.sqlite`: tasks, schedules,
  devices, push subscriptions, which agent owns each session);
- `/var/lib/controlroom-accounts`: the model accounts, keys and sign-ins;
- `/var/lib/microvms/<a>/volumes`: each agent's disks, `home.img` (`/home`: its work and pi's
  sessions) and `state.img` (the agent daemon's sessions and transcripts). The store overlay
  image there is scratch. Copy them while the agent is stopped or sleeping, or take a btrfs
  snapshot of the directory (§1).

**Upgrades.** The server is upgraded with the system. Running agents outlive restarts of the web
server and the accounts service, and a host switch never restarts an agent's VM. When an agent's
declaration changed, its page (and its group's menu) shows *Update waiting*, and the controller
restarts the agent on its new configuration at a safe point: as soon as none of its sessions is
busy and nothing is queued (at once when the running guest's agent daemon can't talk to the new
controller). *Restart* applies it at once. A restart keeps the agent's home, its agent daemon's
state and pi's sessions; a run cut off by a restart is sent again once. To roll the server back:
`nixos-rebuild switch --rollback` (or boot the previous generation); agents follow at their next
safe point the same way.

**Schemas.** The stores are at schema version 1, with no migrations: a version with a different
schema refuses to start ("delete the database file to start over", "delete the agent daemon's
state to start over"). Moving to it means starting over:

- delete or close every session in the UI, so that no agent runs;
- stop `controlroom` and the agents (`systemctl stop 'microvm@*'`);
- delete `/var/lib/controlroom/controlroom.sqlite` and each agent's
  `/var/lib/microvms/<a>/volumes/state.img` (recreated empty at the agent's next start). That
  deletes every session and transcript; the agents' homes stay;
- after the upgrade, recreate tasks and schedules; devices sign in again and re-enable push.

Model accounts and keys (Settings › Models) live in the accounts service's state and stay.

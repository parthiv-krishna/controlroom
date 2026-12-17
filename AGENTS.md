# AGENTS.md

controlroom is a self-hosted web app for supervising pi coding-agent sessions, run on one server.
**The build spec is `docs/architecture.html`.** Read the sections relevant to your workstream before writing code.

## Scope decisions

- **pi only, for now.** Other harnesses over ACP are later (spec §17): until then no AcpDriver, no pi-acp, no ACP
  fixtures or fake-agent ACP mode. The `Driver` trait stays (PiDriver plus FakeDriver for tests). What else is later
  (jobs, subagents and the mailbox, memory snapshots, file browsing, ...) is listed there too; don't build it unasked.
- **Agents are microVMs.** Each agent is declared in its own Nix file and runs as a microVM (no NIC, vsock only) whose
  only way out is its egress proxy, which injects credentials on declared routes (spec §3, §11). The agent daemon runs
  inside, and pi as the VM's user `agent` with its builtin tools. Model accounts live in the accounts service on the
  host; an agent only ever holds stand-ins.
- **The UI reimplements the functionality of the design mockup** (`controlroom-artifacts/design/mockup-src`), not its code.
  The mockup and its fake backend contain shortcuts; write clean, idiomatic code.
- **No use-case terminology.** How someone deploys controlroom is a usage detail, not a design input. Code, tests,
  docs, UI copy and commit messages describe the product generically ("agents", "an HTTP API", "a log service"),
  never a particular deployment's purpose or tools: no `homelab`, `loki`, `prometheus`, `grafana`, `logql` and the
  like. Test doubles are named for their role (`mock_http_api`, `mock_forge`), not for a product they imitate.
- **Ports from the prototype** (`../controlroom-old`) are reviewed, adapted and fixed, never copied wholesale.
  The prototype reviews (`controlroom-artifacts/reviews/*.final.md`) list the bugs that must not come back (spec §16).

## Repository layout

```text
crates/protocol      wire types, tolerant decoding, TS export (owns web/src/lib/protocol)
crates/transcript    record format, writer, reader/tail, seq index
crates/supervisor    detached per-process pipe and its socket protocol
crates/drivers       Driver trait, PiDriver, FakeDriver
crates/runtime       session runtime library (no sockets; IO via traits)
crates/credentials   shared by host and guest: stand-ins, pi's agent dir, the preset table, credential routes and
                     their path rules, the credentials socket's messages
crates/accounts      bin controlroom-accounts (the accounts service: model accounts, sign-ins, token broker,
                     probes; its models socket and credentials socket)
crates/agentd        bin controlroom-agentd (the agent daemon in an agent's VM: pi sessions as `agent`)
crates/egress        bin controlroom-egress (one agent's egress proxy)
crates/vsock         vsock ports, the hybrid vsock handshake; bins controlroom-vmbridge (the guest's egress bridge) and
                     controlroom-vmnotify (the VM unit's notification filter)
crates/controller    client store, hub, UI API, attention, scheduler, the agent manager (lifecycle, upgrades, idle stop),
                     agent daemon links, terminal streams, the egress log reader, the accounts client
crates/web           bin controlroom-web (axum shell: auth, hardening, WebSockets, terminal streams, push)
crates/fake-agent    scriptable fake pi-RPC agent
crates/fixture-tool  records and sanitizes pi-RPC transcripts
crates/e2e           end-to-end tests: the controller with the real agent daemon and accounts service (test-only)
extensions/pi        @controlroom/pi, the pi extension (ask_user, todo, notify_user)
web/                 Svelte 5 SPA (e2e/: Playwright on the fixture build; e2e-vm/: the specs vm-e2e runs)
fixtures/            sanitized recordings (committed)
docs/                architecture.html (the spec), protocol.md (the wire contract), deployment.md (the guide)
nix/                 rust.nix, web.nix, pi.nix, extension.nix, module.nix, microvm/ (the agent host module and guest),
                     examples/ (the deployment guide's example, shown verbatim in docs/deployment.md), tests/,
                     concept-ban.* (the gate on removed concepts and use-case terms)
scripts/             stress-tests.sh (repeats test suites under load)
```

## Commands

- Full gate: `nix flake check -L` (check the real exit status; never pipe through `tail` without `set -o pipefail`).
  Nix only sees git-tracked files: `git add` new files first.
- Agent microVMs (in the gate, nested KVM, minutes each): `nix build -L .#checks.x86_64-linux.microvm-test` (isolation)
  and `nix build -L .#checks.x86_64-linux.vm-e2e` (the product end to end).
- Dev shell: `nix develop` (Rust toolchain, cargo-nextest, Node 22, pnpm). Inside: `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt`.
- UI: `cd web && pnpm install && pnpm check && pnpm test && pnpm build`.
  After changing `web/pnpm-lock.yaml`, set the `pnpmDeps` hash in `nix/web.nix` to `""`, build `.#web-dist`, and copy the reported hash back.
- UI end to end on the fixture build (desktop and phone): `nix develop -c web/scripts/e2e.sh`.
- Protocol: change types in `crates/protocol`, then regenerate the TypeScript with
  `CONTROLROOM_UPDATE_TS=1 cargo test -p controlroom-protocol --test typescript`. `docs/protocol.md` names every method
  of each API (`cargo test -p controlroom-protocol --test docs`; the `protocol-doc` check).
- Deployment guide: its Nix blocks are the files in `nix/examples`, verbatim; `module-eval` evaluates them and checks
  the copies. Edit both together.

## UI copy

- Terse labels; no explanatory paragraphs in prime space (use a tooltip, Help or a first-use hint).
- Full aria-labels, even where the visible label is short or an icon.
- Never chain facts with " · ". Drop what isn't needed; show the rest as separate elements, a real phrase, or a tooltip.
- Show each state once, in the place it is acted on.
- Text the system writes for the agent (schedule prompts, answers, notices) is not text for the user:
  render it as a one-line event naming its source, with the full text on expand.

## UI layout

- **The transcript is prime space.** A session opens at its latest agent reply, with the reading area taking most of the
  viewport (the space-budget smoke tests in `web/e2e/space.spec.ts` enforce it on desktop and on a 390×844 phone).
  Above the transcript there is at most the session head (title, one chip row) and **one attention line**.
- **Each fact appears once, in one place.** An agent notice lives in the transcript (one line, "more", Dismiss); the
  notifications panel links to it.
- **One attention line per session** aggregates what needs the user (open requests, notices, the session problem,
  a state that needs a hand): the most urgent item, its first
  action and "+N"; a click lists every item with its actions. Requests act in the timeline where they occur; the line
  points to them. Nothing is pinned above the transcript.
- **Panels default to folded and stay out of prime space:** todo and schedules are one-line summaries below the
  transcript; a pinned tasks board without tasks is one line; usage details sit behind the statusline's disclosure.
- **Auto-continue is one switch** in the panel bar beside the todo summary (folded or not), shown while the session
  has todos or auto-continue isn't on. A pause shows as off, its reason in the tooltip; nothing else repeats it.
- Notifications: one entry per session per thing, one or two lines, linking to the session and item.
- Phone first: the same rules at 390×844.

## Process rules

- Work only in your assigned worktree and branch. Commit to your own branch; the supervisor rebases and merges.
- **Never `git commit -a`** and never `git add -A`/`git add .`. Stage files by name.
- **`README.md` is human-only:** never edit or commit it. Planning files stay uncommitted.
- The root `Cargo.toml` is integrator-owned. Put dependencies in your crate's `Cargo.toml`; you may add a shared
  dependency to the root manifest only when several crates use it, and say so in your report.
- Don't bump the version: it stays `0.1.0` until the first release (from then on the supervisor bumps it at merge for
  every daemon change). Every binary reports it (`--version`).
- Contract changes go through `crates/protocol`. Generated TypeScript in `web/src/lib/protocol` is read-only for the UI.
- Tests are offline and deterministic: gate steps, not sleeps. Integration tests kill every process they spawn, even on failure.
- Never install packages into your user environment with Nix. Never modify `~/.pi/agent`, home-manager-managed files
  or your keys. Run pi experiments with isolated `HOME`/XDG dirs.
- Keep a GC root (`nix build -o <path>`) for any binary you run as a server, and start servers only after their build finishes.
- **Privacy:** no real hostnames, usernames, domains, provider URLs, model ids or secrets in code, docs, fixtures or commit messages.
  Use `example.com`, `alice`, `devbox`. Sanitize recordings.
- American spelling. Concise, imperative commit messages scoped by crate (e.g. `transcript: add seq index`).

## Code style

- Rust 2024, `unsafe_code = "deny"` (local `#[allow]` only with a `// SAFETY:` comment), clippy clean with `-D warnings`.
- Remote paths are the `RemotePath` POSIX-string newtype, never `std::path`. Ids are ULID strings. Timestamps are unix ms.
- Every extensible enum on the wire has an `Unknown` fallback. Bounded channels. Slow work off connection loops.
- Small modules with one job each. Prefer clarity over cleverness; no dead code or speculative abstractions.

# controlroom protocol 1.0

The contract between the browser, the controller (`controlroom-web`), the accounts service (`controlroom-accounts`), the agent daemon (`controlroom-agentd`) and the agent's extension (`@controlroom/pi`).
Source of truth: `crates/protocol` (Rust). TypeScript is generated (read-only for its users) into `web/src/lib/protocol/` (UI API) and `extensions/pi/src/protocol/` (agent API).
Spec: `docs/architecture.html` §3, §5, §7, §8, §8.1, §9, §11, §12, §13, §15.

**Model.** One server; each agent is a microVM whose agent daemon runs its pi sessions as the VM's user `agent`, each in its working directory, with pi's builtin tools. The accounts service on the host holds the model accounts; an agent's pi holds stand-ins only (architecture §11). The controller connects to every agent the manifest declares, one agent daemon API connection each; a session belongs to the agent whose connection reported it (architecture §3.1, §12).

Four APIs, all JSON-RPC 2.0 with newline-delimited framing (one compact JSON object per line, no batches):

| API | Between | Transport | Rust module | Version constant |
| --- | --- | --- | --- | --- |
| Agent daemon API | controller ↔ `controlroom-agentd` | vsock port 1024 through the agent's hybrid vsock socket (`CONNECT 1024` → `OK 1024`); `ctl` in the VM: `/run/controlroom/agentd.sock` | `agentd` | `AGENTD_PROTOCOL_VERSION` = 1.0 |
| Models API | controller ↔ `controlroom-accounts` | unix socket `/run/controlroom-accounts/models.sock` (no `hello`) | `accounts` | (ships with the controller) |
| UI API | browser ↔ controller | one WebSocket per tab | `ui` | `UI_PROTOCOL_VERSION` = 1.0 |
| Agent API | `@controlroom/pi` ↔ agent daemon | the session's unix socket `/run/controlroom/agent/<id>.sock` | `agent` | `AGENT_PROTOCOL_VERSION` = 1.0 |

Rust areas (crate root modules): `ids`, `jsonrpc`, `error`, `version`, `session` (model), `timeline`, `agentd`, `accounts`, `agent`, `ui`, `terminal` (the terminal streams: the browser's text frames, and the frames between the controller and the agent daemon), `manifest` (the agent manifest, architecture §14.2), `typescript`.

## 1. Conventions

- Field and enum names are `snake_case`. Tagged unions use `kind` (or `op` for timeline ops, `outcome` for results).
- **Ids.** Store-assigned ids are validated ULID strings: `SessionId`, `DaemonId`, `QueueId`, `TodoId`, `SubscriptionId`, `ControllerId`, `TaskId`, `ChecklistItemId`, `ScheduleId`, `TerminalId`, `Epoch`.
  Opaque string ids: `OpId` (client idempotency key; schedules use `<schedule id>:<scheduled ms>`), `DeviceId` (browser-generated), `ItemId` and `RequestId` (assigned deterministically by the transcript fold), `CallId` (pi's tool call id), `AgentId` (an agent's declared name, `^[a-z][a-z0-9-]{0,20}$`).
- `RemotePath` is a POSIX string (a path where the agent runs). `UnixMillis`, `Seq` (transcript position, from 1) and `Rev` (feed or log revision, from 1) are numbers.
- Optional **params** fields may be omitted. Optional **result** fields are always present, as `null` when empty.
- No agent-specific payloads anywhere. Drivers translate pi's RPC into these types. Raw transcript lines appear only as opaque text in `RawFrame`, and only on request.

## 2. Versioning and tolerance

**Versioning.** `major.minor`. Peers are compatible iff the majors match; a mismatch is the `incompatible_version` error.
A minor version only adds things an older peer can ignore or avoid:
new methods and notifications, new optional params fields, new result fields, new enum variants (including error kinds, timeline item kinds and request kinds).
Everything else is a major change. The agent daemon and the controller deploy together on the server.

**Capabilities.** `hello.capabilities` lists optional features as free strings; unknown ones are kept. A client calls a feature's methods only when the peer advertised it.

| Peer | Capabilities |
| --- | --- |
| Agent daemon | `todos` |
| Controller | `schedules` |

**Tolerant decoding** (the prototype's "unknown variant hangs the call forever" bug, spec §16):

1. Every enum a peer *receives* has an `unknown` fallback (`#[serde(other)]`). A newer peer's variant decodes as `unknown` instead of failing the message.
   The raw tag is not kept (exceptions: capabilities are plain strings, and an unknown error keeps its `code` and `message`).
   Params-only enums (e.g. `OptionValue`) have none: an unknown value there is an `invalid_params` error for that call.
2. Unknown fields are ignored everywhere.
3. `Message::parse` classifies a line by shape and keeps params and results raw. A response whose `result` doesn't parse fails **only that call** (`RpcResponse::into_typed::<M>()` → `invalid_response`).
   A malformed `error` member still resolves its id (`RpcError::from_value_lenient`), and malformed error `data` becomes `unknown`.
   A line that isn't a usable message returns `MessageError { id, error }` with the id when readable, so the client can fail that one call.
   Notifications that don't decode are dropped and logged; nothing closes the connection.
4. **Timeouts are client-side.** Every call has one: 30 s by default, longer for known slow methods (`doctor.report`, the sign-in and test methods of `models.*`).
   On expiry the client fails the call with `timeout` and drops a late response.

## 3. Session model (`session`, `agentd`)

**`SessionSummary`** (`session::SessionSummary`; every session, fed by `sessions.subscribe`, sent whole on each change; preview throttled to 1/s):
`id, name?, title?, created_at, updated_at, closed_at?, workdir, state, last_outcome?, last_error?, read_seq, last_turn_end_seq, unread, preview, attention?, context?, usage, queue, requests[], notices[], todo?, options[], agent_live, resumable, model_unreachable?, credential_problem?`.
Sessions are their agent daemon's, unique across agents (the controller refuses an id another agent has); each runs in its own directory, `workdir` (absolute or under `~/`, fixed at creation; a terminal opened from the session starts there).

- `state`: `starting · idle · working · awaiting_permission · awaiting_input · failed · dormant · interrupted · closed`.
- `model_unreachable` (`ModelUnreachable {error, at}`): the agent's model requests didn't reach the provider (a run failed at the connection level after pi's retries, such as pi's "Connection error.") and the agent daemon's automatic restart can't help: the agent was fresh (younger than 5 minutes), or one was restarted for it less than 30 minutes before (architecture §6.6). The UI shows "Can't reach the model provider" on the attention line, the error in its tooltip. Persisted; cleared by a run that completes and by `session.restart`; absent when there is none.
- `credential_problem` (`CredentialProblem {provider, label, sign_in, reason, at}`): the last run failed because the egress couldn't produce the credential of `provider` (an account id): its marked 503 (`controlroom egress: no credential for <provider>: <reason>`) after pi's retries, e.g. a sign-in whose refresh fails or the accounts service unreachable. No automatic restart. The UI shows "<label> sign-in needs attention" (or "key") with a link to Settings › Models, the reason in its tooltip. Persisted; cleared by a run that completes; absent when there is none.
- `last_outcome` (`RunOutcome`): `completed · cancelled · failed · max_tokens · refusal · unknown`.
- `attention` (server-owned): `approval` (blocking request) › `question` (lighter tier) › `problem` (failed, interrupted, auto-continue paused) › `notice` (an open agent notice) › `unread`.
- `queue` (`QueueStatus`): `len, paused, auto_send, send_now_pending`. The items are in the detail.
- `requests[]`: pending requests.
- `todo`: `{done, total (excl. skipped), auto_continue: on|off|paused|stalled|budget}`.
- `options[]`: neutral agent settings (`SessionOption {id, label, kind: model{value} | select{value, choices} | bool{value}}`), e.g. model and thinking level. The model is its value only (`<provider>/<model id>`): its choices are the agent's catalog (`models.catalog`), which a summary doesn't repeat (500 models of about 55 bytes each in every session's summary made an agent's sessions snapshot outgrow its link); in the UI API they are the models of `models.catalog` (or `models.list`) on the accounts the session's agent declares. `session.set_option` takes any model the agent's pi offers (the driver checks pi's list).
- `agent_live`: a live, ready agent process is attached, so options can be changed and the agent's requests answered.
- `context`: `{used, size?, cost?}`; `usage`: the session's tokens and cost.

**`SessionDetail`** (one open session, from `session.subscribe`, replaced whole on change): `agent_sessions[]` (`{driver: pi|fake, native_id, started_at, ended_at?, started_by: new|resume|fresh}`), `queue[]` (`QueueItem {id, content, origin, sending, queued_at}`), `todos[]`, `auto_continue {status, reason?, runs_used, budget}`.

**`Request`** (one card for all kinds): `{id, kind: permission|question|dialog, blocking, state: pending|answered|withdrawn|expired, title, detail?, body?, options[], questions[], answer?, created_at}`.
`body` is a structured subject: `diff {path, old, new}`. Title, detail and options are always enough to answer, so unknown kinds stay answerable.
Answers are `Response`: `choice {option_id, reason?}` · `answers {answers[]}` · `dismiss` (questions: tells the agent "declined"). The recorded `answer` carries the deciding `DeviceRef` (`request.respond.by`, set by the controller).

**Attribution.** `DeviceRef {device_id, label}` (label at the time; UIs show the current label, falling back to this). `Author` (todos): `agent · user{device} · system`. `PromptOrigin`: `user{device} · schedule{schedule_id, name}`.

## 4. Timeline (`timeline`)

`TimelineItem {id, seq_from, seq_to, ts, streaming, kind, ...}`, ordered by `seq_from`.

| kind | fields |
| --- | --- |
| `run` | `trigger` (user · queue · steer · inject{origin, label} · auto_continue · retry · extension{name} · schedule{schedule_id, name}), `state` running/settled, `outcome?`, `error?`. Injection origins: user · answer · todo · continue |
| `message` | `role` user/agent/notice, `content[]` (text · image · resource), `origin?` (`MessageOrigin`, below; `null` on agent and notice messages) |
| `thinking` | `text` |
| `tool_call` | `tool_call_id, parent_tool_call_id?, name, title, tool_kind, input?` (display text), `status, output?` (text · diff · terminal), `exit?, duration_ms?` |
| `todo` | `items[]` (snapshot after a change) |
| `request` | the `Request` fields inline |
| `usage` | `scope, tokens {input, output, cache_read, cache_write}, cost?, context?` |
| `compaction` / `retry` | `reason, phase, tokens_before?, tokens_after?, error?` / `attempt, max_attempts?, phase, delay_ms?, error?` |
| `notice` / `error` / `session_info` | `level, text, pinned?, dismissed? {by, at}, detail?` (pinned: the agent's warning or error, open until `notice.dismiss`; `detail`: more about a daemon notice, shown on expand, e.g. "Agent restarted: the model was unreachable") / `text` / `title?, model?, thinking?` |

**Message origins.** The agent daemon sets `origin` on the user message of every line it writes, so a client can show system-written input as a compact row tied to its source (the full text on expand). `MessageOrigin`, tagged by `kind`:

| kind | fields | the message is |
| --- | --- | --- |
| `user` | `device?` | a prompt the user sent to an idle agent |
| `queue` | `device?` | a queued prompt, delivered from the queue (also a send-now sent once the agent is idle) |
| `steer` | `device?` | a send-now steered into the running run (it starts the next run if that one ends first) |
| `schedule` | `schedule_id, name` | a schedule's prompt (its name when it fired), steered or not |
| `inject` | `origin` (an injection origin, above), `label`, `source?` | input the daemon wrote for the agent. `label` as in the run trigger (`answer: Which branch?`). `source` by origin: `answer` the question's request id; none for `todo` |
| `auto_continue` | | an auto-continue nudge |
| `unknown` | | a kind this build doesn't know |

The origin is recorded with the line's tag when the daemon writes it and survives restarts; a steered injection inside a user's run carries its own origin, not the run's trigger. Messages the daemon can't attribute (an extension's, lines from before origins existed) have `origin: null`; the UI then takes the origin from the run the message started, else from its `[controlroom]` text. A run started by a line gets the matching trigger (`user`, `queue`, `steer`, `schedule`, `inject {origin, label}`, `auto_continue`).

`TimelineOp`: `upsert {item}` (insert or replace whole) · `append_text {id, text, seq_from, seq_to}` (message's last text part, thinking text, or tool text output) · `end {id, seq_from, seq_to}` (clears `streaming`).
`RawFrame {seq, ts, stream: to_agent|from_agent|stderr|meta, text}` only with `raw_since`.

## 5. Agent daemon API (`agentd`)

Controller ↔ `controlroom-agentd`, session-scoped: sessions are the agent daemon's. The agent daemon never calls the controller. The API names no agent: the controller knows which agent a connection is (its vsock socket) and takes every session, summary and event on it as that agent's, whatever the daemon says; a session id another agent already has is refused.

Lifecycle: `hello` first (else `hello_required`), then subscriptions. Disconnecting never triggers anything. Every mutating command carries `op_id`; a repeat returns the original result, a reuse for a different command is `op_id_conflict`.
**One controller per daemon.** `hello.role` is `{kind: "controller", controller_id}`, `{kind: "debug"}` (`controlroom-agentd ctl`) or `{kind: "terminal"}` (a terminal's stream, §5.2). A different `controller_id` while one is connected fails with `controller_conflict {controller_id, connected_since}`; the same one replaces its old connection. Debug clients and terminal streams connect alongside and never take the controller's place.

| Method | Purpose |
| --- | --- |
| `hello {protocol_version, client_name, role}` | → `daemon_version`, `protocol_version`, `daemon_id`, capabilities |
| `sessions.subscribe {since_rev}` | every summary + settings; incremental from a persisted rev log (the changes after `since_rev` follow as events), else `snapshot {sessions[], settings}`; then `sessions.events {changes[{rev, kind: session_upserted\|session_removed\|settings_changed}]}` |
| `session.subscribe {id, since_seq, raw_since?, timeline?}` | backlog = upsert of each item changed after `since_seq`, then live ops; result carries `head_seq` and `detail`. `timeline: false`: detail only |
| `unsubscribe {subscription_id}` | end any subscription |
| `session.create {name?, workdir?, prompt?}` | create a session and start pi in its working directory: `workdir` absolute or under `~/` (the agent's home), else `~/work/<name>-<id8>`; created by the launch, fixed for the session (`invalid_params` for a relative path or `..`). `prompt {content, origin?}` is queued in the same transaction under the same `op_id` (result `prompt: queued{queue_id}`) |
| `session.prompt {id, content, origin?, if_busy?}` | send, steer or queue → `sent · steered · queued{queue_id} · skipped` |
| `session.cancel {id}` · `session.close {id}` · `session.reopen {id}` · `session.delete {id}` | cancel the active run; close (stop the agent, keep the history); reopen as `dormant`; delete the session, its transcript and its working directory |
| `session.resume {id}` · `session.start_fresh {id, include_history}` | reattach / new agent session (→ `history_path?`) |
| `session.restart {id}` | relaunch the agent with a fresh launch (the current pi agent dir, `agents.toml`) and resume its conversation: a live agent stops first (a running run stops), a stopped one starts. `busy` while the agent is starting or restarting, `invalid_state` when closed, `not_resumable` when its session can't be resumed |
| `session.update {name?, auto_send?, auto_continue?, auto_continue_budget?}` | session settings |
| `session.mark_read {seq}` · `session.mark_unread` | the daemon's read cursor → `{read_seq, unread}` (for its other clients: the controller keeps each user's own and never calls these) |
| `session.set_option {option_id, value}` | model, thinking level, … |
| `queue.send_now {queue_id, interrupt?}` · `queue.edit` · `queue.remove` · `queue.reorder` · `queue.resume` | queue |
| `request.respond {request_id, response, then?, by?}` | answer any request kind; first answer wins (`already_resolved` carries the winner) |
| `notice.dismiss {id, item_id, by?}` | unpin an open agent notice (`summary.notices[]`), recorded with the device; the agent isn't told; dismissing again is a no-op |
| `todo.add {texts[], index?, by?}` · `todo.update` · `todo.remove` · `todo.reorder` | shared todo list |
| `agents.list` · `doctor.report` · `settings.get` · `settings.set` | the harnesses the daemon can run (pi) and its checks (`DoctorReport {daemon_version, user?, agents_config?, agents_config_error?, agents[], checked_at}`); settings (`idle_timeout_h`, retention) |
| `models.configure {providers[ConfiguredProvider], defaults}` → `ack` | the agent's model accounts as its pi sees them (no secrets): `ConfiguredProvider {id, label, sign_in, api?, base_url, models[], headers, stand_in}` (`base_url` at the account's route host `http://<id>.models.internal…`; `stand_in` what pi's `auth.json` holds). The agent daemon writes pi's agent dir from it and its Nix file's pi config when that changes (an agent launched before is replaced before its next run), and again, replacing no agent, on its first push since it started or when the dir lost `models.json`. Sent by the controller on every connect (before `sessions.subscribe`), after each Settings › Models change, and every minute. Idempotent, no `op_id` |
| `models.catalog` → `ModelsCatalog {models[ModelChoice], error?, usage{<account>: {day, week, total}}}` | the models the agent's pi offers with its configuration (pi's own list), and each account's usage from the agent's sessions. The list is made in the background as soon as `models.configure` writes the agent dir and kept until the next change; a failed one isn't kept (the next call lists again) |
| `terminal.open {cwd?, name?}` → `Terminal {id, name, cwd, created_at}` | a login shell as the agent's user (`env -C <dir> <shell> -l` through `setpriv`) under a detached supervisor of kind `pty`, so it outlives the controller's disconnects and the agent daemon's restarts and dies with the VM. `cwd` absolute or under `~/` (default `~`; else `invalid_params`); `name` at most 64 characters, default the last component of `cwd`; names are made unique with `-2`, `-3`, …; at most 32 terminals (`busy`). Not idempotent (no `op_id`) |
| `terminal.list` → `TerminalList {terminals[]}` | the open terminals, oldest first; one whose shell ended is forgotten (also at the daemon's start, so none survives a VM restart) |
| `terminal.close {id}` → `ack` | SIGHUP to the shell's process group, SIGKILL after 5 s; answers once it ended and is forgotten; `not_found {resource: terminal}` for an unknown one; `busy` while another close holds it and `internal_error` when it didn't end within 10 s, either way leaving it open |
| `terminal.attach {id}` | only on a `terminal` connection (`invalid_request` elsewhere); then frames (§5.2) |

Notifications: `sessions.events`, `session.events {head_seq, ops[], raw[], detail?}`.

**Errors** (`ErrorData`, by `kind`, plus `code`/`message`): `parse_error · invalid_request · method_not_found · invalid_params · internal_error · incompatible_version · hello_required · op_id_conflict · timeout · invalid_response · unsupported · not_found{resource, id} · unknown_session · deleted · already_resolved · busy · invalid_state{state} · not_resumable · agent_unavailable · controller_conflict{controller_id, connected_since} · agent_stopped{agent} · agent_failed{agent, reason} · agent_starting{agent} (UI API) · unauthenticated · forbidden (UI API) · unknown`.

### 5.1 Models API (`accounts`)

Controller ↔ accounts service, line-JSON JSON-RPC 2.0 without `hello` (they ship together); at most 16 requests in flight per connection. The UI's `models.*` pass through to it unchanged; the controller fills `models` of every `ModelsState` with the models any agent the admin may use offers (its `models.catalog`), `usage` of each provider summed over every agent (the accounts are the deployment's), and `models_error` with what kept one of the admin's agents' catalog away ("Can't reach the agent", or the error when the catalog doesn't come within a few seconds; prefixed with the agent's name when there are several; a sleeping agent isn't woken for it: its last catalog, kept in the controller's store across restarts, stands in, and one that never ran has none yet, which isn't an error), and `no_catalog` when none of them has a catalog yet (Settings › Models then says "Models appear once an agent has run"), and pushes each agent's `models.configuration` (the accounts it declares) to it after every change, one push at a time. While `models_error` is set, the UI (the model pickers and Settings › Models) asks again after 1 s, then twice as long each time up to 30 s, and at once, starting the waits over, when the running agents change.

| Method | Purpose |
| --- | --- |
| `models.list` · `models.set_key {provider, key, by?}` · `models.set_gateway {provider, gateway{base_url, models[], auth_header}, key?, by?}` · `models.remove {provider, by?}` · `models.sign_out {provider, by?}` · `models.test {provider, by?}` · `models.set_defaults {defaults{provider?, model?, thinking?}, by?}` → `ModelsState` | Settings › Models (`ModelProvider {id, label, source: none·ui, takes_key, can_sign_in, key{last4, added_at, added_by}?, signed_in{account?, refreshed_at?, problem?}?, gateway?, test{ok, message, at}?, account?, account_of?, can_add_account, usage{day, week, total}?}`), the models, the defaults of new sessions. A key is never returned. A sign-in's `refreshed_at` is when the token broker last saw a fresh token and `problem` why its refresh fails, while it does. `test` sends one request through the provider's route with the token the egress would get |
| `models.add_account {provider, name, by?}` · `models.rename_account {provider, name, by?}` → `ModelsState`; `models.accounts` → `ModelsAccounts {accounts[{provider, of, name}]}` | named accounts of a preset or gateway: each added account is a provider of its own for pi (`anthropic-work`, kept on rename) with its own key or sign-in; every `provider` param takes an account's id; `models.remove` on an added account deletes it with its credential. `models.accounts` (cheap) lists the accounts of providers with several, for labeling models and the statusline |
| `models.login_start {provider, by?}` · `models.login_input {login_id, input, by?}` · `models.login_wait {login_id, after}` · `models.login_cancel {login_id, by?}` → `LoginState {login_id, provider, seq, step}` | a subscription sign-in with pi's own flow on the server: `step` is `progress · choose{options[]} · open_url{url} · device_code{user_code, verification_uri} · input · done{account?} · failed{message} · cancelled · timed_out`; `input` answers a choice, or is the redirect URL the browser ended on; `login_wait` returns once `seq > after` (≤ 20 s). One sign-in at a time, 10 minutes at most |
| `models.configuration {accounts[]}` → `ModelsConfigureParams` | the controller's own: what an agent's pi gets for the accounts it declares (those that hold a credential), with the defaults; sent to the agent as `models.configure` |

### 5.2 Terminal streams (`terminal::frames`)

Each attached terminal takes a vsock connection of its own to port 1024 (cloud-hypervisor accepts many): `hello` with `role: {kind: "terminal"}` (it never claims the controller's place), then `terminal.attach {id}` (its only request: anything else is `invalid_request` and the connection closes; an unknown terminal is `not_found`). After its result the connection carries frames both ways until either side closes it: a kind byte, the payload length (`u32`, big-endian, at most 1 MiB) and the payload; unknown kinds are skipped.

| Kind | Direction | Payload |
| --- | --- | --- |
| `0x01` input | to the agent daemon | bytes typed into the terminal (never logged) |
| `0x02` resize | to the agent daemon | `cols`, `rows`: big-endian `u16` each |
| `0x81` output | from the agent daemon | terminal output; a chunk may split escape sequences and UTF-8 characters. The stream starts with a replay of the terminal's recent output |
| `0x82` reset | from the agent daemon | the stream fell behind the terminal's scrollback: what follows is its recent output again (clear the screen) |
| `0x83` exit | from the agent daemon | JSON `TerminalExit {code?, signal?}`: the shell ended; the connection closes after it |

The scrollback is the last 256 KiB of output, kept in the terminal supervisor's memory (never on disk, so it doesn't survive a VM restart). The agent daemon writes to the controller as fast as it reads: a slow reader only falls behind the scrollback and gets `reset`.

## 6. UI API (`ui`)

**Users and access.** Every connection is a signed-in user's (their OIDC subject; the dev-token identity in development), who is an admin or not (`user.admin` in `hello`: `allowed_*` admits users, `admin_*` admins, by the login's groups and by the user's latest sign-in's). A user the sign-in lists no longer admit may use no agent. A user may use the agents whose `access` lists their subject or one of their groups (as of their latest sign-in); an agent without an access list is the admins', and an admin isn't a member of a listed agent unless listed. Every call is checked first against what it acts on: the agent it names, the agent of the session or schedule it names, or Settings › Models. One the user may not use is refused exactly like one that doesn't exist: an agent → `invalid_params` ("no agent … is declared"), a session → `unknown_session`, a schedule → `not_found`, a terminal stream → 404; it never reaches the agent (nor wakes it). Settings › Models (`models.*` but `models.catalog`) is refused to a non-admin with `forbidden`. Read marks are each user's, kept by the controller.

Lifecycle: `hello {device_id}`, `devices.register`, `state.subscribe`, `session.subscribe` per open session (shared across tabs by the server, resumed without duplicates). `op_id`s pass through unchanged. Before `hello` only `ping` is served (`hello_required`). After a dropped connection the web client makes `hello` and its subscriptions again (from their cursors) and resends the reads and `op_id` commands the drop cut off (a repeated `op_id` returns the first result); other commands cut off fail, since they may have been applied.

| Method | Purpose |
| --- | --- |
| `hello` · `ping` | → server version, protocol, `auth` (oidc · dev_token), `user {id, name?, email?, admin}`, `push {vapid_public_key}?`, capabilities · heartbeat |
| `state.subscribe {since: {epoch, rev}?}` | aggregated feed (below) |
| `session.subscribe {id, since_seq, raw_since?, timeline?}` · `unsubscribe` | as in the agent daemon API (subscribing wakes a sleeping agent: the transcript is in its VM; so the UI subscribes to a sleeping agent's session only when the user opens it, sends to it or loads its transcript, and resubscribes after a reconnect only while the page is visible and the agent isn't asleep) |
| `session.create {agent, name?, workdir?, prompt?, task_ids?}` | the create of `agent`'s daemon (a sleeping agent wakes; the controller fills the prompt `origin`), then links the tasks (moving `backlog`/`todo` tasks to `doing`); idempotent under one `op_id` |
| `session.prompt` · `session.cancel` · `session.close` · `session.reopen` · `session.resume` · `session.start_fresh` · `session.restart` · `session.delete` · `session.update` · `session.set_option` · `queue.send_now` · `queue.edit` · `queue.remove` · `queue.reorder` · `queue.resume` · `request.respond` · `notice.dismiss` · `todo.add` · `todo.update` · `todo.remove` · `todo.reorder` | **Pass-through** to the daemon of the session's agent (by `id`; a session no agent has → `unknown_session`), params and results as in §5 (the controller fills `by` with the connection's device, and logs agent restarts with it). The agent asleep (its VM doesn't run and the user didn't stop it: never started, after a host reboot, or stopped by the idle policy) or waking → the controller starts it and **holds** the call until its daemon is connected and its sessions feed is in sync, then forwards it; at most 60 s, then `agent_starting {agent}` (the call never reached the agent: safe to make again); at most 64 calls held per agent, more → `busy`; a held call gives its place among the connection's concurrent requests up while it waits. The agent stopped by a user → `agent_stopped {agent}` (the UI offers Start; nothing else starts it); failed → `agent_failed {agent, reason}` (its reason, e.g. "it didn't wake in time"; no Start offer); starting or unreachable → `timeout` (nothing is held); not declared → `invalid_params`. Calls to a sleeping agent get a minute longer on the UI's side |
| `session.mark_read {op_id, id, seq}` · `session.mark_unread {op_id, id}` → `ReadCursor {read_seq, unread}` | the user's own read cursor of the session, kept by the controller (never sent to the agent, so it never wakes one): forward only, never past the session's `last_turn_end_seq`; `mark_unread` sets it just before the last run's end. Every summary the user is shown carries it (`read_seq`, `unread`, and `attention: unread`; the agent's other attention kinds rank above it) |
| `agents.list {agent}` · `settings.get {agent}` · `settings.set {agent, …}` | pass-through to that agent's daemon (without `agent`), held like the session's calls: the harnesses it can run, and its settings (`idle_timeout_h`, retention) |
| `models.list` · `models.set_key` · `models.set_gateway` · `models.remove` · `models.sign_out` · `models.test` · `models.set_defaults` · `models.add_account` · `models.rename_account` · `models.accounts` · `models.login_start` · `models.login_input` · `models.login_wait` · `models.login_cancel` | admins only (`forbidden` otherwise): pass-through to the accounts service (§5.1), params unchanged: the controller fills `by` with the connection's device and logs changes with the user and the device, never their params. `models.list` merges the catalogs of the admin's agents, and the usage of every agent |
| `models.catalog` → `UiModelsCatalog {models[], models_error?, no_catalog}` | anyone's: the models the user's agents offer (their catalogs merged as for `models.list`), for a session's model picker; no accounts |
| `doctor.report {agent}` | the checks of the agent's daemon (held like the pass-through) |
| `agent.start {agent}` · `agent.stop {agent}` · `agent.restart {agent}` → `Ack` | the agent's VM unit through `systemctl` (logged with the user and the device). `agent.stop` holds until `agent.start` or `agent.restart`, also across controller and host restarts: nothing else starts that agent. A start or restart of an agent whose VM doesn't run wakes it (`waking`, its calls held). `unsupported` when the controller has no `systemctl` |
| `agent.egress_log {agent, before?, limit, filter: all\|denied}` → `EgressLogPage {entries[], next_before?}` | a page of the agent's egress log (architecture §11.2, §12), read on the host from the manifest's `egress_log` and its rotated files (`.1`, `.2`, …), whether the agent runs or not: the newest lines older than `before` (unix ms; the previous page's `next_before`), at most `limit` (1–200; a page takes every line of its last millisecond, so it may hold a few more), only refusals with `denied`; `next_before` is `null` on the last page. `EgressLogEntry {ts, kind: route\|connect\|http\|suppressed, method?, host?, port?, route?, path?, status?, decision: allowed\|denied, reason?, suppressed?}` (`suppressed`: how many denied requests the egress didn't log). Lines that aren't the egress's, or over 16 KiB, are skipped; strings are cut to 1 000 characters; a page reads at most 64 MiB. An undeclared agent → `invalid_params` |
| `terminal.open {agent, cwd?, name?}` → `Terminal` · `terminal.list {agent}` → `TerminalList` · `terminal.close {agent, id}` → `Ack` | the agent daemon's `terminal.*` (§5) on the named agent (without `agent`); opening and closing are logged with the user and the device. The controller records which agent reported each terminal (the owner index) and refuses a terminal another agent owns (`not_found`, logged with both agents). A stopped, failed, sleeping or waking agent lists none (its terminals died with its VM; listing doesn't wake it); opening one wakes a sleeping agent, closing one doesn't (`Ack` at once); otherwise as the pass-through (`timeout` while it starts). The controller cuts an agent's list to 64 terminals, names to 64 characters and directories to 4 000 |
| `tasks.create` · `tasks.update` · `tasks.move` · `tasks.delete` · `tasks.link {task_id, session_id}` · `tasks.unlink` · `tasks.checklist_add` · `tasks.checklist_update` · `tasks.checklist_remove` | tasks: each user's own board across agents (`links: [TaskLink {agent, session_id}]`, checklist); the user is shown, and may link, only the sessions of agents they may use (`unknown_session` otherwise) |
| `devices.register` · `devices.rename` · `devices.remove` | devices (remove signs the device out) |
| `notifications.preferences` · `notifications.set_preferences` · `notifications.subscribe` · `notifications.unsubscribe` | Web Push: the owner's `{attention, questions, turn_end, agent_notices, hold_while_active, delay_s, idle_s}` (defaults on, off, off, `warning_and_error` (or `error`, `off`), on, 30, 120; `delay_s` ≤ 3600, `idle_s` 60–3600) |
| `schedules.create {session_id, …}` · `schedules.update` · `schedules.delete` · `schedules.run_now` | schedules (architecture §8.1, capability `schedules`): `Schedule {agent, session_id, spec: cron{expr}·interval{every_s ≥ 60}, timezone, message, enabled, if_busy, missed, next_run, pending_run, recent_runs[], created_by}` (`agent`: the session's, fixed at creation; a schedule is its agent's: every member sees and changes it; `created_by`: the subject who made it; changes are logged with the user); fired as `session.prompt` to that agent with `origin: schedule` and `op_id = <schedule id>:<due ms>` (a due time wakes a sleeping agent and waits for it like any call; not back in time, it is retried under the same `op_id`) |
| `client.focus {device_id, session_id?, visible}` · `client.activity {}` | push deduplication (a visible client showing the session skips its device) and presence: a visible client with user input (the throttled `client.activity` heartbeat, ~20 s) within `idle_s` makes the owner active, which holds every push |

**State feed.** Each user's own: `StateSnapshot {sessions[UiSessionSummary], tasks[], schedules[], devices[], agents[Agent]}` holds the agents the user may use with their sessions and schedules (with the user's read marks), the user's tasks (links to those agents' sessions only) and devices; `state.events {changes[{rev, kind}]}` with `session_upserted{session} · session_removed{session_id} · task_* · schedule_* · device_* · agent_changed{agent} · agent_removed{name}` (`_upserted` / `_removed`). When who may use an agent changes (its `access` in the manifest, or the user's groups at a new sign-in), the feed adds the agent (`agent_changed`, then its sessions and schedules, and its tasks again) or removes it (its sessions and schedules removed, `agent_removed`, its tasks again), live; the user's session subscriptions and terminal streams on an agent they lose end. A session the user sees for the first time this way pushes nothing.
`UiSessionSummary`: the agent daemon's `SessionSummary` with `agent` next to its fields (the agent whose connection reported it). The controller cuts what an agent sends to fixed sizes before it keeps it (every string: names, titles, labels and the preview to 200 characters, errors, texts and paths to 4 000, a diff side to 8 KiB; entries with an id over 128 bytes dropped; at most 20 requests and 20 notices; at most 64 KiB serialized, else requests, notices and options are shed from the end or the summary is refused) and shows an agent's credential problem on its other sessions on the same account, for the accounts the agent declares (`credential_problem`). After a controller restart, the sessions of an agent that isn't running are its last saved summaries, until its feed replaces them.
`Agent {name, state: stopped|sleeping|waking|starting|running|failed, config_changed, error?, declaration}`: every declared agent the user may use; `running` while its daemon is connected, `stopped` once the user stopped its VM (`agent.stop`, until `agent.start` or `agent.restart`), `sleeping` while its VM doesn't run otherwise (never started, after a host reboot, or stopped by the idle policy; architecture §12; a call wakes it), `waking` from a wake or the user's start until it is back (its calls are held), `failed` with the reason in `error` (its VM's unit failed, it didn't wake in time, its daemon speaks another protocol major, or its sessions feed is too large for its link), `config_changed` while the running VM booted an older configuration than the declared one (the controller restarts it once its sessions feed is in sync, no session is busy and nothing is queued). `declaration` (`AgentDeclaration {memory, vcpus, accounts[], routes[{name, host}], egress_allow[], idle_stop_s?, access {users[], groups[]}}`) is what the manifest says of it: MiB, virtual CPUs, the model accounts it may use, its file routes, its CONNECT allowlist, after how many idle seconds it is stopped (`null`: never) and who may use it (both empty: admins only).
Notifications: `state.events`, `session.events`.

**Terminal streams.** `GET /api/stream/terminal/<agent>/<terminal id>` upgrades to a WebSocket under the same Origin, Host and login rules as the UI API's socket (403 without our Origin, 401 without a live login). The terminal must be the agent's (the owner index, asking the agent's daemon for its list when the controller doesn't know the terminal yet): anything else is a 404 before the upgrade, as is a malformed id; more than 32 streams at once is a 429. The controller opens its own connection to the agent's daemon for the stream (§5.2); several browsers may attach to one terminal and each types into it.
- Binary frames: terminal bytes, input from the browser (at most 1 MiB a message) and output to it (at most 64 KiB a frame).
- Text frames: `TerminalCommand` from the browser (`resize {cols, rows}`; the last size from any browser wins), `TerminalEvent` to it: `attached {reset}` (output follows; with `reset` it is a replay of the terminal's recent output: clear first; it comes after every attach and when the stream fell behind), `detached {reason}` (the link to the agent dropped while it runs: the stream attaches again, with a replay, once it is back; typing meanwhile is dropped), `ended {reason}` (the shell exited, the terminal was closed, or its agent stopped or failed; the socket closes with 1000).
- Flow control: bounded queues both ways (16 output frames, 16 input messages); the controller reads the agent's connection only while the browser's queue has room, so a slow browser holds back its own stream only.
- Close codes: 1000 after `ended`; 4401 when the login is gone (the login session and allow-list are re-checked before every attach and every minute; logout, device removal and revocation close streams like UI sockets); 1001 at shutdown; 1008 for an invalid frame.

UI-only errors: `unauthenticated`, `forbidden` (code −32101: a non-admin's `models.*`).

**Push payload** (`ui::PushPayload`, in the web TypeScript set for the service worker): `{session_id, name, agent?, state: approval·question·problem·finished·notice, url}`; `agent` is the session's agent while two or more agents are declared (`null` otherwise). The notification's title is `name`; its body is what the session needs, with the agent on a line of its own. Each agent sends at most 10 pushes at once and one a minute; beyond that its pushes are dropped.

## 7. Agent API (`agent`)

The extension inside a session's pi talks to the agent daemon over that session's own unix socket, `/run/controlroom/agent/<id>.sock` in the VM; a socket serves only its own session.
The launch env file sets `CONTROLROOM_SESSION_ID`, `CONTROLROOM_AGENT_SOCKET` and `CONTROLROOM_AGENT_TOKEN` (a fresh token per launch). Without them the extension registers nothing.

Lifecycle: `hello {protocol_version, token, client_name}` first (`hello_required` otherwise; a wrong token is `unauthenticated`, a major mismatch `incompatible_version`); then the daemon sends `state`, and again on every change.
Mutating calls carry `call_id` (pi's tool call id) as their idempotency key: a call resent after a reconnect applies once.

| Method | Purpose |
| --- | --- |
| `hello {protocol_version, token, client_name}` | → `daemon_version`, `protocol_version`, `session_id`, `capabilities` |
| `question.ask {call_id, title?, questions[]}` · `question.withdraw {call_id, question_id}` | non-blocking questions (`ask_user`) |
| `todo.list` · `todo.add {call_id, texts[]}` · `todo.update {call_id, todo_id, text?, status?, reason?}` | → `{todos[]}`, attributed to the agent |
| `notify {call_id, text, level?}` | a `notice` item in the timeline; a `warning` or `error` is pinned (`summary.notices[]`, attention `notice`, a push) until the user dismisses it |

Notifications: `state {todos[], questions[], auto_continue}`.

pi keeps its builtin tools; the extension registers `ask_user`, `todo` and `notify_user` and adds the controlroom section to the system prompt.

Daemon → extension traffic goes through this socket rather than `/controlroom <verb>` commands on pi's stdin: those would be transcript lines that need a ready agent, follow the in-doubt rules, and make pi wait for the handler. Answers, todo notices, continuations and wakes reach the model through the agent's own RPC (injection: `steer` while it works, a `prompt` while it is idle), never through the socket.

**Runtime rules behind it** (spec §8): an injection carries its origin, which becomes the run's trigger (`inject {origin, label}`; a continuation is `auto_continue`). Auto-continue (on by default, budget 10 runs per user instruction) starts a continue run when the agent ends its turn with pending or in-progress todos, unless a question or an approval is open, the run failed or was cancelled, or the queue (or another injection) has items. It pauses with attention when only blocked items remain (`paused`), after 3 continue runs that closed no item (`stalled`), when the budget is used (`budget`), and on a user cancel (`paused`).

## 8. TypeScript

Two sets, each with one file per type, a method map, `versions.ts` and `index.ts`:

- `web/src/lib/protocol/`: the UI API (`UiMethods.ts`), the push payload and the terminal stream's text frames (`TerminalCommand`, `TerminalEvent`);
- `extensions/pi/src/protocol/`: the agent API (`AgentMethods.ts`).

The agent daemon API has no TypeScript consumer, so no set. Regenerate both: `CONTROLROOM_UPDATE_TS=1 cargo test -p controlroom-protocol --test typescript`. The `protocol-ts-drift` flake check fails when the checked-in files differ; `web-check` type-checks the web set.

## 9. Open questions (judgment calls to review)

1. **Unknown fallbacks drop the raw tag.** An older controller re-encodes a newer agent daemon's state as `"unknown"`. Keeping raw tags would make TS unions non-exhaustive (`string`). OK?
2. **Summary vs. detail split.** Queue items, todos, auto-continue details and agent sessions are in `SessionDetail` (open session only); the summary keeps counts.
3. **`session.subscribe` resume** sends an `upsert` of every item changed after `since_seq` instead of replaying ops. There is no paging for very long timelines yet (could be added as `timeline.page`).
4. **Raw frames** use `raw_since: Seq` instead of `raw: bool`, so a seq link can open the raw view at a position.
5. **Tool input** is display text (`input?: string`), not structured JSON, to keep agent payloads off the wire.
6. **Auto-continue budget** is a run count; dollar budgets come later.
7. **Daemon-raised requests in the timeline** have no transcript record: they sit at the transcript head when raised (`seq_from = seq_to = head`), and each change counts as changed after the head, so a client resuming with `since_seq = head` still receives it.
8. **Agent API transport.** A per-session socket plus a per-launch token: an agent can't even name another session.
9. **Todo notices don't wake the agent**; answers and continuations do. `notify` only adds a timeline notice (a warning or an error pinned until dismissed); a dismissal doesn't reach the agent.

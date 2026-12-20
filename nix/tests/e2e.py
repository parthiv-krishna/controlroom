# pyright: reportUndefinedVariable=false
# The VM end-to-end test script (see ./e2e.nix, which prepends RUNNER). The NixOS test driver
# defines the VM (`server`) and start_all, and type-checks the script with them.
#
# Each scenario runs one Playwright spec (web/e2e-vm/<name>.spec.ts) on `server` in the
# background. When a spec needs something done outside the browser it reaches a *step*: it
# writes `<gates>/<step>.reached` (a JSON payload) and waits for `<step>.release`. This script
# serves the steps in order, doing what a user or an operator would do, and scripts the mock
# model before each scenario. The agent's long commands wait for gate files in their session's
# directory (in the agent's VM), which this script creates. Nothing waits on a fixed delay
# except the one negative check (a push must not go out while a tab is in use).

import json
import shlex
import time
from datetime import timedelta
from typing import Any

E2E = "/tmp/e2e"
GATES = f"{E2E}/gates"
# The controller behind its TLS front, as the browser reaches it; its health directly.
BASE_URL = "https://controlroom.example.com"
HEALTH = "http://127.0.0.1:8080/healthz"
IDP = "http://127.0.0.1:4100"
SPEC_TIMEOUT = timedelta(minutes=15)
MOCK = "http://127.0.0.1:4000/control"
SECRETS = "/var/lib/controlroom-e2e"
ALPHA = "agent-alpha"
BETA = "agent-beta"
AGENTS = (ALPHA, BETA)
EGRESS_LOG = f"/var/log/controlroom-egress/{ALPHA}/egress.jsonl"
ACCOUNTS = "/var/lib/controlroom-accounts"

# ------------------------------------------------------------------------------- helpers


class Spec:
    """One Playwright spec run in the background on the server, with its steps."""

    runs = 0

    def __init__(self, name: str, **env: str) -> None:
        Spec.runs += 1
        self.name = name
        self.status = f"{E2E}/status/{name}"
        self.log = f"{E2E}/logs/{name}.log"
        self.started = time.monotonic()
        settings = {
            "E2E_BASE_URL": BASE_URL,
            "E2E_IDP": IDP,
            "E2E_GATES": GATES,
            "E2E_OUTPUT": f"{E2E}/results/{name}",
            **env,
        }
        setenv = " ".join(f"--setenv={k}={shlex.quote(v)}" for k, v in settings.items())
        command = f"{RUNNER} {name}.spec.ts > {self.log} 2>&1; echo $? > {self.status}"
        server.succeed(
            f"rm -rf {GATES} {self.status} && mkdir -p {GATES} {E2E}/status {E2E}/logs",
            f"systemd-run --collect --unit=e2e-{Spec.runs}-{name} {setenv} /bin/sh -c {shlex.quote(command)}",
        )

    def step(self, name: str) -> dict[str, Any]:
        """Waits for the spec to reach step `name` and returns its payload."""
        reached = f"{GATES}/{name}.reached"
        server.wait_until_succeeds(f"test -e {reached} -o -e {self.status}", timeout=SPEC_TIMEOUT)
        if server.execute(f"test -e {reached}")[0] != 0:
            self.finish()
            raise Exception(f"{self.name} ended before step {name}")
        return json.loads(server.succeed(f"cat {reached}"))

    def release(self, name: str) -> None:
        """Lets the spec continue past step `name`."""
        server.succeed(f"touch {GATES}/{name}.release")

    def finish(self) -> None:
        server.wait_until_succeeds(f"test -e {self.status}", timeout=SPEC_TIMEOUT)
        print(server.succeed(f"cat {self.log}"))
        status = server.succeed(f"cat {self.status}").strip()
        print(f"spec {self.name}: exit {status} after {time.monotonic() - self.started:.1f} s")
        if status != "0":
            raise Exception(f"spec {self.name} failed (exit {status})")


def in_guest(command: str, agent: str = ALPHA) -> str:
    """The host command that runs `command` in a login shell as `agent` in the agent's VM."""
    return f"microvm-exec run /run/controlroom-agents/{agent}/vsock.sock 1025 {shlex.quote(command)}"


def guest(command: str, agent: str = ALPHA) -> tuple[int, str]:
    return server.execute(in_guest(command, agent))


def guest_ok(command: str, agent: str = ALPHA) -> str:
    rc, out = guest(command, agent)
    assert rc == 0, f"guest command failed ({rc}) in {agent}: {command}\n{out}"
    return out


def mock(*replies: dict[str, Any]) -> None:
    """Appends scripted replies to the mock model."""
    server.succeed(
        f"curl -sf -X POST -H 'content-type: application/json' --data {shlex.quote(json.dumps(list(replies)))} {MOCK}/replies"
    )


def mock_request(select: str = ".[-1]", **args: str) -> dict[str, Any]:
    """One model request the mock received, picked by a jq filter in the VM (default: the
    latest). All of them together grow past 100 KB, which the driver's console doesn't carry
    reliably, so only the one needed leaves the VM."""
    jq_args = " ".join(f"--arg {k} {shlex.quote(v)}" for k, v in args.items())
    return json.loads(
        server.succeed(f"curl -sf {MOCK}/requests | jq -ce {jq_args} {shlex.quote(select)}")
    )


def mock_done() -> None:
    """Every scripted reply was used."""
    state = json.loads(server.succeed(f"curl -sf {MOCK}/state"))
    assert state["remaining"] == 0, state


def text(message: dict[str, Any]) -> str:
    content = message.get("content")
    return content if isinstance(content, str) else json.dumps(content)


def tool_result(call_id: str) -> str:
    """What pi sent the model as the result of tool call `call_id` (in the latest request)."""
    for message in mock_request()["messages"]:
        if message.get("role") == "tool" and message.get("tool_call_id") == call_id:
            return text(message)
    raise Exception(f"no result of {call_id} in the last model request")


def conversation() -> list[str]:
    """The latest model request's messages, as text."""
    return [text(m) for m in mock_request()["messages"]]


def tool(call_id: str, name: str, args: dict[str, Any]) -> dict[str, Any]:
    return {"tool_call": {"id": call_id, "name": name, "args": args}}


def bash(call_id: str, label: str, command: str) -> dict[str, Any]:
    """A bash call whose first line (its title in the timeline) is `# <label>`."""
    return tool(call_id, "bash", {"command": f"# {label}\n{command}"})


def say(reply: str) -> dict[str, Any]:
    return {"text": reply}


def push_handshakes() -> int:
    """How many pushes reached the mock push service."""
    return int(server.succeed("journalctl -u push-mock | grep -c 'TLS handshake for push.example.com' || true"))


def logged(agent: str, text: str) -> int:
    """How many lines of the controller's journal name `agent` and contain `text` (counted: a
    `grep -q` would end the pipe early)."""
    return int(server.succeed(f"journalctl -u controlroom | grep 'agent={agent}' | grep -cF {shlex.quote(text)} || true"))


def cursor() -> str:
    """The host journal's position now: a scenario's greps read only what follows it."""
    out = server.succeed("journalctl -n 1 --show-cursor --no-pager")
    return out.strip().splitlines()[-1].removeprefix("-- cursor: ")


def journal(unit: str, since: str) -> str:
    """The command printing `unit`'s journal after the cursor `since`."""
    return f"journalctl -u {unit} --no-pager --after-cursor={shlex.quote(since)}"


def agentd_calls(agent: str, method: str) -> int:
    """How many `method` calls the agent's daemon has handled (its debug log names each)."""
    command = f"sudo journalctl -u controlroom-agentd --no-pager | grep -cF {shlex.quote(f'call {method}')} || true"
    return int(guest_ok(command, agent).strip())


def connections(agent: str = ALPHA) -> int:
    """How often the controller connected to the agent's daemon."""
    return int(server.succeed(f"journalctl -u controlroom | grep 'connected to the agent daemon' | grep -c 'agent={agent}' || true"))


def wait_connected(agent: str, after: int) -> None:
    """Waits until the controller connected to the agent's daemon more than `after` times."""
    server.wait_until_succeeds(f"test $(journalctl -u controlroom | grep 'connected to the agent daemon' | grep -c 'agent={agent}') -gt {after}", timeout=300)


def vm_link(agent: str, name: str) -> str:
    """Where microvm.nix's `current` or `booted` link of the agent's VM points."""
    return server.succeed(f"readlink /var/lib/microvms/{agent}/{name}").strip()


def invocation(unit: str) -> str:
    return server.succeed(f"systemctl show -p InvocationID --value {unit}").strip()


def egress_lines(route: str) -> list[dict[str, Any]]:
    """The egress log's lines of `route`."""
    lines = server.succeed(f"jq -c --arg r {shlex.quote(route)} 'select(.route == $r)' {EGRESS_LOG}")
    return [json.loads(line) for line in lines.splitlines() if line.strip()]


def collect_logs() -> None:
    """Copies the Playwright results, the host's journals, the agent daemon's journal and the
    mock model's requests to $out."""
    server.execute(f"mkdir -p {E2E}")
    units = ["controlroom", "controlroom-accounts", "mock-model", "push-mock", "mock-idp", "nginx"]
    for agent in AGENTS:
        units += [f"controlroom-egress-{agent}", f"microvm@{agent}"]
        server.execute(in_guest("sudo journalctl -u controlroom-agentd --no-pager", agent) + f" > {E2E}/controlroom-agentd-{agent}.log")
    for unit in units:
        server.execute(f"journalctl -u {unit} --no-pager > {E2E}/{unit}.log")
    server.execute(f"cp {EGRESS_LOG} {E2E}/egress.jsonl")
    server.execute(f"curl -sf {MOCK}/requests > {E2E}/mock-requests.json")
    server.copy_from_machine(E2E, "server")
    for log in ("controlroom", "controlroom-accounts", f"controlroom-agentd-{ALPHA}", f"controlroom-agentd-{BETA}"):
        print(server.execute(f"tail -n 120 {E2E}/{log}.log")[1])


# ----------------------------------------------------------------------------- scenarios


def boot() -> None:
    start_all()
    for unit in ("controlroom-accounts", "controlroom", "mock-model", "push-mock", "mock-idp", "nginx"):
        server.wait_for_unit(f"{unit}.service")
    server.wait_until_succeeds(f"curl -sf {HEALTH}")
    server.wait_until_succeeds(f"curl -sfk {BASE_URL}/healthz")
    server.wait_until_succeeds(f"curl -sf {IDP}/.well-known/openid-configuration")
    server.wait_until_succeeds(f"curl -sf {MOCK}/state")
    # agent-alpha starts with the host (autostart); the controller reaches its daemon over vsock.
    server.wait_for_unit(f"microvm@{ALPHA}.service", timeout=600)
    server.wait_until_succeeds(in_guest("true", ALPHA), timeout=600)
    wait_connected(ALPHA, 0)
    # agent-beta doesn't: it sleeps until something is addressed to it (the agents scenario).
    assert server.succeed(f"systemctl show -p ActiveState --value microvm@{BETA}").strip() == "inactive"


def models() -> None:
    """A gateway with its key added in Settings › Models reaches the agent; the session's model
    call goes through the egress, which injects the key the agent never sees."""
    mock(say("Answered through the egress."))
    since = cursor()
    key = server.succeed(f"cat {SECRETS}/model-key").strip()
    Spec("models", E2E_MODEL_KEY_FILE=f"{SECRETS}/model-key").finish()
    mock_done()
    assert "Which key?" in conversation()[-1]
    # The model call went through the account's route with the key injected (the mock answers
    # nothing else), and the test of the key took the same route's rules.
    lines = egress_lines("account:mock")
    assert any(e["path"] == "/v1/chat/completions" and e["status"] == 200 for e in lines), lines
    # pi's agent dir holds the account at its route, with a stand-in.
    models_json = json.loads(guest_ok("cat ~/.pi/agent/models.json"))
    assert models_json["providers"]["mock"]["baseUrl"] == "http://mock.models.internal/v1", models_json
    auth = json.loads(guest_ok("cat ~/.pi/agent/auth.json"))
    assert auth["mock"] == {"type": "api_key", "key": "controlroom-placeholder"}, auth
    # The key is nowhere in the agent's VM, its processes, the egress log or the controller.
    out = guest_ok(f"sudo grep -rlsF -D skip -- {key} /etc /home /var/lib/controlroom /run /tmp /root || true")
    assert out.strip() == "", out
    out = guest_ok("sudo sh -c 'cat /proc/*/environ' 2>/dev/null | tr '\\0' ' '")
    assert key not in out, "the key is in a guest process's environment"
    server.fail(f"grep -F {key} {EGRESS_LOG}")
    out = server.succeed(f"grep -rlsF -- {key} /var/lib/controlroom /var/lib/microvms /var/log/controlroom-egress || true")
    assert out.strip() == "", out
    # The key is stored by the accounts service only, 0600.
    stat = server.succeed(f"stat -c '%a %U' {ACCOUNTS}/models/keys.json").strip()
    assert stat == "600 controlroom-accounts", stat
    server.fail(f"grep -qF {shlex.quote(key)} {ACCOUNTS}/models/providers.json")
    # Every change is logged with the device that made it, never with the key.
    server.succeed("journalctl -u controlroom-accounts | grep 'models: gateway saved' | grep -q Laptop")
    server.succeed(f"{journal('controlroom', since)} | grep 'Settings › Models change' | grep 'user=bob (Bob)' | grep -q Laptop")
    server.fail(f"journalctl -u controlroom -u controlroom-accounts | grep -qF {shlex.quote(key)}")


def sessions() -> None:
    """A session's command runs in its directory in the agent's VM with pi's builtin bash, as
    `agent` without capabilities; the agent daemon and then the controller restart while it runs,
    and the command runs once."""
    mock(
        bash(
            "call_build",
            "build",
            "echo build >> ran.txt; until [ -e .gates/go ]; do sleep 0.2; done; echo built; pwd",
        ),
        say("Built."),
    )
    spec = Spec("sessions")
    spec.step("restart")
    server.wait_until_succeeds(in_guest("test -s ~/work/build-*/ran.txt"))
    work = guest_ok("cd ~/work/build-* && pwd").strip()
    assert work.startswith("/home/agent/work/build-"), work
    # pi runs as `agent` with no capabilities; the daemon as `controlroom` with only what
    # starting pi and stopping it need.
    caps = guest_ok("for p in $(pgrep -u agent -f 'pi.*--mode rpc'); do grep -E '^Cap(Eff|Prm|Amb)' /proc/$p/status; done")
    assert caps.strip() and all(line.split()[1] == "0000000000000000" for line in caps.splitlines()), caps
    daemon = guest_ok("grep -E '^CapAmb' /proc/$(pgrep -u controlroom -f 'controlroom-agentd serve')/status")
    assert daemon.split()[1] == "00000000000000e0", daemon
    before = connections()
    guest_ok("sudo systemctl restart controlroom-agentd")
    wait_connected(ALPHA, before)
    before = connections()
    server.succeed("systemctl restart controlroom")
    server.wait_until_succeeds(f"curl -sf {HEALTH}")
    wait_connected(ALPHA, before)
    guest_ok(f"mkdir -p {work}/.gates && touch {work}/.gates/go")
    spec.release("restart")
    spec.finish()
    mock_done()
    assert int(guest_ok(f"wc -l < {work}/ran.txt").strip()) == 1, "the command ran once"
    result = tool_result("call_build")
    assert "built" in result and work in result, result
    # pi kept its builtin tools next to controlroom's.
    first = mock_request(
        "first(.[] | select(.messages | tostring | contains($prompt)))",
        prompt="Build it",
    )
    tools = {t["function"]["name"] for t in first.get("tools", [])}
    assert {"bash", "read", "edit", "write", "ask_user", "todo", "notify_user"} <= tools, tools
    # Restarting the session's agent ends its old pi in the VM: its supervisor (the daemon's user)
    # may signal what it started as `agent`.
    known = json.loads(guest_ok("sudo -u controlroom controlroom-agentd ctl call sessions.subscribe '{}'"))
    build = next(s for s in known["snapshot"]["sessions"] if s["name"] == "build")
    supervisor = f"/var/lib/controlroom/sessions/{build['id']}/supervisor.json"
    old = json.loads(guest_ok(f"sudo cat {supervisor}"))["child_pid"]
    restart = json.dumps({"op_id": "e2e-restart", "id": build["id"]})
    guest_ok(f"sudo -u controlroom controlroom-agentd ctl call session.restart {shlex.quote(restart)}")
    server.wait_until_succeeds(in_guest(f"! ps -p {old}"), timeout=timedelta(minutes=1))
    server.wait_until_succeeds(in_guest(f"sudo test -e {supervisor}"), timeout=timedelta(minutes=1))


def terminals() -> None:
    """A terminal into agent-alpha's VM from the browser: a login shell as `agent` without
    capabilities in the session's directory under its own supervisor; refused through
    agent-beta's route, which doesn't wake agent-beta; closed from its tab while it runs
    `sleep 1000`, it ends, the command too."""
    spec = Spec("terminals")
    opened = spec.step("terminal")
    terminal = f"/var/lib/controlroom/terminals/{opened['id']}"
    info = json.loads(guest_ok(f"sudo cat {terminal}/supervisor.json"))
    shell = guest_ok(f"ps -o user=,args= -p {info['child_pid']}").split()
    assert shell[0] == "agent" and shell[-1] == "-l", shell
    caps = guest_ok(f"grep -E '^Cap(Eff|Prm|Amb)' /proc/{info['child_pid']}/status")
    assert all(line.split()[1] == "0000000000000000" for line in caps.splitlines()), caps
    cwd = guest_ok(f"sudo readlink /proc/{info['child_pid']}/cwd").strip()
    assert cwd == opened["dir"], (cwd, opened)
    spec.release("terminal")
    spec.step("terminal-sleeping")
    state = server.succeed(f"systemctl show -p ActiveState --value microvm@{BETA}").strip()
    assert state == "inactive", f"a stream through agent-beta's route woke it: {state}"
    server.wait_until_succeeds(in_guest("pgrep -u agent -f '^sleep 1000$'"))
    sleeping = guest_ok("pgrep -u agent -f '^sleep 1000$'").split()
    spec.release("terminal-sleeping")
    closed = spec.step("terminal-closed")
    guest_ok(f"sudo test ! -e {terminal}")
    for pid in [str(info["child_pid"]), *sleeping]:
        server.wait_until_succeeds(in_guest(f"! ps -p {pid}"), timeout=timedelta(seconds=30))
    server.succeed(f"journalctl -u controlroom | grep 'terminal closed' | grep -q {closed['id']}")
    spec.release("terminal-closed")
    spec.finish()


def push_subscribe() -> None:
    """A device (iPhone) turns Web Push on, without a push delay; its subscription points at
    the mock push service."""
    Spec("push").finish()


def notices() -> None:
    """The agent's warning waits while a tab is in use (a negative check over a few seconds, with
    no push delay) and is pushed to the iPhone once both tabs are hidden; an answer to the
    agent's question wakes it."""
    mock(
        tool("call_notify", "notify_user", {"text": "The nightly build failed.", "level": "warning"}),
        say("Told you."),
        tool("call_ask", "ask_user", {"questions": [{"question": "Which branch?", "options": ["main", "dev"]}]}),
        say("Asked."),
        say("Using main."),
    )
    spec = Spec("notices")
    spec.step("push-held")
    time.sleep(5)
    assert push_handshakes() == 0, "a push went out while a tab was in use"
    spec.release("push-held")
    spec.step("push-released")
    web_push()
    spec.release("push-released")
    spec.finish()
    mock_done()
    assert "main" in conversation()[-1], "the answer reached the agent"


def web_push() -> None:
    """The notice was pushed to the iPhone: the hardened server resolved push.example.com,
    passed its SSRF guard, and completed TLS up to rejecting the mock push service's certificate
    (only the public web PKI is trusted), with which the push fails."""
    server.wait_until_succeeds(
        "journalctl -u push-mock | grep -Eq 'TLS handshake for push.example.com: .*(CERTIFICATE|UNKNOWN_CA)'",
        timeout=timedelta(minutes=2),
    )
    server.succeed("journalctl -u controlroom | grep -q 'push failed'")


def schedules() -> None:
    """A schedule's "Run now" sends its message to pi through the server's scheduler."""
    mock(say("Inbox is empty."))
    Spec("schedules").finish()
    mock_done()
    assert "Check inbox/ and report" in conversation()[-1]


def credential() -> None:
    """An expired ChatGPT sign-in, which can't be refreshed here, put into the accounts service as
    `controlroom-accounts login` would; the controller's next push gives the agent's pi the
    provider (a restart of the controller pushes at once). A session on it gets the egress's
    marked 503 and shows the credential problem; its agent isn't restarted."""
    claims = {"https://api.openai.com/auth": {"chatgpt_account_id": "acct-e2e"}, "exp": 1}
    payload = server.succeed(f"echo -n {shlex.quote(json.dumps(claims))} | basenc --base64url -w0 | tr -d =").strip()
    expires = (int(time.time()) - 3600) * 1000
    sign_in = {"openai-codex": {"type": "oauth", "access": f"eyJhbGciOiJub25lIn0.{payload}.", "refresh": "rt-e2e-made-up", "expires": expires}}
    server.succeed(
        f"echo {shlex.quote(json.dumps(sign_in))} > {ACCOUNTS}/agent/auth.json",
        f"chown controlroom-accounts:controlroom-accounts {ACCOUNTS}/agent/auth.json",
        f"chmod 600 {ACCOUNTS}/agent/auth.json",
    )
    before = connections()
    server.succeed("systemctl restart controlroom")
    wait_connected(ALPHA, before)
    server.wait_until_succeeds(in_guest("grep -q openai-codex.models.internal ~/.pi/agent/models.json"))
    Spec("credential").finish()
    # The egress asked for the token and answered the marked 503, each time.
    lines = egress_lines("account:openai-codex")
    assert lines and all(e["status"] == 503 for e in lines), lines
    assert all(e.get("reason", "").startswith("credential problem: ") for e in lines), lines
    # One launch of the session's agent. The session is younger than the heal restart's minimum age,
    # so this holds even if heal took the error for an unreachable model: the guard is the spec's
    # model-unreachable count (and the runtime's heal tests, on an agent old enough).
    transcript = guest_ok("sudo sh -c \"grep -lF 'Hello?' /var/lib/controlroom/sessions/*/transcript.jsonl\"").strip()
    assert len(transcript.splitlines()) == 1, transcript
    metas = guest_ok(f"sudo grep -c '\"dir\":\"meta\"' {transcript}").strip()
    assert metas == "1", f"the agent was relaunched: {metas} launches"
    server.succeed("journalctl -u controlroom-accounts | grep -q 'token refresh failed'")


def agents() -> None:
    """Two agents: a session on each, which the other agent's VM knows nothing of. agent-beta,
    never started (no autostart), sleeps: its first session wakes it, the call held until it is
    back. A CONNECT the egress refused shows on the Agent page. Stopping agent-beta leaves
    agent-alpha working; started again, it answers. A changed configuration of
    agent-beta (a host switch) waits while its session runs a command, then the controller
    restarts the agent on it, once nothing is busy."""
    mock(
        say("Alpha here."),
        say("Beta here."),
        say("Alpha is still here."),
        say("Beta is back."),
        bash("call_wait", "wait", "until [ -e .gates/go ]; do sleep 0.2; done; echo waited"),
        say("Done waiting."),
        say("Beta after the restart."),
    )
    assert server.succeed(f"systemctl show -p ActiveState --value microvm@{BETA}").strip() == "inactive"
    assert logged(BETA, "waking the agent") == 0
    spec = Spec("agents")
    ids = spec.step("isolation")
    # The first call to agent-beta woke it; nobody started it.
    assert logged(BETA, "waking the agent: a call is addressed to it") == 1
    assert logged(BETA, "agent lifecycle") == 0
    # Each agent's daemon has its own session only: the other's isn't even known in its VM.
    for agent, own, other in ((ALPHA, ids["alpha"], ids["beta"]), (BETA, ids["beta"], ids["alpha"])):
        known = guest_ok("sudo -u controlroom controlroom-agentd ctl call sessions.subscribe '{}'", agent)
        assert own in known and other not in known, f"{agent}: {known}"
        guest_ok(f"sudo test -d /var/lib/controlroom/sessions/{own}", agent)
        rc, _ = guest(f"sudo test -e /var/lib/controlroom/sessions/{other}", agent)
        assert rc != 0, f"{agent} has {other}"
    spec.release("isolation")

    spec.step("egress")
    # A CONNECT to a host off agent-alpha's allowlist: its egress refuses and logs it, and the
    # Agent page reads it from the log.
    guest("curl -s -o /dev/null -x http://127.0.0.1:3128 https://example.net/", ALPHA)
    server.wait_until_succeeds(f"grep '\"host\":\"example.net\"' {EGRESS_LOG} | grep -q '\"decision\":\"denied\"'")
    spec.release("egress")

    spec.step("stopped")
    state = server.succeed(f"systemctl show -p ActiveState --value microvm@{BETA}").strip()
    assert state == "inactive", state
    server.succeed(f"journalctl -u controlroom | grep 'agent lifecycle' | grep 'agent={BETA}' | grep -q Laptop")
    spec.release("stopped")

    spec.step("configured")
    booted, unit = vm_link(BETA, "booted"), f"microvm@{BETA}"
    running = invocation(unit)
    server.succeed("/run/current-system/specialisation/beta-changed/bin/switch-to-configuration test")
    current = vm_link(BETA, "current")
    assert current != booted, current
    spec.release("configured")
    spec.step("busy")
    # The UI showed the waiting update; nothing restarted while the session runs its command.
    assert invocation(unit) == running and vm_link(BETA, "booted") == booted
    work = guest_ok("cd ~/work/on-beta-* && pwd", BETA).strip()
    before = connections(BETA)
    guest_ok(f"mkdir -p {work}/.gates && touch {work}/.gates/go", BETA)
    spec.release("busy")

    spec.step("restarted")
    # Restarted on the new configuration (its unit started anew, and booted what is declared).
    server.wait_until_succeeds(f"test \"$(systemctl show -p InvocationID --value {unit})\" != {running}", timeout=300)
    server.wait_until_succeeds(f"test \"$(readlink /var/lib/microvms/{BETA}/booted)\" = {current}", timeout=300)
    server.succeed(f"journalctl -u controlroom | grep 'restarting the agent' | grep 'agent={BETA}' | grep -q 'no session is busy'")
    wait_connected(BETA, before)
    # The restart kept the agent's home: the session's directory and what its command wrote.
    server.wait_until_succeeds(in_guest(f"test -e {work}/.gates/go", BETA), timeout=300)
    spec.release("restarted")
    spec.finish()
    mock_done()
    assert "After the restart?" in conversation()[-1]


def users() -> None:
    """Two users in two browsers, signed in through the mock OIDC provider: alice, a user (the
    group `users`), and bob, an admin in it. A session bob starts on agent-alpha (the group's) is
    alice's too, live; agent-beta (bob's) is unknown to alice, and her direct call about its
    session is refused without reaching it (agent-beta's daemon handles no session.subscribe
    meanwhile). Settings › Models is the admins'. The session bob created is logged with him."""
    mock(say("Hello both."))
    since = cursor()
    spec = Spec("users")
    spec.step("refusing")
    subscribed = agentd_calls(BETA, "session.subscribe")
    # Bob's open session on agent-beta subscribed: the count counts.
    assert subscribed > 0, "agent-beta's daemon logged no session.subscribe"
    spec.release("refusing")
    spec.step("refused")
    assert agentd_calls(BETA, "session.subscribe") == subscribed, "a call of alice's reached agent-beta"
    spec.release("refused")
    spec.finish()
    mock_done()
    server.succeed(f"{journal('controlroom', since)} | grep 'session created' | grep 'agent={ALPHA}' | grep -q 'user=bob (Bob)'")


def idle() -> None:
    """agent-beta, stopped after a minute without work (a host switch to `beta-idle` declares it;
    nothing restarts), sleeps: its VM unit stops and the UI says so. A prompt from the browser wakes
    it and is answered in that one action (the call waits for the agent); asleep again, a
    schedule's due time wakes it."""
    mock(say("Awake again."), say("Woken by the schedule."))
    unit = f"microvm@{BETA}"
    running, current = invocation(unit), vm_link(BETA, "current")
    server.succeed("/run/booted-system/specialisation/beta-idle/bin/switch-to-configuration test")
    assert invocation(unit) == running and vm_link(BETA, "current") == current, "the switch restarted agent-beta"
    manifest = json.loads(server.succeed("cat /etc/controlroom/agents.json"))
    assert {a["name"]: a["idle_stop_s"] for a in manifest["agents"]} == {ALPHA: 1800, BETA: 60}, manifest
    woken_before = logged(BETA, "waking the agent")
    spec = Spec("idle")
    for asleep, woken in (("asleep", "woken"), ("asleep-again", "scheduled")):
        spec.step(asleep)
        server.wait_until_succeeds(f"test $(systemctl show -p ActiveState --value {unit}) = inactive", timeout=120)
        spec.release(asleep)
        spec.step(woken)
        assert server.succeed(f"systemctl show -p ActiveState --value {unit}").strip() == "active"
        spec.release(woken)
    spec.finish()
    mock_done()
    assert "Wake up and report" in conversation()[-1]
    stops = logged(BETA, "stopping the agent: it is idle")
    wakes = logged(BETA, "waking the agent")
    assert stops >= 2 and wakes - woken_before == 2, (stops, wakes, woken_before)
    # agent-alpha, which never idled for its half hour, never slept.
    assert logged(ALPHA, "stopping the agent: it is idle") == 0


try:
    boot()
    models()
    sessions()
    terminals()
    push_subscribe()
    notices()
    schedules()
    credential()
    agents()
    users()
    idle()
except Exception:
    collect_logs()
    raise

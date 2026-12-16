# pyright: reportUndefinedVariable=false
# The VM end-to-end test script (see ./e2e.nix, which prepends RUNNER). The NixOS test driver
# defines the machine (`server`) and start_all, and type-checks the script with them.
#
# Each scenario runs one Playwright spec (web/e2e-vm/<name>.spec.ts) on `server` in the
# background. When a spec needs something done outside the browser it reaches a *step*: it
# writes `<gates>/<step>.reached` (a JSON payload) and waits for `<step>.release`. This script
# serves the steps in order, doing what a user or an operator would do, and scripts the mock
# model before each scenario. The agent's long commands wait for gate files in their session's
# directory, which this script creates. Nothing waits on a fixed delay except the one negative
# check (a push must not go out while a tab is in use).

import json
import shlex
import time
from datetime import timedelta
from typing import Any

E2E = "/tmp/e2e"
GATES = f"{E2E}/gates"
BASE_URL = "http://127.0.0.1:8080"
SPEC_TIMEOUT = timedelta(minutes=15)
MOCK = "http://127.0.0.1:4000/control"
SECRETS = "/var/lib/controlroom-e2e"
STATE = "/var/lib/controlroom-agent"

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
            "E2E_TOKEN_FILE": "/var/lib/controlroom/dev-token",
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


def collect_logs() -> None:
    """Copies the Playwright results, the server's and agent daemon's journals and state and the
    mock model's requests to $out."""
    server.execute(f"mkdir -p {E2E}")
    for unit in ("controlroom", "controlroom-agent", "mock-model", "push-mock"):
        server.execute(f"journalctl -u {unit} --no-pager > {E2E}/{unit}.log")
    server.execute(f"curl -sf {MOCK}/requests > {E2E}/mock-requests.json")
    server.execute(
        f"tar -C /var/lib -czf {E2E}/controlroom-agent-state.tgz --exclude=agent/auth.json controlroom-agent"
    )
    server.copy_from_machine(E2E, "server")
    print(server.execute(f"tail -n 150 {E2E}/controlroom.log")[1])
    print(server.execute(f"tail -n 150 {E2E}/controlroom-agent.log")[1])


# ----------------------------------------------------------------------------- scenarios


def boot() -> None:
    start_all()
    server.wait_for_unit("controlroom-agent.service")
    server.wait_for_unit("controlroom.service")
    server.wait_for_unit("mock-model.service")
    server.wait_for_unit("push-mock.service")
    server.wait_until_succeeds(f"curl -sf {BASE_URL}/healthz")
    server.wait_until_succeeds(f"curl -sf {MOCK}/state")
    server.wait_until_succeeds("journalctl -u controlroom | grep -q 'connected to the agent daemon'")
    # The model key is the agent daemon's credential, never pi's or the web server's.
    server.fail(f"grep -rq sk-e2e- {STATE}/agent")


def sessions() -> None:
    """A session's command runs in its directory with pi's builtin bash; the agent daemon
    restarts while it runs, and the command runs once."""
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
    server.wait_until_succeeds(f"test -s {STATE}/sessions/*/work/ran.txt")
    work = server.succeed(f"dirname {STATE}/sessions/*/work/ran.txt").strip()
    server.succeed("systemctl restart controlroom-agent")
    server.wait_for_unit("controlroom-agent.service")
    server.succeed(f"mkdir -p {work}/.gates && touch {work}/.gates/go")
    spec.release("restart")
    spec.finish()
    mock_done()
    assert int(server.succeed(f"wc -l < {work}/ran.txt").strip()) == 1, "the command ran once"
    result = tool_result("call_build")
    assert "built" in result and work in result, result
    # pi kept its builtin tools next to controlroom's.
    first = mock_request(
        "first(.[] | select(.messages | tostring | contains($prompt)))",
        prompt="Build it",
    )
    tools = {t["function"]["name"] for t in first.get("tools", [])}
    assert {"bash", "read", "edit", "write", "ask_user", "todo", "notify_user"} <= tools, tools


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


def models() -> None:
    """A gateway added in Settings › Models (its key typed in the UI, no Nix credential) runs a
    new session; the server's Nix-declared `mock` stays the default of every other scenario."""
    mock(say("Answered through the UI key."))
    Spec("models", E2E_MODEL_KEY_FILE=f"{SECRETS}/model-key").finish()
    mock_done()
    assert "Which key?" in conversation()[-1]
    # The key is stored by the agent daemon only, 0600, and never in a session's files.
    key = server.succeed(f"cat {SECRETS}/model-key").strip()
    stat = server.succeed(f"stat -c '%a %U' {STATE}/models/keys.json").strip()
    assert stat == "600 controlroom-agent", stat
    server.fail(f"grep -rqF {shlex.quote(key)} {STATE}/sessions {STATE}/models/providers.json")
    # Every change is logged with the device that made it, never with the key.
    server.succeed("journalctl -u controlroom-agent | grep 'models: gateway saved' | grep -q Laptop")
    server.succeed("journalctl -u controlroom | grep 'Settings › Models change' | grep -q Laptop")
    server.fail(f"journalctl -u controlroom -u controlroom-agent | grep -qF {shlex.quote(key)}")


try:
    boot()
    sessions()
    push_subscribe()
    notices()
    schedules()
    models()
except Exception:
    collect_logs()
    raise

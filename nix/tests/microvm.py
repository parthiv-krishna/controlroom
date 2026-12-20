# pyright: reportUndefinedVariable=false
# The microVM test script (see ./microvm.nix). The NixOS test driver defines `host`,
# `public`, `start_all` and `subtest`, and type-checks the script with them.
import json
import re
import shlex
import time

ALPHA = "agent-alpha"
BETA = "agent-beta"
RUN = f"/run/controlroom-agents/{ALPHA}"
VSOCK = f"{RUN}/vsock.sock"
API = f"{RUN}/api.sock"
EGRESS_SOCKET = f"{VSOCK}_3128"
STATE = f"/var/lib/microvms/{ALPHA}"
LOG = f"/var/log/controlroom-egress/{ALPHA}/egress.jsonl"
UNIT = f"microvm@{ALPHA}.service"
EGRESS = f"controlroom-egress-{ALPHA}.service"
EGRESS_USER = f"cr-egress-{ALPHA}"
ACCOUNTS_LOG = "/run/fake-accounts/requests.jsonl"


def measure(name: str, value: object) -> None:
    print(f"MEASURE {name} {value}")


def as_user(user: str, command: str) -> str:
    return f"runuser -u {user} -- {command}"


def as_controller(command: str) -> str:
    """Runs `command` as the controller's user (no root: polkit and the socket group)."""
    return as_user("controlroom", command)


def guest(command: str, timeout: int = 900) -> tuple[int, str]:
    """Runs `command` in a login shell as `agent` in the guest; returns (status, output)."""
    return host.execute(
        as_controller(f"microvm-exec run {VSOCK} 1025 {shlex.quote(command)}"),
        timeout=timeout,
    )


def guest_ok(command: str, timeout: int = 900) -> str:
    rc, out = guest(command, timeout)
    assert rc == 0, f"guest command failed ({rc}): {command}\n{out}"
    return out


def http_code(curl_args: str) -> str:
    """The status code curl gets in the guest (through the proxy variables)."""
    return guest_ok(f"curl -sS -o /dev/null -w '%{{http_code}}' {curl_args}").strip()


def log_entries() -> list[dict]:
    text = host.succeed(f"cat {LOG}")
    return [json.loads(line) for line in text.splitlines() if line.strip()]


def accounts_requests() -> list[dict]:
    text = host.succeed(f"cat {ACCOUNTS_LOG} 2>/dev/null || true")
    return [json.loads(line) for line in text.splitlines() if line.strip()]


def start_vm(label: str) -> None:
    started = time.monotonic()
    # Type=notify: returns once the guest's systemd reports it booted.
    host.succeed(as_controller(f"systemctl start {UNIT}"), timeout=600)
    measure(f"{label}_unit_ready_s", round(time.monotonic() - started, 2))
    host.wait_until_succeeds(as_controller(f"microvm-exec run {VSOCK} 1025 true"), timeout=600)
    measure(f"{label}_guest_ready_s", round(time.monotonic() - started, 2))


def secret() -> str:
    return "head -c 32 /dev/urandom | sha256sum | cut -c1-40"


start_all()
public.wait_for_open_port(8443)
host.wait_for_unit("multi-user.target")
host.succeed("test -c /dev/kvm")

with subtest("secrets exist only on the host"):
    host.succeed(
        "install -d -m 0700 /run/secrets",
        *[f"{secret()} > /run/secrets/{name}" for name in ["model-key", "forge-token", "api-key", "beta-key"]],
    )
    secrets = {
        name: host.succeed(f"cat /run/secrets/{name}").strip()
        for name in ["model-key", "forge-token", "api-key", "beta-key"]
    }
    host.succeed("systemctl start mock-model mock-forge mock-http-api mock-self nix-serve fake-accounts")
    for port in [4000, 3000, 3100, 5000]:
        host.wait_for_open_port(port)
    host.wait_for_file("/run/controlroom-accounts/credentials.sock")

with subtest("the manifest lists the declared agents"):
    manifest = json.loads(host.succeed("cat /etc/controlroom/agents.json"))
    assert manifest["version"] == 1, manifest
    agents = {a["name"]: a for a in manifest["agents"]}
    alpha = agents[ALPHA]
    assert set(agents) == {ALPHA, BETA}, manifest
    assert alpha["vsock_socket"] == VSOCK and alpha["vm_unit"] == UNIT, alpha
    assert alpha["vm_state_dir"] == f"/var/lib/microvms/{ALPHA}", alpha
    assert alpha["egress_unit"] == EGRESS and alpha["egress_user"] == EGRESS_USER, alpha
    assert alpha["egress_log"] == LOG and alpha["memory"] == 2048 and alpha["vcpus"] == 2, alpha
    assert {(r["name"], r["host"]) for r in alpha["routes"]} == {
        ("forge", "forge.internal"),
        ("api", "api.internal"),
        ("cache", "cache.internal"),
    }, alpha
    assert alpha["accounts"] == ["mock", "expired"], alpha
    assert alpha["egress_allow"] == [
        "public.example.com:8443",
        "loopback.example.com:4000",
        "self.example.com:8443",
    ], alpha
    # Stopped after the default 30 idle minutes; beta never.
    assert alpha["idle_stop_s"] == 1800 and agents[BETA]["idle_stop_s"] is None, manifest
    # Admins only (no access list); beta is alice's and the group staff's.
    assert alpha["access"] == {"users": [], "groups": []}, alpha
    assert agents[BETA]["access"] == {"users": ["alice"], "groups": ["staff"]}, manifest
    print(json.dumps(manifest, indent=1))

with subtest("the controller's user starts the agent (polkit) and reaches its vsock"):
    host.fail(as_controller("systemctl start nix-serve.service"))
    start_vm("cold_boot")
    host.succeed(f"systemctl is-active {EGRESS}")
    out = guest_ok("echo marker-$((6*7)); id -un; hostname")
    assert "marker-42" in out and "agent" in out and ALPHA in out, out

with subtest("the guest's service notifications reach the VM unit as READY=1 only"):
    # microvm.nix forwards vsock port 8888 to the unit's notify socket; controlroom-vmnotify
    # sits in between.
    assert host.succeed(f"systemctl show -p StatusText --value {UNIT}").strip() == "", UNIT
    for message in ["STATUS=spoofed-by-the-guest", "STOPPING=1", "MAINPID=1", "WATCHDOG=trigger"]:
        guest_ok(f"printf {message} | socat -T2 - VSOCK-CONNECT:2:8888")
    for _ in range(5):
        time.sleep(1)
        assert host.succeed(f"systemctl is-active {UNIT}").strip() == "active"
        assert "spoofed" not in host.succeed(f"systemctl show -p StatusText --value {UNIT}")
    guest_ok("true")

with subtest("the guest has no links or routes, and vsock reaches only its egress"):
    out = guest_ok("ip -o link | cut -d: -f2; echo routes: $(ip route; ip -6 route)")
    assert out.split() == ["lo", "routes:"], out
    rc, out = guest("curl -sS --noproxy '*' --max-time 5 http://192.168.1.1:4000/")
    assert rc != 0, out
    for port in [22, 1024, 4000, 5000]:
        rc, out = guest(f"echo x | socat -T2 - VSOCK-CONNECT:2:{port}")
        assert rc != 0, (port, out)
    rc, out = guest("echo x | socat -T2 - VSOCK-CONNECT:1:3128")
    assert rc != 0, out

with subtest("file routes inject their secret, replacing the guest's"):
    out = guest_ok("curl -sS -H 'Authorization: Bearer guest-made-up' http://forge.internal/api/v1/user")
    assert "agent-alpha" in out, out
    out = guest_ok("curl -sS -H 'X-Api-Key: controlroom-placeholder' http://api.internal/api/v1/query")
    assert "demo service started" in out, out
    # Origin-form through the bridge's :80 too (the route hosts resolve to it).
    out = guest_ok("curl -sS --noproxy '*' http://api.internal/api/v1/query")
    assert "demo service started" in out, out
    entries = [e for e in log_entries() if e.get("route") in ("forge", "api")]
    assert len(entries) == 3 and all(e["status"] == 200 for e in entries), entries
    # Every log line goes to the journal too.
    host.wait_until_succeeds(f"journalctl -u {EGRESS} -o cat | grep -F '\"route\":\"forge\"'")

with subtest("account routes come from the credentials socket"):
    for args in ["", "--proxytunnel "]:
        out = guest_ok(f"curl -sS {args}-H 'Authorization: Bearer controlroom-placeholder' http://mock.models.internal/v1/models")
        assert "mock-model" in out, out
    requests = accounts_requests()
    assert {r["agent"] for r in requests} == {ALPHA}, requests
    # One route and one token, then the egress's cache.
    assert [(r["method"], r["account"]) for r in requests] == [("route", "mock"), ("token", "mock")], requests
    entries = [e for e in log_entries() if e.get("route") == "account:mock"]
    assert len(entries) == 2 and all(e["status"] == 200 for e in entries), entries

with subtest("the guest never sees a secret"):
    for name in ["model-key", "forge-token", "api-key"]:
        value = secrets[name]
        rc, out = guest(f"sudo grep -rlF -D skip {value} /etc /home /var/lib/controlroom /nix/.rw-store /tmp /root 2>/dev/null")
        assert rc == 1, (name, out)
        out = guest_ok("sudo cat /proc/*/environ 2>/dev/null | tr '\\0' ' '; env")
        assert value not in out, name
        host.fail(f"grep -rlF {value} {STATE}")
        host.fail(f"grep -F {value} {LOG}")
    # The guest is root in its VM.
    assert guest_ok("sudo id -u").strip() == "0"
    # pi's configuration from the Nix file.
    assert guest_ok("cat /etc/controlroom/pi/AGENTS.md").strip() == "Work in ~/work."
    assert json.loads(guest_ok("cat /etc/controlroom/pi/settings.json")) == {"defaultProvider": "mock"}

with subtest("path rules are default-deny on the normalized path"):
    checks = [
        ("http://api.internal/api/v1/admin", "403"),
        ("--path-as-is http://api.internal/api/v1/../../admin", "403"),
        ("--path-as-is http://api.internal/api/v1/%2e%2e/query", "403"),
        ("--path-as-is http://api.internal/api/v1/query/..%2f..%2fadmin", "400"),
        ("--path-as-is http://api.internal/../../etc/passwd", "400"),
        ("-X POST http://api.internal/api/v1/query", "403"),
        ("http://forge.internal/api/v2/user", "403"),
        ("http://mock.models.internal/v1/organizations", "403"),
        ("http://other.models.internal/v1/models", "403"),
        # Normalized, then allowed.
        ("--path-as-is http://api.internal//api/./v1/x/../query", "200"),
    ]
    for args, expected in checks:
        assert http_code(args) == expected, (args, expected)
    denied = [e for e in log_entries() if e["decision"] == "denied" and e["kind"] == "route"]
    assert len(denied) == len(checks) - 1, denied
    assert any(e.get("reason") == "account other is not declared for this agent" for e in log_entries())

with subtest("a credential that can't be produced is a marked 503"):
    out = guest_ok("curl -sS -D - http://expired.models.internal/v1/models")
    assert out.startswith("HTTP/1.1 503"), out
    assert "x-controlroom-credential-problem: expired" in out.lower(), out
    entry = log_entries()[-1]
    assert entry["status"] == 503 and "sign in again" in entry["reason"], entry

with subtest("a rotated secret is read on reload"):
    host.succeed(f"{secret()} > /run/secrets/forge-token")
    assert http_code("http://forge.internal/api/v1/user") == "401"
    host.succeed(f"systemctl reload {EGRESS}")
    # The proxy reads the refreshed credential on the SIGHUP the reload sends.
    for _ in range(20):
        if http_code("http://forge.internal/api/v1/user") == "200":
            break
        time.sleep(0.5)
    else:
        raise AssertionError("the rotated forge token was not picked up")
    secrets["forge-token"] = host.succeed("cat /run/secrets/forge-token").strip()

with subtest("CONNECT follows the allowlist and the denied networks, and denials are logged"):
    out = guest_ok("curl -sS --proxytunnel http://public.example.com:8443/")
    assert '"public"' in out, out
    rc, out = guest("curl -sS --proxytunnel http://blocked.example.com:8443/")
    assert rc != 0 and "403" in out, out
    # Allowlisted, but it resolves to the host's loopback.
    rc, out = guest("curl -sS --proxytunnel http://loopback.example.com:4000/v1/models")
    assert rc != 0 and "403" in out, out
    connects = [e for e in log_entries() if e["kind"] == "connect"]
    public = next(e for e in connects if e["host"] == "public.example.com")
    assert public["decision"] == "allowed" and public["bytes_down"] > 0, public
    blocked = next(e for e in connects if e["host"] == "blocked.example.com")
    assert blocked["decision"] == "denied" and blocked["status"] == 403, blocked
    assert "not on the allowlist" in blocked["reason"], blocked
    loopback = next(e for e in connects if e["host"] == "loopback.example.com")
    assert "denied networks" in loopback["reason"], loopback
    # Allowlisted, outside the denied networks, but the host's own address (a site listens).
    host.wait_until_succeeds("curl -sS http://self.example.com:8443/")
    rc, out = guest("curl -sS --proxytunnel http://self.example.com:8443/")
    assert rc != 0 and "403" in out, out
    own = next(e for e in log_entries() if e["host"] == "self.example.com")
    assert "this host's own addresses" in own["reason"], own

with subtest("the guest can't reach the host's other services"):
    for target in ["127.0.0.1:4000", f"{ALPHA}:22", "localhost:5000", "192.168.1.1:4000"]:
        rc, out = guest(f"curl -sS --max-time 5 --proxytunnel http://{target}/")
        assert rc != 0, (target, out)
        assert http_code(f"--max-time 5 http://{target}/") == "403", target

with subtest("nix shell nixpkgs#hello works in the guest, through the cache route"):
    started = time.monotonic()
    out = guest_ok("nix shell nixpkgs#hello -c hello", timeout=1200)
    measure("nix_shell_hello_s", round(time.monotonic() - started, 2))
    assert "Hello, world!" in out, out
    cache = [e for e in log_entries() if e.get("route") == "cache"]
    paths = [e["path"] for e in cache]
    assert "/nix-cache-info" in paths, paths
    assert any(p.endswith(".narinfo") for p in paths), paths
    assert any(p.startswith("/nar/") for p in paths), paths
    measure("cache_bytes_down", sum(e["bytes_down"] for e in cache))
    out = guest_ok("readlink -f $(nix shell nixpkgs#hello -c sh -c 'command -v hello')")
    found = re.search(r"/nix/store/[a-z0-9]{32}-hello-[^/\s]+", out)
    assert found is not None, out
    hello_path = found.group(0)

with subtest("the guest's clock follows the host's"):
    guest_ok("test -c /dev/ptp0")
    guest_ok("chronyc waitsync 60 0.1 0 1", timeout=120)
    out = guest_ok("chronyc -n tracking")
    assert "PHC0" in out and "Normal" in out, out
    print(out)

    def offset() -> float:
        guest_now = float(guest_ok("date +%s.%N"))
        return abs(guest_now - float(host.succeed("date +%s.%N")))

    measure("clock_offset_s", round(offset(), 3))
    assert offset() < 2, offset()
    # A large offset (an hour) is stepped away.
    guest_ok("sudo date -s @$(( $(date +%s) - 3600 ))")
    started = time.monotonic()
    for _ in range(60):
        if offset() < 2:
            break
        time.sleep(1)
    else:
        raise AssertionError(f"the guest's clock stays off by {offset()} s")
    measure("clock_step_back_s", round(time.monotonic() - started, 2))

with subtest("each agent's egress reaches only its own sockets, logs and credentials"):
    host.succeed(f"systemctl start controlroom-egress-{BETA}.service")
    host.wait_for_file(f"/run/controlroom-agents/{BETA}/vsock.sock_3128")
    print(host.succeed(
        "stat -c '%A %U:%G %n' /run/controlroom-agents/* /run/controlroom-agents/*/* "
        "/var/log/controlroom-egress/* /var/log/controlroom-egress/*/* /run/controlroom-accounts/*",
        f"getfacl -p {RUN}",
    ))
    connect = "socat -u /dev/null UNIX-CONNECT:"
    # Alpha's egress: not beta's listener, credentials or log; not alpha's guest or VMM.
    host.fail(as_user(EGRESS_USER, f"{connect}/run/controlroom-agents/{BETA}/vsock.sock_3128"))
    host.fail(as_user(EGRESS_USER, f"cat /run/credentials/controlroom-egress-{BETA}.service/api"))
    host.fail(as_user(EGRESS_USER, f"ls /var/log/controlroom-egress/{BETA}"))
    host.fail(as_user(EGRESS_USER, f"{connect}{VSOCK}"))
    host.fail(as_user(EGRESS_USER, f"{connect}{API}"))
    host.fail(as_user(EGRESS_USER, "cat /run/secrets/forge-token"))
    # The controller: the guest's vsock (as the command channel shows) and the logs, but not
    # the VMM's API or the egress listeners, nor the secrets.
    host.succeed(as_controller(f"cat {LOG} /var/log/controlroom-egress/{BETA}/egress.jsonl"))
    host.fail(as_controller(f"{connect}{API}"))
    host.fail(as_controller(f"{connect}{EGRESS_SOCKET}"))
    host.fail(as_controller(f"cat /run/credentials/{EGRESS}/forge"))
    # Others: nothing.
    host.fail(as_user("nobody", f"cat {LOG}"))
    host.fail(as_user("nobody", f"{connect}{VSOCK}"))
    host.fail(as_user("nobody", f"{connect}{EGRESS_SOCKET}"))
    # The VM unit's sockets are owner-only from their creation (UMask); only the guest's vsock
    # socket opens, to the controller's group.
    assert host.succeed(f"systemctl show -p UMask --value {UNIT}").strip() == "0077"
    stats = host.succeed(f"stat -c '%a %n' {RUN}/*").splitlines()
    modes = {name: mode for mode, name in (line.split(" ", 1) for line in stats)}
    assert modes == {
        API: "600",
        f"{API}.lock": "600",
        VSOCK: "660",
        EGRESS_SOCKET: "660",
        f"{VSOCK}_8888": "700",
        f"{RUN}/notify.sock": "600",
    }, modes
    # The credentials socket names the agent by the peer's uid.
    host.succeed("echo '{\"method\":\"route\",\"account\":\"mock\"}' > /tmp/route-request.json")
    out = host.succeed(as_user(
        f"cr-egress-{BETA}",
        "socat -t5 - UNIX-CONNECT:/run/controlroom-accounts/credentials.sock < /tmp/route-request.json",
    ))
    assert "not_declared" in out, out
    assert accounts_requests()[-1]["agent"] == BETA
    host.fail(as_user("nobody", f"{connect}/run/controlroom-accounts/credentials.sock"))

with subtest("virtiofsd serves the store read-only, in its sandbox"):
    args = host.succeed("ps -C virtiofsd -o args=")
    for flag in ["--readonly", "--sandbox=namespace", "--seccomp=kill"]:
        assert flag in args, (flag, args)
    rc, out = guest("sudo mount -o remount,rw /nix/.ro-store; sudo touch /nix/.ro-store/written-by-the-guest")
    assert rc != 0, out
    host.fail("test -e /nix/store/written-by-the-guest")

with subtest("the controller manages only the declared agents' VMs"):
    for unit in ["nix-serve.service", EGRESS, "nix-daemon.service"]:
        host.fail(as_controller(f"systemctl stop {unit}"))
        host.fail(as_controller(f"systemctl restart {unit}"))

with subtest("measurements: memory and disk"):
    print(guest_ok("systemd-analyze 2>/dev/null | head -1"))
    measure("guest_mem_used_mib", guest_ok("free -m | awk '/^Mem:/ {print $3}'").strip())
    measure("guest_mem_available_mib", guest_ok("free -m | awk '/^Mem:/ {print $7}'").strip())
    measure("host_ch_rss_kib", host.succeed("ps -C cloud-hypervisor -o rss= | awk '{s+=$1} END {print s}'").strip())
    measure("host_virtiofsd_rss_kib", host.succeed("ps -C virtiofsd -o rss= | awk '{s+=$1} END {print s}'").strip())
    measure("host_egress_rss_kib", host.succeed("ps -C controlroom-egr -o rss= | awk '{s+=$1} END {print s}'").strip())
    measure("guest_closure_bytes", guest_ok("nix path-info -S /run/current-system 2>/dev/null").split()[-1])
    measure("host_volumes_allocated", host.succeed(f"du -sh {STATE}/volumes/*.img | tr '\\t\\n' '= '").strip())

with subtest("home and state survive a restart; the store overlay is scratch"):
    host.succeed(f"btrfs subvolume show {STATE}/volumes")
    guest_ok("echo v1 > ~/work/state.txt && sudo sh -c 'echo s1 > /var/lib/controlroom/state.txt' && sync")
    started = time.monotonic()
    host.succeed(as_controller(f"systemctl restart {UNIT}"), timeout=600)
    host.wait_until_succeeds(as_controller(f"microvm-exec run {VSOCK} 1025 true"), timeout=600)
    measure("warm_reboot_guest_ready_s", round(time.monotonic() - started, 2))
    assert guest_ok("cat ~/work/state.txt").strip() == "v1"
    assert guest_ok("sudo cat /var/lib/controlroom/state.txt").strip() == "s1"
    assert guest_ok("stat -c '%U %a' /var/lib/controlroom").strip() == "controlroom 700"
    rc, out = guest(f"nix path-info {hello_path}")
    assert rc != 0, out

with subtest("the controller stops the agent"):
    host.succeed(as_controller(f"systemctl stop {UNIT}"), timeout=300)
    host.fail(f"systemctl is-active {UNIT}")

print(host.succeed(f"tail -n 5 {LOG}"))

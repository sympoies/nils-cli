"""Installed, opt-in checks. Run only through claude-auth-acceptance.py."""

import errno
import hashlib
import json
import os
from pathlib import Path
import secrets
import socket
import ssl
import subprocess
import sys
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import claude_auth_inference as api
import claude_auth_sandbox as sandbox
import native_notice_runtime as control
from native_notice_runtime import Refused, wait_for

HOME = Path("/f/home")
ID = "auth-probe"
SESSION = "/sessions/" + ID
RECORD = HOME / "state/sessions" / ID / "session.json"
TMUX = str(HOME / "private-tmux")
BROKER = [sys.executable, "-IB", str(HERE / "auth-publication/broker.py"),
          "--root", str(HOME), "--live"]
DRAFT = "SyntheticDraft"
VERSIONS = {"agent-session": "1.47.20", "agent-hook": "1.47.20", "claude": "2.1.354"}


def require(condition, reason):
    if not condition:
        raise Refused(reason)


def run(*args, **options):
    return subprocess.run(args, capture_output=True, check=True, timeout=15,
                          text=True, **options).stdout.strip()


def probe(listener):
    require(HERE == Path("/fixture") and os.getuid() != 0 and Path.home() == HOME
            and Path.cwd() == HOME and not HOME.is_symlink() and not any(HOME.iterdir())
            and HOME.stat().st_uid == os.getuid() and HOME.stat().st_mode & 0o777 == 0o700,
            "private-home-required")
    require(sandbox.canonical(Path("/proc/self/mountinfo").read_text()), "cgroup-mount")
    require(sandbox.offline() and listener.getsockname() == ("127.0.0.1", 443), "network")
    require({a[4][0] for a in socket.getaddrinfo("api.anthropic.com", 443)} == {"127.0.0.1"},
            "resolution")
    for family, address in [(socket.AF_INET, "192.0.2.1"), (socket.AF_INET6, "2001:db8::1")]:
        with socket.socket(family) as s:
            s.settimeout(1)
            require(s.connect_ex((address, 443)) == errno.ENETUNREACH, "egress")
    with socket.create_connection(("api.anthropic.com", 443), timeout=2):
        listener.settimeout(2)
        listener.accept()[0].close()
        listener.settimeout(None)
    Path("/f/net").write_text(os.readlink("/proc/self/ns/net"))
    versions()


def versions():
    for name, version in VERSIONS.items():
        banner = run(name, "--version")
        expected = version + " (Claude Code)" if name == "claude" else name + " " + version
        require((banner if name == "claude" else banner.partition(" (")[0]) == expected, "version")
    require(run("tmux", "-V") == "tmux 3.6", "version")


def server_context():
    ctx = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
    ctx.minimum_version = ssl.TLSVersion.TLSv1_2
    return ctx


def tls(listener):
    run("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "ca.key",
        "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-out", "ca.crt",
        "-days", "1", "-subj", "/CN=Disposable")
    run("openssl", "req", "-newkey", "rsa:2048", "-nodes", "-keyout", "server.key",
        "-out", "server.csr", "-subj", "/CN=api.anthropic.com")
    Path("ext").write_text("subjectAltName=DNS:api.anthropic.com\nextendedKeyUsage=serverAuth\n")
    run("openssl", "x509", "-req", "-in", "server.csr", "-CA", "ca.crt", "-CAkey", "ca.key",
        "-CAcreateserial", "-out", "server.crt", "-days", "1", "-extfile", "ext")
    ctx = server_context()
    ctx.load_cert_chain("server.crt", "server.key")
    return ctx.wrap_socket(listener, server_side=True)


def publish(verb, name, generation):
    run(*BROKER, verb, "--account", name, "--generation", str(generation))


def configure():
    for directory in ("work", "state", "projects", "tmux"):
        Path(directory).mkdir(mode=0o700)
    Path(TMUX).write_text(
        '#!/bin/sh\nunset TMUX TMUX_PANE\nexec /usr/bin/tmux -S /f/home/tmux/private.sock '
        '-f /dev/null "$@"\n')
    Path(TMUX).chmod(0o700)
    os.environ.update(AGENT_SESSION_TMUX_BIN=TMUX, AGENT_SESSION_TMUX_SCOPE="1",
                      AGENT_SESSION_STATE_DIR=str(HOME / "state"),
                      AGENT_SESSION_BIN="/fixture/bin/agent-session",
                      AGENT_SESSION_CLAUDE_ACCOUNT_BROKER=json.dumps(BROKER),
                      CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
    policy = b'''schema_version = "agent-hook.policy.v1"
bundle_id = "auth-fixture"
version = "1.0.0"
[[rules]]
id = "fixture.activity"
products = ["claude"]
events = ["SessionStart", "UserPromptSubmit", "Stop", "StopFailure", "Notification"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.activity.v1", reason_code = "activity-recorded" }
'''
    Path("policy.toml").write_bytes(policy)
    config = Path(".config/agent-hook")
    config.mkdir(parents=True)
    (config / "config.toml").write_text(f'''schema_version = "agent-hook.config.v1"
[policy]
path = "{HOME}/policy.toml"
digest = "sha256:{hashlib.sha256(policy).hexdigest()}"
''')
    Path(".synthetic-broker").touch(mode=0o600, exist_ok=False)
    for name in ("alpha", "beta"):
        publish("stage", name, 1)
        publish("publish", name, 1)
        run("agent-session", "activity", "setup", "--agent", "claude", "--apply", "--format", "json",
            env=dict(os.environ, CLAUDE_CONFIG_DIR=str(HOME / name)))
        require("StopFailure" in json.loads((HOME / name / "settings.json").read_text())["hooks"],
                "stop-failure-hook")


def view():
    return control.find_session(ID)


def mutate(route, incarnation, body, expected=200):
    body["expected_session_incarnation"] = incarnation
    req = Request(control.CONTROL + SESSION + route, json.dumps(body).encode(),
                  {"Authorization": "Bearer " + control.TOKEN, "Content-Type": "application/json"},
                  method="PUT" if route == "/account" else "POST")
    try:
        response = urlopen(req, timeout=60)
    except HTTPError as err:
        response = err
    with response:
        data = json.load(response)
        if response.status != expected:
            print("unexpected HTTP", response.status, flush=True)
            details = data.get("error", {}).get("details") or {}
            if details.get("state") == "restart_deferred" and details.get("blocking_reason") == "composer_not_empty":
                print("restart_deferred composer_not_empty", flush=True)
                if (route == "/account" and body.get("account") == "alpha"
                        and expected == 200 and response.status == 422
                        and data["error"]["code"] == "claude-account-recheck-refused"):
                    print("FAIL release https://github.com/sympoies/nils-cli/issues/5505", flush=True)
                    print("UNRUN release-continuity renewed-admission fresh-answer release-failed", flush=True)
            control.checked(json.dumps(data), False)
        return data["data" if expected == 200 else "error"]


def prompt(row, text, expected=200):
    return mutate("/prompt/v2", row["session_incarnation"],
                  {"text": text, "request_id": secrets.token_hex(12)}, expected)


def waiting():
    row = view()
    if row and (row.get("turn_state") or {}).get("phase") == "waiting":
        return row


def bound(row, name):
    binding = row["claude_account"]
    return (binding["applicable"] and binding["supported"] and binding["state"] == "bound"
            and binding["selected_account"] == name and not binding.get("next"))


def checkpoint(row, name, generation):
    record = json.loads(RECORD.read_text())
    launch = record["claude_launch_publication"]
    publication = launch["publication"]
    require(record["runtime"]["launch_id"] == launch["runtime_incarnation"] == row["session_incarnation"]
            and publication["account"] == name and publication["version"]["generation"] == str(generation),
            "launch-checkpoint")
    return record["runtime"]["generation"]


def launch_bound(server):
    control.request("/sessions", {"id": ID, "agent": "claude", "claude_account": "alpha",
                    "cwd": str(HOME / "work"), "prompt": api.SEED, "agent_args": ["--model", "sonnet"]},
                    timeout=35)
    row = wait_for(lambda: waiting() if server.completed[("alpha", 1), api.SEED, False] else None,
                   50, "source-turn")
    require(bound(row, "alpha") and row["provider_resume"]["session_id"], "source-binding")
    group = Path("/proc/self/cgroup").read_text()
    panes = run(TMUX, "list-panes", "-a", "-F", "#{pane_pid}").splitlines()
    groups = {Path("/proc", p, "cgroup").read_text() for p in panes}
    require(len(groups) == 2 and group not in groups and all(
        "/tmux-spawn-" in g and os.environ["NILS_CLI_GATE_SLICE"] in g for g in groups), "pane-scope")
    return row, checkpoint(row, "alpha", 1)


def switch_account(server, row, busy):
    source = row["session_incarnation"]
    if busy:
        server.hold = True
        require(prompt(row, api.BUSY)["submitted"] and server.held.wait(15), "turn-barrier")
    try:
        result = mutate("/account", source, {"account": "beta"})
        if busy:
            nxt = result["claude_account"]["next"]
            current = view()
            require(nxt["state"] == "queued" and nxt["account"] == "beta"
                    and nxt["blocking_reason"] == "turn_busy"
                    and current["session_incarnation"] == source
                    and current["claude_account"]["selected_account"] == "alpha"
                    and current["turn_state"]["phase"] == "working", "busy-queue")
        else:
            require(result["session_incarnation"] != source, "idle-switch-queued")
    finally:
        server.release.set()
    if busy:
        wait_for(lambda: True if server.completed[("alpha", 1), api.BUSY, True] else None,
                 15, "busy-turn-incomplete")


def quarantined(row):
    incident = row.get("auth_incident") or {}
    return (incident.get("status") == "auth_failed" and incident.get("source") == "claude_stop_failure"
            and incident.get("runtime_incarnation") == row["session_incarnation"])


def check_refusal(status, error):
    details = error.get("details") or {}
    require(status == 409 and error["code"] == "auth-quarantined"
            and details.get("pasted") is False and details.get("submitted") is False, "admission")


def prove_admission(row, phase):
    # The keyed response projects the durable receipt only. A separate
    # incarnation-guarded request exposes the admission flags directly.
    keyed = prompt(row, phase + " receipt.", 409)
    receipt = keyed["details"]["receipt"]
    require(keyed["code"] == "auth-quarantined" and receipt["outcome"] == "refused"
            and receipt["code"] == "auth-quarantined", "quarantine-receipt")
    direct = mutate("/prompt/v2", row["session_incarnation"], {"text": phase + " admission."}, 409)
    check_refusal(409, direct)


def composer():
    target = json.loads(RECORD.read_text())["tmux_session"]
    pane = run(TMUX, "capture-pane", "-p", "-t", "=" + target + ":")
    lines = [line.strip() for line in pane.splitlines() if line.strip()]
    for i in reversed(range(1, len(lines) - 1)):
        if (lines[i].startswith("❯") and lines[i - 1].startswith("────")
                and lines[i + 1].startswith("────")):
            return lines[i][1:].strip()
    return None


def draft_present():
    return True if composer() == DRAFT else None


def recovery(server, row, draft):
    source = row["session_incarnation"]
    server.reject = ("alpha", 1)
    require(prompt(row, api.FAILURE)["submitted"], "failure-trigger")
    if draft:
        control.run_cli("send", ID, "--text-stdin", "--expect-runtime", source,
                        "--expect-provider-session", row["provider_resume"]["session_id"],
                        "--require-empty-composer", text=DRAFT)
        wait_for(draft_present, 8, "draft-missing")
    wait_for(lambda: True if server.rejections and quarantined(view()) else None, 245, "no-quarantine")
    prove_admission(row, "Blocked")
    print("PASS quarantine", flush=True)
    if Path("/fixture/consumer").exists():
        run("/fixture/consumer", input=json.dumps({"url": control.CONTROL, "token": control.TOKEN,
                                                   "session": ID, "incarnation": source}))
    publish("stage", "alpha", 2)
    require(view()["session_incarnation"] == source and quarantined(view()), "pending-publication")
    prove_admission(row, "Pending")
    publish("publish", "alpha", 2)
    # A resident under automatic verification owns the recovery lock. Observe
    # its verdict before the one operator attempt. Never synthesize a helper.
    def available():
        current = view()
        require(current["session_incarnation"] == source, "automatic-replacement")
        receipt = (current.get("auth_incident") or {}).get("same_account_recovery")
        if receipt and receipt["state"] == "blocked":
            return True

    wait_for(available, 135, "automatic-recovery-pending")
    print("UNRUN automatic-release controller-blocked", flush=True)
    result = mutate("/account", source, {"account": "alpha"}, 422 if draft else 200)
    if draft:
        details = result["details"]
        require(result["code"] == "claude-account-recheck-refused"
                and details["reason"] == "runtime_adoption_required"
                and details["state"] == "restart_deferred" and details["blocking_reason"] == "composer_not_empty"
                and not details["restart_performed"] and view()["session_incarnation"] == source
                and quarantined(view()) and draft_present(), "draft-not-preserved")
    else:
        require(result["auth_recheck"]["state"] == "restarted"
                and result["auth_recheck"]["restart_performed"], "reverify")


def answered(rows, required):
    # Do not credit a prior answer to a later, interrupted provider turn.
    matched = []
    pending = None
    for entry in rows:
        content = entry.get("message", {}).get("content")
        if entry.get("type") == "user":
            pending = content if content in required else None
        elif entry.get("type") == "assistant" and pending and isinstance(content, list):
            if any(block.get("type") == "text" and block.get("text") == api.REPLY for block in content):
                matched.append(pending)
                pending = None
    return matched == required


def recorded(row, action):
    provider = row["provider_resume"]["session_id"]
    matches = [p for p in (HOME / "projects").glob("*/*.jsonl") if p.stem == provider]
    if len(matches) != 1:
        return None
    required = [api.SEED, api.BUSY, api.FRESH] if action == "busy" else [api.SEED, api.FRESH]
    with matches[0].open() as stream:
        return True if answered((json.loads(line) for line in stream), required) else None


def exercise(server, action):
    row, generation = launch_bound(server)
    print("PASS launch-checkpoint", flush=True)
    if action in ("idle", "busy"):
        switch_account(server, row, action == "busy")
        name, n = "beta", 1
    else:
        recovery(server, row, action == "draft")
        if action == "draft":
            return
        name, n = "alpha", 2

    def resumed():
        current = waiting()
        if current and current["session_incarnation"] != row["session_incarnation"] and bound(current, name):
            return current

    current = wait_for(resumed, 55, "resume")
    require(current["provider_resume"]["session_id"] == row["provider_resume"]["session_id"]
            and checkpoint(current, name, n) == generation + 1 and not quarantined(current), "continuity")
    require(current.get("auth_detection_health") != "degraded_store_unavailable"
            and (current.get("auth_incident") or {}).get("status") != "auth_failed", "incident-health")
    stale = mutate("/account", row["session_incarnation"], {"account": name}, 409)
    require(stale["code"] == "claude-account-session-incarnation-conflict", "stale-incarnation")
    require(prompt(current, api.FRESH)["submitted"], "fresh-submit")
    final = wait_for(lambda: waiting() if server.completed[(name, n), api.FRESH, True] else None,
                     50, "fresh-answer")
    wait_for(lambda: recorded(final, action), 8, "transcript-answer")
    require(final["session_incarnation"] == current["session_incarnation"]
            and server.completed[(name, n), api.FRESH, True] == 1, "duplicate-replacement-or-turn")


def supervise(server):
    control.TOKEN = secrets.token_hex(24)
    # Keep the server in the gate slice while each managed pane gets its own scope.
    run(TMUX, "new-session", "-d", "-s", "anchor", "sleep 555")
    daemon = subprocess.Popen(["agent-session", "serve", "--bind", "127.0.0.1:8781", "--token-stdin"],
                              stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        daemon.stdin.write((control.TOKEN + "\n").encode())
        daemon.stdin.close()
        wait_for(control.serve_ready, 10, "serve-startup")
        print("PASS setup", flush=True)
        exercised = False
        for line in sys.stdin:
            command = line.strip()
            if command == "cleanup":
                break
            if command == "probe":
                print("PASS probe", flush=True)
                continue
            require(not exercised and command in {"exercise " + a for a in ("idle", "busy", "release", "draft")},
                    "invalid-command")
            exercised = True
            start = time.monotonic()
            exercise(server, command.split()[1])
            print("PASS", command, round(time.monotonic() - start), "seconds", flush=True)
    finally:
        daemon.terminate()
        daemon.wait(timeout=8)
        for name in run(TMUX, "list-sessions", "-F", "#{session_name}").splitlines():
            run(TMUX, "kill-session", "-t", "=" + name)


def main():
    os.umask(0o077)
    listener = socket.socket(fileno=3)
    os.set_inheritable(3, False)
    try:
        probe(listener)
    except (Refused, OSError, subprocess.SubprocessError) as err:
        print("UNRUN", err.code if isinstance(err, Refused) else "prerequisites")
        return 2
    configure()
    with api.Listener(listener.getsockname(), tls(listener)) as server:
        server.start()
        supervise(server)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Refused as err:
        print("FAIL", err.code)
        sys.exit(1)
    except subprocess.CalledProcessError as err:
        print("FAIL", Path(err.cmd[0]).name, err.returncode, "missing-pane" if "can't find" in err.stderr else "child")
        sys.exit(1)
    except Exception as err:
        print("FAIL", type(err).__name__)
        sys.exit(1)

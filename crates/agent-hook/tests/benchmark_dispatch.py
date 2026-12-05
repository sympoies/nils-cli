#!/usr/bin/env python3
"""Compare a synthetic standard-chain dispatch with and without the runner.

Usage: benchmark_dispatch.py AGENT_HOOK RUNTIME_KIT compare [--instrument]
The runtime-kit argument names a source checkout. No installed state is read.
Instrumented runs report direct Python subprocesses and per-handler CPU;
instrumentation adds overhead and does not trace arbitrary descendant processes.
"""

import hashlib
import json
import os
import re
import resource
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

binary, kit = (Path(value).resolve() for value in sys.argv[1:3])
if len(sys.argv) > 3 and sys.argv[3] == "compare":
    instrumentation = ["--instrument"] if "--instrument" in sys.argv[4:] else []
    runs = []
    for mode in ("standalone", "batch"):
        result = subprocess.run(
            [sys.executable, __file__, str(binary), str(kit), mode, *instrumentation],
            check=True,
            capture_output=True,
            text=True,
        )
        runs.append([json.loads(line) for line in result.stdout.splitlines()])
    assert len(runs[0]) == len(runs[1]) == 8
    for standalone, shared in zip(*runs):
        fields = ("case", "code", "stdout", "stderr")
        assert tuple(standalone[field] for field in fields) == tuple(
            shared[field] for field in fields
        ), (standalone, shared)
        print(json.dumps({"standalone": standalone, "shared": shared}))
    assert json.loads(runs[0][0]["stdout"]) == {}
    assert json.loads(runs[0][1]["stdout"]).get("decision") == "block"
    assert "additionalContext" in json.loads(runs[0][2]["stdout"])["hookSpecificOutput"]
    assert json.loads(runs[0][3]["stdout"]) == {}
    assert all(row["code"] == 0 for row in runs[0])
    for row in runs[0][6:8]:
        assert "capability-failure-closed" in row["stdout"]
    if instrumentation:
        for run in runs:
            for row in run[4:6]:
                assert "session-coordination-guard.py" in [
                    module[0] for module in row["modules"]
                ]
        for standalone, shared in zip(*runs):
            if standalone["case"] in ("handler-failure", "handler-missing"):
                continue
            assert len({module[3] for module in standalone["modules"]}) == len(
                standalone["modules"]
            )
            assert len({module[3] for module in shared["modules"]}) == 1
    else:
        # Uninstrumented output measures decisions without probe overhead;
        # verify separately that the shared arm actually used one process.
        subprocess.run(
            [
                sys.executable,
                __file__,
                str(binary),
                str(kit),
                "compare",
                "--instrument",
            ],
            check=True,
            stdout=subprocess.DEVNULL,
        )
    sys.exit(0)
batch = len(sys.argv) > 3 and sys.argv[3] == "batch"
instrument = "--instrument" in sys.argv[3:]
wrapper = """#!/usr/bin/env python3
import json, os, resource, sys
from pathlib import Path
count = 0
start_own = resource.getrusage(resource.RUSAGE_SELF)
start_children = resource.getrusage(resource.RUSAGE_CHILDREN)
def audit(event, args):
    global count
    if event == "subprocess.Popen": count += 1
sys.addaudithook(audit)
source = Path(__file__).with_suffix(".original")
try:
    exec(compile(source.read_bytes(), __file__, "exec"), {"__name__": "__main__", "__file__": __file__})
finally:
    own = resource.getrusage(resource.RUSAGE_SELF)
    children = resource.getrusage(resource.RUSAGE_CHILDREN)
    with open(os.environ["FIXTURE_METRICS"], "a") as f:
        cpu = own.ru_utime + own.ru_stime + children.ru_utime + children.ru_stime
        if os.environ["FIXTURE_BATCH"] == "1":
            cpu -= start_own.ru_utime + start_own.ru_stime + start_children.ru_utime + start_children.ru_stime
        f.write(json.dumps([Path(__file__).name, count, cpu, os.getpid()]) + "\\n")
"""
with tempfile.TemporaryDirectory(prefix="hook-bench-", dir="/tmp") as directory:
    root = Path(directory).resolve()
    home = root / "home"
    hooks = home / ".codex" / "hooks"
    shutil.copytree(kit / "core/hooks/shared", hooks)
    if instrument:
        for path in hooks.glob("*.py"):
            if path.name in ("hook_common.py", "event-runner.py"):
                continue
            path.rename(path.with_suffix(".original"))
            path.write_text(wrapper)
            path.chmod(0o700)
    policy = root / "policy.toml"
    policy_text = (kit / "core/policies/agent-hook/runtime-kit-v1.toml").read_text()
    policy_text = re.sub(
        r"(?m)^python_runner\s*=\s*(?:true|false)\s*\n", "", policy_text
    )
    if batch:
        assert policy_text.count('bundle_id = "runtime-kit"') == 1
        policy_text = policy_text.replace(
            'bundle_id = "runtime-kit"',
            'bundle_id = "runtime-kit"\npython_runner = true',
            1,
        )
    policy.write_text(policy_text)
    policy.chmod(0o600)
    config = root / "config.toml"
    digest = hashlib.sha256(policy.read_bytes()).hexdigest()
    config.write_text(
        f'schema_version = "agent-hook.config.v1"\n[policy]\npath = "{policy}"\ndigest = "sha256:{digest}"\n'
    )
    config.chmod(0o600)
    repo = root / "repo"
    repo.mkdir()
    session = root / "session-state/sessions/fixture"
    session.mkdir(parents=True)
    (session / "session.json").write_text(
        '{"schema_version":"agent-session.session.v1","id":"fixture","coordination_mode":"off","runtime":{"launch_id":"fixture-runtime"}}'
    )
    (session / "session.json").chmod(0o600)
    helper = root / "agent-session"
    helper.write_text('#!/bin/sh\nprintf "." >> "$FIXTURE_HELPER_LOG"\nexit 0\n')
    helper.chmod(0o700)
    capability = root / "fixture-capability"
    capability.write_text("synthetic-capability\n")
    capability.chmod(0o600)
    registry = root / "session-state/coordination/registry.json"
    registry.parent.mkdir(parents=True)
    heartbeat = session / "coordination/heartbeat"
    heartbeat.parent.mkdir(parents=True)
    subprocess.run(
        ["git", "init", "-q", str(repo)],
        check=True,
        env={"PATH": os.environ["PATH"], "HOME": str(home), "GIT_CONFIG_NOSYSTEM": "1"},
    )
    for name, event, command, coordination in (
        ("allow", "PreToolUse", "git status --short", "off"),
        ("block", "PreToolUse", "git commit -m test", "off"),
        ("message", "PreToolUse", "ssh example.invalid true", "off"),
        ("post", "PostToolUse", "git status --short", "off"),
        ("coordination-pre", "PreToolUse", "git status --short", "advisory"),
        ("coordination-post", "PostToolUse", "git status --short", "advisory"),
        ("handler-failure", "PreToolUse", "git status --short", "off"),
        ("handler-missing", "PreToolUse", "git status --short", "off"),
    ):
        now = int(time.time())
        (session / "session.json").write_text(
            json.dumps(
                {
                    "schema_version": "agent-session.session.v1",
                    "id": "fixture",
                    "coordination_mode": coordination,
                    "runtime": {"launch_id": "fixture-runtime"},
                }
            )
        )
        registry.write_text(
            json.dumps(
                {
                    "schema_version": "agent-session.coordination-registry.v1",
                    "fingerprint_epoch": 1,
                    "fingerprint_key": "01" * 32,
                    "brokers": {
                        "fixture": {
                            "session_id": "fixture",
                            "incarnation": "fixture-runtime",
                            "coordination_mode": coordination,
                            "state": "ready",
                            "heartbeat_epoch": now,
                        }
                    },
                    "claims": [],
                }
            )
        )
        registry.chmod(0o600)
        heartbeat.write_text(f"fixture-runtime:{now}\n")
        heartbeat.chmod(0o600)
        handler = hooks / "block-direct-python.py"
        handler_bytes = handler.read_bytes()
        if name == "handler-failure":
            handler.write_text("#!/usr/bin/env python3\nimport sys\nsys.exit(7)\n")
        elif name == "handler-missing":
            handler.unlink()
        metrics = root / (name + ".jsonl")
        helper_log = root / (name + ".helper")
        env = {
            "HOME": str(home),
            "PATH": os.environ["PATH"],
            "XDG_STATE_HOME": str(root / "state"),
            "AGENT_SESSION_STATE_DIR": str(root / "session-state"),
            "AGENT_SESSION_ID": "fixture",
            "AGENT_SESSION_RUNTIME_ID": "fixture-runtime",
            "AGENT_SESSION_COORDINATION_MODE": coordination,
            "AGENT_SESSION_CAPABILITY_FILE": str(capability),
            "AGENT_SESSION_BIN": str(helper),
            "GIT_CONFIG_NOSYSTEM": "1",
            "PYTHONDONTWRITEBYTECODE": "1",
            "FIXTURE_METRICS": str(metrics),
            "FIXTURE_HELPER_LOG": str(helper_log),
            "FIXTURE_BATCH": "1" if batch else "0",
        }
        payload = json.dumps(
            {
                "hook_event_name": event,
                "session_id": "fixture",
                "tool_use_id": "fixture-tool",
                "tool_name": "Bash",
                "tool_input": {"command": command, "workdir": str(repo)},
            }
        )
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        result = subprocess.run(
            [
                str(binary),
                "--config",
                str(config),
                "dispatch",
                "--product",
                "codex",
                "--format",
                "provider",
            ],
            input=payload,
            check=False,
            text=True,
            capture_output=True,
            cwd=repo,
            env=env,
        )
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        if name in ("handler-failure", "handler-missing"):
            handler.write_bytes(handler_bytes)
            handler.chmod(0o700)
        rows = (
            [json.loads(line) for line in metrics.read_text().splitlines()]
            if metrics.exists()
            else []
        )
        helper_processes = len(helper_log.read_bytes()) if helper_log.exists() else 0
        observed_processes = None
        if instrument:
            handler_processes = len({row[3] for row in rows})
            observed_processes = (
                handler_processes + sum(row[1] for row in rows) + helper_processes
            )
        print(
            json.dumps(
                {
                    "case": name,
                    "event": event,
                    "code": result.returncode,
                    "stdout": result.stdout,
                    "stderr": result.stderr,
                    "cpu_seconds": after.ru_utime
                    + after.ru_stime
                    - before.ru_utime
                    - before.ru_stime,
                    "modules": rows,
                    "helper_processes": helper_processes,
                    "observed_processes_lower_bound": observed_processes,
                }
            )
        )

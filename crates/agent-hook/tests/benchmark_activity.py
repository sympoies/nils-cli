#!/usr/bin/env python3
"""Check real helper starts and both upgrade orders.

Run benchmark_activity.py BASE_BIN_DIR CANDIDATE_BIN_DIR with separately built
agent-hook and agent-session binaries. No installed policy or session is used.
"""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


POLICY = b"""schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"
[[rules]]
id = "session.activity"
products = ["claude"]
events = ["PreToolUse", "UserPromptSubmit"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.activity.v1", reason_code = "activity-recorded" }
"""
CANARY = "private-conversation-canary"


def dispatch(root, hook, helper, event):
    session = root / "sessions" / "fixture"
    session.mkdir(parents=True)
    timestamp = "2026-01-01T00:00:00Z"
    record = session / "session.json"
    record.write_text(json.dumps({
        "schema_version": "agent-session.session.v1",
        "id": "fixture", "agent": "claude", "mode": "interactive",
        "cwd": str(root), "tmux_session": "fixture", "role": "fixture",
        "created_at": timestamp, "updated_at": timestamp,
        "runtime": {
            "kind": "tmux", "tmux_session": "fixture", "generation": 1,
            "started_at": timestamp, "launch_id": "fixture-runtime",
        },
        "provider_resume": {
            "provider": "claude", "session_id": "conversation",
            "capture_method": "fixture", "captured_at": timestamp,
            "resume_args": ["--resume", "conversation"],
        },
    }))
    (session / "activity.json").write_text(json.dumps({
        "schema_version": "agent-session.activity.v1",
        "runtime_id": "fixture-runtime", "runtime_generation": 1,
        "state": {
            "schema_version": "agent-session.turn-state.v1",
            "phase": "starting", "phase_changed_at": timestamp, "revision": 1,
            "source": {"kind": "runtime", "confidence": "authoritative"},
        },
        "pending_attention": [], "seen_event_count": 0,
    }))
    policy = root / "policy.toml"
    policy.write_bytes(POLICY)
    config = root / "config.toml"
    config.write_text(
        'schema_version = "agent-hook.config.v1"\n[policy]\n'
        f'path = {json.dumps(str(policy))}\ndigest = "sha256:{hashlib.sha256(POLICY).hexdigest()}"\n'
    )
    wrapper = root / "agent-session"
    wrapper.write_text(
        '#!/bin/sh\nprintf "%s\\n" "$*" >> "$STARTS"\nexec "$HELPER" "$@"\n'
    )
    wrapper.chmod(0o700)
    starts = root / "starts"
    archive = root / "archive"
    payload = {
        "hook_event_name": event, "session_id": "conversation", "prompt_id": "turn",
        "model": "fixture-model", "effort": "high",
    }
    if event == "PreToolUse":
        payload.update(tool_name="Bash", tool_use_id="tool", tool_input={"command": CANARY})
    else:
        payload["prompt"] = CANARY
    result = subprocess.run(
        [hook, "--config", config, "dispatch", "--product", "claude", "--format", "provider"],
        cwd=root, capture_output=True, input=json.dumps(payload).encode(), check=True,
        env={
            "HOME": str(root), "PATH": os.defpath, "XDG_STATE_HOME": str(root),
            "AGENT_SESSION_STATE_DIR": str(root), "AGENT_SESSION_ID": "fixture",
            "AGENT_SESSION_RUNTIME_ID": "fixture-runtime", "AGENT_SESSION_BIN": str(wrapper),
            "AGENT_SESSION_ARCHIVE_DIR": str(archive), "AGENT_SESSION_ARCHIVE_ROLES": "fixture",
            "STARTS": str(starts), "HELPER": str(helper),
        },
    )
    journal = (session / "activity.journal.jsonl").read_bytes()
    assert len(journal.splitlines()) == 1
    settings = json.loads(record.read_bytes())["model_settings"]
    assert settings["model"] == "fixture-model" and settings["reasoning_effort"] == "high"
    assert CANARY.encode() not in journal + record.read_bytes() + starts.read_bytes()
    assert (result.stdout, result.stderr) == (b"{}\n", b""), result
    if event == "UserPromptSubmit":
        assert any(CANARY.encode() in f.read_bytes() for f in archive.rglob("*") if f.is_file())
    return starts.read_text().splitlines()


def main(base, candidate):
    os.umask(0o077)
    for event in ("PreToolUse", "UserPromptSubmit"):
        for hook, helper, paired in (
            (base, base, False), (candidate, base, False),
            (base, candidate, False), (candidate, candidate, True),
        ):
            with tempfile.TemporaryDirectory() as directory:
                calls = dispatch(Path(directory), hook / "agent-hook", helper / "agent-session", event)
            expected = ["activity event --format json --stdin fixture"]
            if event == "UserPromptSubmit":
                expected.insert(0, "activity hook --agent claude --event ConversationArchive")
            if not paired or sys.platform != "linux":
                expected.append("activity hook --agent claude")
            assert calls == expected, f"{event}: expected {len(expected)} starts, got {calls}"
            print(event, calls)


if __name__ == "__main__":
    main(*(Path(arg).resolve() for arg in sys.argv[1:]))

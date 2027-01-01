#!/usr/bin/env python3
"""Synthetic stream-json provider. Keep only environment names and counts."""
import json
import os
from pathlib import Path
import select
import sys


def emit(**frame):
    print(json.dumps(frame), flush=True)


def response(data):
    emit(type="control_response", response=dict(
        subtype="success", request_id=frame["request_id"], response=data))


if sys.argv[1:] == ["--version"]:
    print(("2.1.353" if Path("old").exists() else "2.1.354") + " (Claude Code)")
    sys.exit()

sid = sys.argv[-1]
assert sys.argv[1:-1] == [
    "-p", "--input-format", "stream-json", "--output-format", "stream-json",
    "--verbose", "--replay-user-messages", "--permission-prompt-tool", "stdio",
    "--session-id"]
Path("names").write_text(json.dumps(sorted(os.environ)))
prompt = None
for line in sys.stdin:
    frame = json.loads(line)
    kind = frame["type"]
    subtype = frame.get("request", {}).get("subtype")
    if subtype == "initialize":
        if Path("timeout").exists():
            continue
        account = dict(subscriptionType="max", apiKeySource="none")
        if Path("key").exists():
            account["apiKeySource"] = "ANTHROPIC_API_KEY"
        if Path("token").exists():
            account["tokenSource"] = "ANTHROPIC_AUTH_TOKEN"
        if Path("helper").exists():
            account["apiKeySource"] = "apiKeyHelper"
        if Path("no-subscription").exists():
            del account["subscriptionType"]
        emit(type="system", subtype="hook_started")
        response(dict(account=account, claude_code_version="2.1.354"))
    elif subtype == "get_settings":
        if Path("settings-timeout").exists():
            continue
        if Path("unsupported").exists():
            emit(type="control_response", response=dict(
                subtype="error", request_id=frame["request_id"], error="unsupported_request"))
            continue
        env = {"ANTHROPIC_BASE_URL": "https://example.invalid"} if Path("url").exists() else {}
        response(dict(effective=dict(env=env)))
        if Path("background").exists():
            emit(type="assistant", session_id=sid, message=dict(content=[]))
    elif subtype == "interrupt":
        if Path("interrupt-timeout").exists():
            continue
        if Path("exit").exists():
            sys.exit()
        result_first = Path("result-first").exists()
        if result_first:
            emit(type="result", subtype="success", session_id=sid, is_error=False,
                 user_message_uuid=prompt)
        else:
            response({})
        if result_first or Path("receipt-first").exists():
            Path("interrupt-half").touch()
            if Path("omit-receipt").exists():
                continue
            # Stay responsive to an unexpected write while the test holds the other frame.
            while not Path("release").exists():
                if select.select([sys.stdin], [], [], 0.01)[0]:
                    break
            if result_first:
                response({})
                continue
        if Path("abort").exists():
            emit(type="result", subtype="error_during_execution", session_id=sid,
                 terminal_reason="aborted_streaming", is_error=True, user_message_uuid=prompt)
            continue
        emit(type="result", subtype="success", session_id=sid, is_error=False,
             user_message_uuid=prompt)
    elif kind == "user":
        assert frame["message"]["role"] == "user" and frame["message"]["content"]
        prompt = frame["uuid"]
        with open("writes", "ab") as handle:
            handle.write(b"x")
        if Path("background-exit").exists():
            emit(type="assistant", session_id=sid, message=dict(content=[]))
            sys.exit()
        if Path("silent").exists():
            continue
        emit(type="command_lifecycle", state="started", command_uuid=prompt, session_id=sid)
        emit(type="assistant", session_id=sid, message=dict(content=[]), user_message_uuid=prompt)
        if Path("failed").exists():
            emit(type="result", subtype="success", is_error=True, session_id=sid,
                 user_message_uuid=prompt, result="fixture-private-error")
        if Path("clear").exists():
            emit(type="system", subtype="init", session_id="another-conversation")
        if Path("permission").exists():
            emit(type="control_request", request_id="pending",
                 request=dict(subtype="can_use_tool", tool_use_id="call",
                              input=dict(text="fixture-private-tool")))
    elif kind == "control_response":
        reply = frame["response"]
        assert reply["request_id"] == "pending"
        assert reply["response"]["behavior"] == "deny" and reply["response"]["message"]
        Path("denied").touch()
    else:
        sys.exit(2)

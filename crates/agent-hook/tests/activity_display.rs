mod support;

use pretty_assertions::{assert_eq, assert_ne};
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt};
use support::Fixture;

const POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"
[[rules]]
id = "session.activity"
products = ["claude"]
events = ["PostToolUse"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.activity.v1", reason_code = "activity-recorded" }
"#;

const HELPER: &str = r#"#!/usr/bin/env python3
import array, hashlib, json, os, select, signal, socket, sys, time
def capture(item):
    with open("calls", "a") as log:
        print(json.dumps(item), file=log)

def request(event):
    digest = hashlib.sha256(sys.argv[-1].encode() + b"\0" + event).digest()
    reader, writer = socket.socketpair(type=socket.SOCK_DGRAM)
    channel.sendmsg([bytes(4) + digest], [
        (socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [writer.fileno()]))
    ])
    return reader

def reject():
    print('{"ok":false,"error":{"code":"activity-rejected"}}')
    sys.exit(1)

def display(data):
    capture(["display", data])
    if mode in ("stall", "queued", "queued-pipe-stall", "missing-result"):
        time.sleep(30)
    if mode == "lost":
        sys.exit(1)

mode = os.environ["FIXTURE_MODE"]
event = sys.stdin.buffer.read()
payload = json.loads(event)
if sys.argv[2] == "hook" and mode in ("stall", "lost"):
    # Platforms without per-message credentials use the separate helper.
    assert sys.platform != "linux"
    display(payload)
capture([sys.argv[2], payload, sys.argv])
if sys.argv[2] == "hook":
    sys.exit(0)
if mode == "reject":
    reject()
if os.getenv("AGENT_HOOK_CLAUDE_DISPLAY") != "1":
    assert sys.platform != "linux"
    if mode in ("descendant", "other-event"):
        reject()
    sys.exit(0)
channel = socket.socket(fileno=2)
if mode == "malformed":
    channel.send(b"unexpected")
    sys.exit(0)
if mode in ("descendant", "other-event"):
    if mode == "descendant" and os.fork():
        os.wait()
    else:
        if mode == "other-event":
            payload["event_id"] = "another-event"
            event = json.dumps(payload).encode()
        reader = request(event)
        for endpoint in select.select([reader, channel], [], [], 0.25)[0]:
            capture(["leak", json.loads(endpoint.recv(512))])
        if mode == "descendant":
            os._exit(0)
    reject()

if mode not in ("reject-after", "missing-result"):
    print('{"schema_version":"cli.agent-session.activity-event.v1","ok":true,"data":{"id":"fixture"}}', flush=True)
if mode.startswith("queued-pipe"):
    # Hold stdout across helper exit, even when the dispatcher kills the
    # group. Synchronize on helper exit instead of guessing its duration.
    closed, writer = os.pipe()
    if not os.fork():
        os.setpgid(0, 0)
        os.close(writer)
        channel.close()
        if select.select([closed], [], [], 3)[0]:
            time.sleep(0.015 if mode != "queued-pipe-held" else 1)
        os._exit(0)
    os.close(closed)
if mode.startswith("queued") or mode == "late":
    # Freeze only our fixture's dispatcher. It cannot inspect the queue
    # until the entire shortened event budget has elapsed.
    parent = os.getppid()
    assert os.path.basename(os.readlink(f"/proc/{parent}/exe")) == "agent-hook"
    os.kill(parent, signal.SIGSTOP)
    try:
        while "\nState:\tT" not in open(f"/proc/{parent}/status").read():
            time.sleep(0.001)
        if mode != "late":
            # Untrusted stderr traffic must not hide a valid queued result.
            channel.send(b"diagnostic")
            reader = request(event)
        time.sleep(int(os.environ["AGENT_HOOK_HANDLER_TIMEOUT_MS"]) / 1000)
        if mode == "late":
            reader = request(event)
    finally:
        os.kill(parent, signal.SIGCONT)
else:
    reader = request(event)
reader.settimeout(0.25)
data = json.loads(reader.recv(512))
if mode == "lost" and os.fork():
    # The display operation fails. The event process returns its own status.
    assert os.wait()[1] != 0
    sys.exit(0)
display(data)
if mode == "reject-after":
    reject()
"#;

fn dispatch(mode: &str) -> (String, Vec<Value>) {
    let fixture = Fixture::new(POLICY);
    let helper = fixture.root.join("agent-session");
    fs::write(&helper, HELPER).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let result = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(r#"{"hook_event_name":"PostToolUse","session_id":"private-conversation","tool_name":"Bash","tool_input":{"command":"private-command"},"model":"fixture-model","effort":"high","prompt":"private-prompt","transcript_path":"private-path"}"#),
        &[
            ("AGENT_SESSION_ID", "fixture"),
            ("AGENT_SESSION_RUNTIME_ID", "fixture-runtime"),
            ("AGENT_SESSION_BIN", helper.to_str().unwrap()),
            ("FIXTURE_MODE", mode),
            ("AGENT_HOOK_HANDLER_TIMEOUT_MS", if mode.starts_with("queued") || mode == "late" { "750" } else { "5000" }),
        ],
    );
    let calls = fs::read_to_string(fixture.root.join("calls")).unwrap();
    for data in [&calls, &result.stdout_text(), &result.stderr_text()] {
        for secret in [
            "private-conversation",
            "private-command",
            "private-prompt",
            "private-path",
        ] {
            assert!(!data.contains(secret));
        }
    }
    (
        result.stdout_json()["data"]["reasons"][0]["code"]
            .as_str()
            .unwrap()
            .to_owned(),
        calls
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect(),
    )
}

#[test]
fn admitted_event_stays_successful_when_display_stalls_or_exits_unsuccessfully() {
    for mode in ["stall", "lost"] {
        let (reason, calls) = dispatch(mode);
        assert_eq!(reason, "activity-recorded");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0][0], "event");
        assert_eq!(calls[1][0], "display");
        assert_eq!(
            calls[1][1]["session_id"],
            calls[0][1]["provider_session_id"]
        );
        assert_eq!(calls[1][1]["model"], "fixture-model");
        assert_eq!(calls[1][1]["reasoning_effort"], "high");
    }
}

#[test]
fn malformed_offer_leaves_display_unsent_and_rejection_suppresses_it() {
    let (reason, calls) = dispatch("malformed");
    assert_eq!(reason, "activity-recorded");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1][0], "hook");
    assert_eq!(calls[1][1]["model"], "fixture-model");

    let (reason, calls) = dispatch("reject");
    assert_ne!(reason, "activity-recorded");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0][0], "event");
}

#[test]
fn shared_stderr_cannot_admit_a_rejected_event_or_disclose_settings() {
    assert_rejected_without_settings("descendant");
}

#[test]
fn other_event_cannot_request_settings() {
    assert_rejected_without_settings("other-event");
}

fn assert_rejected_without_settings(mode: &str) {
    let (reason, calls) = dispatch(mode);
    assert_eq!(
        (reason.as_str(), calls.len()),
        ("session.activity:capability-failure-closed", 1)
    );
    assert_eq!(calls[0][0], "event");
}

#[cfg(target_os = "linux")]
#[test]
fn queued_admission_before_deadline_survives_a_stalled_display() {
    let (reason, calls) = dispatch("queued");
    assert_eq!(reason, "activity-recorded");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1][0], "display");
}

#[cfg(target_os = "linux")]
#[test]
fn queued_admission_drains_inherited_stdout_after_exit() {
    assert_inherited_stdout("queued-pipe", "activity-recorded");
}

#[cfg(target_os = "linux")]
#[test]
fn queued_admission_drains_inherited_stdout_after_display_timeout() {
    assert_inherited_stdout("queued-pipe-stall", "activity-recorded");
}

#[cfg(target_os = "linux")]
#[test]
fn queued_admission_cannot_wait_indefinitely_for_inherited_stdout() {
    assert_inherited_stdout(
        "queued-pipe-held",
        "session.activity:capability-timeout-closed",
    );
}

#[cfg(target_os = "linux")]
fn assert_inherited_stdout(mode: &str, expected: &str) {
    let (reason, calls) = dispatch(mode);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0][0], "event");
    assert_eq!(calls[1][0], "display");
    assert_eq!(calls[1][1]["model"], "fixture-model");
    assert_eq!(reason, expected);
}

#[cfg(target_os = "linux")]
#[test]
fn admission_sent_after_deadline_still_times_out() {
    let (reason, calls) = dispatch("late");
    assert_eq!(reason, "session.activity:capability-timeout-closed");
    assert_eq!(calls.len(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn real_rejection_after_request_wins_without_replay() {
    let (reason, calls) = dispatch("reject-after");
    assert_eq!(reason, "session.activity:capability-failure-closed");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1][0], "display");
}

#[cfg(target_os = "linux")]
#[test]
fn request_without_rendered_result_cannot_mask_a_hang() {
    let (reason, calls) = dispatch("missing-result");
    assert_eq!(reason, "session.activity:capability-failure-closed");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1][0], "display");
}

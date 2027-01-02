//! Idle retirement of a managed Claude session that already completed turns,
//! driven through the real provider hook ingress rather than hand-written
//! activity state.
use super::{
    Fixture, ID, assert_refused, claude_fixture, delete_reaping_pane, incarnation, unread,
    write_activity,
};
use crate::coordination::capability;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
};

const PROVIDER_SESSION: &str = "resume-session-id";

fn hook(fixture: &Fixture, payload: Value) {
    let mut command = crate::claude_env::command(nils_test_support::bin::resolve("agent-session"));
    nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
    let mut child = command
        .args(["activity", "hook", "--agent", "claude"])
        .current_dir(fixture._tmp.path())
        .env("AGENT_SESSION_STATE_DIR", &fixture.state)
        .env("AGENT_SESSION_ID", ID)
        .env("AGENT_SESSION_RUNTIME_ID", incarnation(fixture))
        .env(
            "AGENT_SESSION_CAPABILITY_FILE",
            capability(&fixture.state, ID),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{payload}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn dispatch_with_optional_tool_results(fixture: &Fixture, payload: Value, completed_route: bool) {
    let root = fixture._tmp.path();
    let policy = root.join("hook-policy.toml");
    let config = root.join("hook-config.toml");
    let result_rule = if completed_route {
        r#"
[[rules]]
id = "session.tool-result"
products = ["claude"]
events = ["PostToolUse", "PostToolUseFailure"]
matcher = "Bash|Write|Edit|NotebookEdit|MultiEdit"
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.activity.v1", reason_code = "activity-recorded" }
"#
    } else {
        ""
    };
    let contents = format!(
        r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"
[[rules]]
id = "session.activity"
products = ["claude"]
events = ["UserPromptSubmit", "Stop"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = {{ id = "agent-session.activity.v1", reason_code = "activity-recorded" }}
[[rules]]
id = "session.tool-start"
products = ["claude"]
events = ["PreToolUse"]
matcher = "Bash"
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = {{ id = "agent-session.activity.v1", reason_code = "activity-recorded" }}
{result_rule}
"#
    );
    fs::write(&policy, &contents).unwrap();
    let digest: String = Sha256::digest(contents.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    fs::write(&config, format!("schema_version = \"agent-hook.config.v1\"\n[policy]\npath = {}\ndigest = \"sha256:{digest}\"\n", json!(policy))).unwrap();
    for path in [&policy, &config] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let binary = nils_test_support::bin::required_sibling("agent-hook", "nils-agent-hook");
    let mut command = crate::claude_env::command(binary);
    nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
    let mut child = command
        .args([
            "--config",
            config.to_str().unwrap(),
            "--state-dir",
            root.to_str().unwrap(),
            "dispatch",
            "--product",
            "claude",
        ])
        .current_dir(root)
        .env(
            "AGENT_SESSION_BIN",
            nils_test_support::bin::resolve("agent-session"),
        )
        .env("AGENT_SESSION_STATE_DIR", &fixture.state)
        .env("AGENT_SESSION_ID", ID)
        .env("AGENT_SESSION_RUNTIME_ID", incarnation(fixture))
        .env(
            "AGENT_SESSION_CAPABILITY_FILE",
            capability(&fixture.state, ID),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{payload}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn dispatched_claude_tool_completion_allows_idle_delete() {
    for (complete, route) in [(true, false), (true, true), (false, true)] {
        let mut fixture = settled_fixture();
        let tool = json!({"tool_name":"Bash", "tool_use_id":"t1", "tool_input":{"command":"true"}});
        dispatch_with_optional_tool_results(
            &fixture,
            event("UserPromptSubmit", "p1", json!({})),
            route,
        );
        dispatch_with_optional_tool_results(
            &fixture,
            event("PreToolUse", "p1", tool.clone()),
            route,
        );
        if complete {
            dispatch_with_optional_tool_results(&fixture, event("PostToolUse", "p1", tool), route);
        }
        dispatch_with_optional_tool_results(&fixture, stop("p1"), route);
        let journal = fs::read_to_string(fixture.session.join("activity.journal.jsonl")).unwrap();
        let entries: Vec<Value> = journal
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            entries
                .iter()
                .filter(|e| e["event"]["tool_call"]["phase"] == "finished")
                .count(),
            usize::from(complete && route)
        );
        sample_idle_via_clear(&fixture);
        let args = guard(&fixture);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = delete_reaping_pane(&mut fixture, &args);
        assert_eq!(
            output.code,
            0,
            "{} {}",
            output.stdout_text(),
            output.stderr_text()
        );
    }
}

fn install_clear_input(fixture: &Fixture) {
    let script = fs::read_to_string(&fixture.tmux).unwrap().replace(
        "\n *) exit 42 ;;",
        r#"
 load-buffer) cat "$4" > buffer ;;
 paste-buffer) printf '────────────────────\n❯ ' > composer; cat buffer >> composer; printf '\n────────────────────\n' >> composer ;;
 send-keys)
   printf '%s\n' "$4" >> keys
   if [ "$4" = Enter ]; then
     cat buffer >> submissions; printf '\n' >> submissions
     printf '────────────────────\n❯ \n────────────────────\n' > composer
   fi ;;
 *) exit 42 ;;"#,
    );
    fs::write(&fixture.tmux, script).unwrap();
}

#[test]
fn dispatched_claude_tool_completion_allows_clear_submission() {
    for complete in [true, false] {
        let fixture = settled_fixture();
        let root = fixture._tmp.path();
        install_clear_input(&fixture);
        let tool = json!({"tool_name":"Bash", "tool_use_id":"t1", "tool_input":{"command":"true"}});
        dispatch_with_optional_tool_results(
            &fixture,
            event("UserPromptSubmit", "p1", json!({})),
            true,
        );
        dispatch_with_optional_tool_results(
            &fixture,
            event("PreToolUse", "p1", tool.clone()),
            true,
        );
        if complete {
            dispatch_with_optional_tool_results(&fixture, event("PostToolUse", "p1", tool), true);
        }
        dispatch_with_optional_tool_results(&fixture, stop("p1"), true);
        sample_idle_via_clear(&fixture);
        let output = crate::cli::run(
            root,
            &[
                "--state-dir",
                fixture.state.to_str().unwrap(),
                "clear",
                ID,
                "--tmux-bin",
                fixture.tmux.to_str().unwrap(),
                "--timeout",
                "1",
                "--format",
                "json",
            ],
            &[(
                "AGENT_SESSION_CLAUDE_BIN",
                root.join("claude").to_str().unwrap(),
            )],
        );
        assert_eq!(
            fs::read_to_string(root.join("keys")).unwrap(),
            "Enter\n",
            "{} {}",
            output.stdout_text(),
            output.stderr_text()
        );
    }
}

#[test]
fn bare_clear_refuses_open_call_on_waiting_snapshot() {
    let fixture = settled_fixture();
    write_activity(
        &fixture,
        "waiting",
        json!([{"turn_id":"fixture-turn", "call_id":"fixture-call", "input_digest":"fixture-digest"}]),
    );
    let root = fixture._tmp.path();
    let output = crate::cli::run(
        root,
        &[
            "--state-dir",
            fixture.state.to_str().unwrap(),
            "clear",
            ID,
            "--tmux-bin",
            fixture.tmux.to_str().unwrap(),
            "--timeout",
            "1",
            "--format",
            "json",
        ],
        &[(
            "AGENT_SESSION_CLAUDE_BIN",
            root.join("claude").to_str().unwrap(),
        )],
    );
    assert_eq!(
        output.stdout_json()["error"]["details"]["state"],
        "provider-tool-pending"
    );
}

fn event(name: &str, prompt: &str, extra: Value) -> Value {
    let mut payload = json!({
        "hook_event_name": name,
        "session_id": PROVIDER_SESSION,
        "prompt_id": prompt,
    });
    payload
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    payload
}

fn stop(prompt: &str) -> Value {
    event(
        "Stop",
        prompt,
        json!({"stop_hook_active": false, "background_tasks": []}),
    )
}

/// What the status view needs to treat the Stop as completed: a native idle
/// observation taken after it, bound to the accepted activity revision.
fn observe_native_idle_after_stop(fixture: &Fixture) {
    let activity: Value =
        serde_json::from_slice(&fs::read(fixture.session.join("activity.json")).unwrap()).unwrap();
    fs::write(
        fixture.session.join("activity.shadow.json"),
        json!({
            "schema_version": "agent-session.activity-shadow.v1",
            "runtime_id": incarnation(fixture),
            "runtime_generation": 1,
            "activity_revision": activity["state"]["revision"],
            "observation": {
                "observer_version": "claude-agents.v1",
                "rule_id": "claude_agents_idle",
                "observed_at": jiff::Timestamp::now().to_string(),
                "projection": "waiting",
                "disagrees": false,
            },
        })
        .to_string(),
    )
    .unwrap();
}

fn settled_fixture() -> Fixture {
    let fixture = claude_fixture();
    let runtime = incarnation(&fixture).to_owned();
    unread::seed_mailbox(&fixture, &runtime);
    write_activity(&fixture, "waiting", json!([]));
    fixture
}

fn clear_waiting(fixture: &Fixture) -> nils_test_support::cmd::CmdOutput {
    let root = fixture._tmp.path();
    let claude = root.join("claude");
    crate::cli::run(
        root,
        &[
            "--state-dir",
            fixture.state.to_str().unwrap(),
            "clear",
            ID,
            "--tmux-bin",
            fixture.tmux.to_str().unwrap(),
            "--wait-idle",
            "3",
            "--timeout",
            "1",
            "--format",
            "json",
        ],
        &[("AGENT_SESSION_CLAUDE_BIN", claude.to_str().unwrap())],
    )
}

fn sample_idle_via_clear(fixture: &Fixture) {
    let composer = fixture._tmp.path().join("composer");
    fs::write(
        &composer,
        "────────────────────\n❯ draft\n────────────────────\n",
    )
    .unwrap();
    let output = clear_waiting(fixture);
    assert_eq!(
        output.stdout_json()["error"]["code"],
        "send-composer-not-empty",
        "{} {}",
        output.stdout_text(),
        output.stderr_text()
    );
    fs::write(composer, super::EMPTY_COMPOSER).unwrap();
}

fn dispatch(fixture: &Fixture, payload: Value, block: bool) {
    let root = fixture._tmp.path();
    let policy = format!(
        r#"schema_version = "agent-hook.policy.v1"
bundle_id = "fixture"
version = "2026.01.01.1"
[[rules]]
id = "activity"
products = ["claude"]
events = ["UserPromptSubmit", "PreToolUse", "PostToolUse", "PostToolUseFailure", "PermissionDenied", "PermissionRequest", "Interrupt", "Stop"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = {{ id = "agent-session.activity.v1", reason_code = "activity" }}
{}"#,
        if block {
            r#"
[[rules]]
id = "block"
products = ["claude"]
events = ["PreToolUse"]
matcher = "Bash"
priority = 20
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "decision.block.v1", reason_code = "blocked", message = "blocked" }
"#
        } else {
            ""
        }
    );
    let policy_path = root.join("policy.toml");
    let config_path = root.join("hook-config.toml");
    fs::write(&policy_path, &policy).unwrap();
    fs::set_permissions(&policy_path, fs::Permissions::from_mode(0o600)).unwrap();
    let digest: String = Sha256::digest(policy.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    fs::write(&config_path, format!("schema_version = \"agent-hook.config.v1\"\n[policy]\npath = {}\ndigest = \"sha256:{digest}\"\n", toml_edit::Value::from(policy_path.to_string_lossy().into_owned()))).unwrap();
    fs::set_permissions(&config_path, fs::Permissions::from_mode(0o600)).unwrap();
    let hook = nils_test_support::bin::required_sibling("agent-hook", "nils-agent-hook");
    let mut child = Command::new(hook)
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "--state-dir",
            root.to_str().unwrap(),
            "dispatch",
            "--product",
            "claude",
            "--format",
            "json",
        ])
        .current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("PATH", "/usr/bin:/bin")
        .env(
            "AGENT_SESSION_BIN",
            nils_test_support::bin::resolve("agent-session"),
        )
        .env("AGENT_SESSION_STATE_DIR", &fixture.state)
        .env("AGENT_SESSION_ID", ID)
        .env("AGENT_SESSION_RUNTIME_ID", incarnation(fixture))
        .env(
            "AGENT_SESSION_CAPABILITY_FILE",
            capability(&fixture.state, ID),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(if block { 1 } else { 0 }),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// One provider turn, optionally running a tool the way a mailbox wake does.
fn turn(fixture: &Fixture, prompt: &str, tool: Option<&str>) {
    hook(fixture, event("UserPromptSubmit", prompt, json!({})));
    if let Some(call) = tool {
        let tool_event = json!({"tool_name": "Bash", "tool_use_id": call,
                                "tool_input": {"command": "agent-session message read"}});
        hook(fixture, event("PreToolUse", prompt, tool_event.clone()));
        hook(fixture, event("PostToolUse", prompt, tool_event));
    }
    hook(fixture, stop(prompt));
}

fn guard(fixture: &Fixture) -> [String; 3] {
    [
        "--if-idle".into(),
        "--expected-incarnation".into(),
        incarnation(fixture).into(),
    ]
}

#[test]
fn idle_delete_retires_claude_after_completed_turns_and_a_processed_wake() {
    for (label, turns) in [
        ("one turn", vec![("p1", None)]),
        ("a wake that read mail", vec![("p1", Some("t1"))]),
        (
            "turn, wake, turn",
            vec![("p1", None), ("p2", Some("t1")), ("p3", None)],
        ),
    ] {
        let mut fixture = settled_fixture();
        for (prompt, tool) in turns {
            turn(&fixture, prompt, tool);
        }
        observe_native_idle_after_stop(&fixture);
        let guard = guard(&fixture);
        let guard: Vec<&str> = guard.iter().map(String::as_str).collect();
        let output = delete_reaping_pane(&mut fixture, &guard);
        assert_eq!(
            output.code,
            0,
            "{label}: {} {}",
            output.stdout_text(),
            output.stderr_text()
        );
        assert_eq!(output.stdout_json()["data"]["deleted"], true, "{label}");
        assert!(!fixture.session.exists(), "{label}");
    }
}

#[test]
fn idle_delete_names_a_stop_whose_idle_proof_is_missing() {
    let mut fixture = settled_fixture();
    turn(&fixture, "p1", Some("t1"));
    let guard = guard(&fixture);
    let guard: Vec<&str> = guard.iter().map(String::as_str).collect();
    let error = assert_refused(&mut fixture, &guard, "session-state-mismatch");
    assert_eq!(error["details"]["state"], "completion-evidence-pending");
    assert_eq!(
        error["message"],
        "session is not idle: its last turn has no native idle proof yet"
    );
}

#[test]
fn idle_delete_retires_a_denied_call_after_verified_stop() {
    let mut fixture = settled_fixture();
    hook(&fixture, event("UserPromptSubmit", "p1", json!({})));
    hook(
        &fixture,
        event(
            "PreToolUse",
            "p1",
            json!({
                "tool_name": "Bash", "tool_use_id": "t1", "tool_input": {"command": "true"}
            }),
        ),
    );
    hook(&fixture, stop("p1"));
    sample_idle_via_clear(&fixture);
    let guard = guard(&fixture);
    let guard: Vec<&str> = guard.iter().map(String::as_str).collect();
    let output = delete_reaping_pane(&mut fixture, &guard);
    assert_eq!(
        output.code,
        0,
        "{} {}",
        output.stdout_text(),
        output.stderr_text()
    );
}

#[test]
fn idle_delete_requires_recorded_closure_for_open_call() {
    let mut fixture = settled_fixture();
    hook(&fixture, event("UserPromptSubmit", "p1", json!({})));
    hook(
        &fixture,
        event(
            "PreToolUse",
            "p1",
            json!({
                "tool_name":"Bash", "tool_use_id":"t1", "tool_input":{"command":"true"}
            }),
        ),
    );
    hook(&fixture, stop("p1"));
    observe_native_idle_after_stop(&fixture);
    let guard = guard(&fixture);
    let guard: Vec<&str> = guard.iter().map(String::as_str).collect();
    let error = assert_refused(&mut fixture, &guard, "session-state-mismatch");
    assert_eq!(error["details"]["state"], "completion-evidence-pending");
}

#[test]
fn dispatcher_terminal_calls_allow_idle_delete() {
    for case in [
        "denied",
        "blocked",
        "interrupted",
        "manual-denial",
        "oversized",
        "oversized-failure",
    ] {
        let mut fixture = settled_fixture();
        dispatch(&fixture, event("UserPromptSubmit", "p1", json!({})), false);
        let call = json!({"tool_name":"Bash", "tool_use_id":"t1", "tool_input":{"command":"true"}});
        dispatch(
            &fixture,
            event("PreToolUse", "p1", call.clone()),
            case == "blocked",
        );
        if case == "blocked" {
            let activity: Value =
                serde_json::from_slice(&fs::read(fixture.session.join("activity.json")).unwrap())
                    .unwrap();
            assert_eq!(
                activity["open_tool_calls"].as_array().map_or(0, Vec::len),
                0,
                "guard refusal must close the call before Stop"
            );
        }
        match case {
            "denied" => dispatch(&fixture, event("PermissionDenied", "p1", call), false),
            "oversized" => {
                let mut result = call;
                result["tool_response"] = json!("x".repeat(1024 * 1024));
                dispatch(&fixture, event("PostToolUse", "p1", result), false);
            }
            "oversized-failure" => {
                let mut result = call;
                result["error"] = json!("x".repeat(1024 * 1024));
                dispatch(&fixture, event("PostToolUseFailure", "p1", result), false);
            }
            _ => {}
        }
        if case == "manual-denial" {
            dispatch(
                &fixture,
                event(
                    "PermissionRequest",
                    "p1",
                    json!({"tool_name":"Bash","tool_input":{"command":"true"}}),
                ),
                false,
            );
            dispatch(
                &fixture,
                event("Interrupt", "p1", json!({"reason":"permission_denied"})),
                false,
            );
        } else {
            dispatch(&fixture, stop("p1"), false);
        }
        sample_idle_via_clear(&fixture);
        let shadow: Value = serde_json::from_slice(
            &fs::read(fixture.session.join("activity.shadow.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            shadow["observation"]["tool_calls_closed"],
            if matches!(case, "interrupted" | "manual-denial") {
                json!("closed-at-turn-end")
            } else {
                Value::Null
            },
            "{case}"
        );
        let guard = guard(&fixture);
        let guard: Vec<&str> = guard.iter().map(String::as_str).collect();
        let output = delete_reaping_pane(&mut fixture, &guard);
        assert_eq!(
            output.code,
            0,
            "{case}: {} {}",
            output.stdout_text(),
            output.stderr_text()
        );
    }
}

#[test]
fn dispatcher_verified_stop_closes_calls_from_interrupted_prior_turns() {
    for third_turn in [false, true] {
        let mut fixture = settled_fixture();
        dispatch(&fixture, event("UserPromptSubmit", "p1", json!({})), false);
        dispatch(
            &fixture,
            event(
                "PreToolUse",
                "p1",
                json!({"tool_name":"Bash", "tool_use_id":"t1", "tool_input":{"command":"true"}}),
            ),
            false,
        );
        dispatch(&fixture, event("UserPromptSubmit", "p2", json!({})), false);
        dispatch(&fixture, stop("p2"), false);
        sample_idle_via_clear(&fixture);
        if third_turn {
            dispatch(&fixture, event("UserPromptSubmit", "p3", json!({})), false);
            let activity: Value =
                serde_json::from_slice(&fs::read(fixture.session.join("activity.json")).unwrap())
                    .unwrap();
            assert_eq!(
                activity["open_tool_calls"].as_array().map_or(0, Vec::len),
                0
            );
            // Evict the fixture's cached sample so the third turn gets a fresh observation.
            fs::remove_file(fixture.session.join("activity.shadow.json")).unwrap();
            dispatch(&fixture, stop("p3"), false);
            sample_idle_via_clear(&fixture);
        }
        let guard = guard(&fixture);
        let guard: Vec<&str> = guard.iter().map(String::as_str).collect();
        let output = delete_reaping_pane(&mut fixture, &guard);
        assert_eq!(
            output.code,
            0,
            "third_turn={third_turn}: {} {}",
            output.stdout_text(),
            output.stderr_text()
        );
    }
}

#[test]
fn dispatcher_running_call_still_refuses_idle_delete() {
    let mut fixture = settled_fixture();
    dispatch(&fixture, event("UserPromptSubmit", "p1", json!({})), false);
    dispatch(
        &fixture,
        event(
            "PreToolUse",
            "p1",
            json!({
                "tool_name":"Bash", "tool_use_id":"t1", "tool_input":{"command":"true"}
            }),
        ),
        false,
    );
    fs::write(
        fixture._tmp.path().join("claude-agents.json"),
        r#"[{"sessionId":"resume-session-id","status":"busy"}]"#,
    )
    .unwrap();
    dispatch(
        &fixture,
        event(
            "Stop",
            "p1",
            json!({"stop_hook_active":false, "background_tasks":[{"id":"task-1"}]}),
        ),
        false,
    );
    let activity: Value =
        serde_json::from_slice(&fs::read(fixture.session.join("activity.json")).unwrap()).unwrap();
    assert_eq!(
        activity["open_tool_calls"].as_array().map(Vec::len),
        Some(1)
    );
    let clear = clear_waiting(&fixture);
    assert_eq!(
        clear.stdout_json()["error"]["code"],
        "conversation-idle-timeout",
        "{}",
        clear.stdout_text()
    );
    let activity: Value =
        serde_json::from_slice(&fs::read(fixture.session.join("activity.json")).unwrap()).unwrap();
    assert_eq!(
        activity["open_tool_calls"].as_array().map(Vec::len),
        Some(1)
    );
    let guard = guard(&fixture);
    let guard: Vec<&str> = guard.iter().map(String::as_str).collect();
    let error = assert_refused(&mut fixture, &guard, "session-state-mismatch");
    assert_eq!(error["details"]["state"], "provider-tool-pending");
}

#[test]
fn dispatcher_guard_refusal_allows_waiting_clear() {
    let fixture = settled_fixture();
    install_clear_input(&fixture);
    dispatch(&fixture, event("UserPromptSubmit", "p1", json!({})), false);
    dispatch(
        &fixture,
        event(
            "PreToolUse",
            "p1",
            json!({"tool_name":"Bash", "tool_use_id":"t1", "tool_input":{"command":"true"}}),
        ),
        true,
    );
    let activity: Value =
        serde_json::from_slice(&fs::read(fixture.session.join("activity.json")).unwrap()).unwrap();
    assert_eq!(
        activity["open_tool_calls"].as_array().map_or(0, Vec::len),
        0
    );
    dispatch(&fixture, stop("p1"), false);
    let clear = clear_waiting(&fixture);
    assert_eq!(
        clear.stdout_json()["error"]["code"],
        "conversation-clear-unconfirmed",
        "{}",
        clear.stdout_text()
    );
    assert_eq!(
        fs::read_to_string(fixture._tmp.path().join("submissions")).unwrap(),
        "/clear\n"
    );
    assert_eq!(
        fs::read_to_string(fixture._tmp.path().join("keys")).unwrap(),
        "Enter\n"
    );
}

#[test]
fn idle_delete_refuses_unread_mail_after_a_processed_wake() {
    let mut fixture = settled_fixture();
    turn(&fixture, "p1", Some("t1"));
    observe_native_idle_after_stop(&fixture);
    let sent = unread::deliver(&fixture);
    assert_eq!(sent.code, 0, "{}", sent.stdout_text());
    let mut guard = guard(&fixture).to_vec();
    guard.push("--if-unread-empty".into());
    let guard: Vec<&str> = guard.iter().map(String::as_str).collect();
    let error = assert_refused(&mut fixture, &guard, "session-mailbox-not-empty");
    assert_eq!(error["details"]["predicate"], "unread-empty");
    assert_eq!(error["details"]["unread_message_count"], 1);
}

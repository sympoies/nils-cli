mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use pretty_assertions::{assert_eq, assert_ne};

use support::Fixture;

const POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"

[[rules]]
id = "session.activity"
products = ["codex", "claude"]
events = ["UserPromptSubmit", "PreToolUse"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.activity.v1", reason_code = "activity-recorded" }
"#;

#[test]
fn lifecycle_activity_uses_the_typed_cli_with_metadata_only_json() {
    let fixture = Fixture::new(POLICY);
    let fake = fixture.root.join("agent-session-fake");
    let args_path = fixture.root.join("activity.args");
    let input_path = fixture.root.join("activity.json");
    fs::write(
        &fake,
        "#!/bin/sh\nset -eu\nif [ \"$2\" = hook ]; then exit 0; fi\nprintf '%s\\n' \"$@\" > \"$CAPTURE_ARGS\"\ndd of=\"$CAPTURE_STDIN\" status=none\n",
    )
    .expect("fake agent-session");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).expect("fake mode");
    let envs = [
        ("AGENT_SESSION_BIN", fake.to_str().expect("fake path")),
        ("AGENT_SESSION_ID", "managed-session"),
        ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"),
        ("CAPTURE_ARGS", args_path.to_str().expect("args path")),
        ("CAPTURE_STDIN", input_path.to_str().expect("stdin path")),
    ];

    let codex = fixture.run_with_env(
        &["dispatch", "--product", "codex", "--format", "json"],
        Some(
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"provider-session-secret","turn_id":"provider-turn-secret","prompt":"prompt-secret","tool_input":{"command":"command-secret"}}"#,
        ),
        &envs,
    );
    assert_eq!(codex.code, 0, "stderr={}", codex.stderr_text());
    assert_eq!(
        fs::read_to_string(&args_path).expect("captured args"),
        "activity\nevent\n--format\njson\n--stdin\nmanaged-session\n"
    );
    let codex_event = fs::read_to_string(&input_path).expect("captured event");
    let codex_json: serde_json::Value = serde_json::from_str(&codex_event).expect("event JSON");
    assert_eq!(codex_json["schema_version"], "agent-session.turn-event.v1");
    assert_eq!(codex_json["runtime_id"], "managed-runtime");
    assert_eq!(codex_json["provider"], "codex");
    assert_eq!(codex_json["kind"], "turn_started");
    assert_eq!(codex_json["confidence"], "observed");
    assert_eq!(codex_json["source_kind"], "provider_hook");
    assert!(
        codex_json["provider_session_id"]
            .as_str()
            .is_some_and(|value| value.starts_with("local:v1:"))
    );
    for secret in [
        "provider-session-secret",
        "provider-turn-secret",
        "prompt-secret",
        "command-secret",
        "prompt",
        "tool_input",
    ] {
        assert!(!codex_event.contains(secret), "leaked {secret}");
    }

    let claude = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(
            r#"{"hook_event_name":"PreToolUse","tool_name":"AskUserQuestion","tool_use_id":"question-secret","session_id":"claude-session-secret","prompt_id":"claude-prompt-secret","tool_input":{"questions":[{"question":"private-question"}]}}"#,
        ),
        &envs,
    );
    assert_eq!(claude.code, 0, "stderr={}", claude.stderr_text());
    let claude_event = fs::read_to_string(&input_path).expect("captured event");
    let claude_json: serde_json::Value = serde_json::from_str(&claude_event).expect("event JSON");
    assert_eq!(claude_json["provider"], "claude");
    assert_eq!(claude_json["kind"], "attention_requested");
    assert_eq!(claude_json["attention_kind"], "clarification");
    assert!(
        claude_json["attention_id"]
            .as_str()
            .is_some_and(|value| value.starts_with("local:v1:"))
    );
    // The clarification names its turn by the projected prompt_id, which
    // agent-session uses to supersede a stale open Claude turn (#1962).
    assert!(
        claude_json["provider_turn_id"]
            .as_str()
            .is_some_and(|value| value.starts_with("local:v1:")),
        "AskUserQuestion prompt_id was not correlated: {claude_event}"
    );
    for secret in [
        "question-secret",
        "claude-prompt-secret",
        "claude-session-secret",
        "private-question",
        "questions",
        "tool_input",
    ] {
        assert!(
            !claude_event.contains(secret),
            "activity event must redact sensitive values"
        );
    }
}

#[test]
fn claude_permission_denial_is_observational_without_tool_metadata() {
    let policy = PROMPT_ID_POLICY.replace(
        "[\"Stop\", \"PermissionRequest\"]",
        "[\"PermissionRequest\", \"PermissionDenied\", \"PostToolUse\"]",
    );
    let fixture = Fixture::new(&policy);
    let fake = fixture.root.join("agent-session-fake");
    let input = fixture.root.join("activity.json");
    fs::write(
        &fake,
        "#!/bin/sh\nif [ \"$2\" = hook ]; then exit 0; fi\ndd of=\"$CAPTURE_STDIN\" status=none\n",
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    for name in ["PermissionRequest", "PermissionDenied", "PostToolUse"] {
        let payload = serde_json::json!({"hook_event_name": name, "session_id": "session-1",
            "prompt_id": "turn-1", "tool_name": "Bash", "tool_input": {"command": "private-command"}}).to_string();
        let result = fixture.run_with_env(
            &["dispatch", "--product", "claude", "--format", "json"],
            Some(&payload),
            &[
                ("AGENT_SESSION_BIN", fake.to_str().unwrap()),
                ("AGENT_SESSION_ID", "managed-session"),
                ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"),
                ("CAPTURE_STDIN", input.to_str().unwrap()),
            ],
        );
        assert_eq!(result.code, 0, "{}", result.stderr_text());
        let serialized = fs::read_to_string(&input).unwrap();
        let event: serde_json::Value = serde_json::from_str(&serialized).unwrap();
        assert!(event.get("attention_tool_id").is_none());
        assert!(!serialized.contains("private-command"));
        // Only the approval names its tool, so the session view can say what
        // is waited on. Results without a tool_use_id carry no tool metadata.
        match name {
            "PermissionRequest" => {
                assert_eq!(event["tool_call"]["phase"], "permission");
                assert_eq!(event["tool_call"]["tool_name"], "Bash");
            }
            _ => assert!(!serialized.contains("Bash"), "{name}"),
        }
        if name == "PermissionDenied" {
            assert_eq!(event["kind"], "progress");
        }
    }
}

const TOOL_CALL_POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"

[[rules]]
id = "session.activity"
products = ["claude"]
events = ["PreToolUse", "PermissionRequest", "PostToolUse", "PostToolUseFailure", "PermissionDenied"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.activity.v1", reason_code = "activity-recorded" }
"#;

#[test]
fn oversized_claude_result_still_records_the_finished_call() {
    let fixture = Fixture::new(TOOL_CALL_POLICY);
    let fake = fixture.root.join("agent-session-fake");
    let input = fixture.root.join("activity.json");
    fs::write(
        &fake,
        "#!/bin/sh\nif [ \"$2\" = hook ]; then exit 0; fi\ndd of=\"$CAPTURE_STDIN\" status=none\n",
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let payload = serde_json::json!({
        "hook_event_name": "PostToolUse", "session_id": "session-1", "prompt_id": "turn-1",
        "tool_name": "Bash", "tool_use_id": "call-1", "tool_input": {"command": "true"},
        "tool_response": "x".repeat(1024 * 1024),
    })
    .to_string();
    let result = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(&payload),
        &[
            ("AGENT_SESSION_BIN", fake.to_str().unwrap()),
            ("AGENT_SESSION_ID", "managed-session"),
            ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"),
            ("CAPTURE_STDIN", input.to_str().unwrap()),
        ],
    );
    assert_eq!(result.code, 0, "{}", result.stderr_text());
    let event: serde_json::Value = serde_json::from_slice(&fs::read(input).unwrap()).unwrap();
    assert_eq!(event["tool_call"]["phase"], "finished");
}

#[test]
fn oversized_claude_failure_still_records_the_finished_call() {
    let fixture = Fixture::new(TOOL_CALL_POLICY);
    let fake = fixture.root.join("agent-session-fake");
    let input = fixture.root.join("activity.json");
    fs::write(
        &fake,
        "#!/bin/sh\nif [ \"$2\" = hook ]; then exit 0; fi\ndd of=\"$CAPTURE_STDIN\" status=none\n",
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let payload = serde_json::json!({"hook_event_name":"PostToolUseFailure", "session_id":"session-1", "prompt_id":"turn-1", "tool_name":"Bash", "tool_use_id":"call-1", "tool_input":{"command":"true"}, "error":"x".repeat(1024 * 1024)}).to_string();
    let result = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(&payload),
        &[
            ("AGENT_SESSION_BIN", fake.to_str().unwrap()),
            ("AGENT_SESSION_ID", "managed-session"),
            ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"),
            ("CAPTURE_STDIN", input.to_str().unwrap()),
        ],
    );
    assert_eq!(result.code, 0, "{}", result.stderr_text());
    let event: serde_json::Value = serde_json::from_slice(&fs::read(input).unwrap()).unwrap();
    assert_eq!(event["tool_call"]["phase"], "finished");
}

#[test]
fn oversized_result_does_not_bypass_the_metadata_limit() {
    let fixture = Fixture::new(TOOL_CALL_POLICY);
    let payload = serde_json::json!({"hook_event_name":"PostToolUse", "tool_name":"Bash", "tool_use_id":"call-1", "tool_input":{"command":"x".repeat(1024 * 1024 + 100)}, "tool_response":"small"}).to_string();
    let result = fixture.run(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(&payload),
    );
    assert_eq!(result.code, 65);
    assert_eq!(
        result.stdout_json()["error"]["code"],
        "provider-input-too-large"
    );
}

#[test]
fn oversized_result_accepts_supported_event_sources() {
    let fixture = Fixture::new(TOOL_CALL_POLICY);
    let fake = fixture.root.join("agent-session-fake");
    let input = fixture.root.join("activity.json");
    fs::write(
        &fake,
        "#!/bin/sh\nif [ \"$2\" = hook ]; then exit 0; fi\ndd of=\"$CAPTURE_STDIN\" status=none\n",
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    for explicit in [true, false] {
        let mut payload = serde_json::json!({"session_id":"session-1", "prompt_id":"turn-1", "tool_name":"Bash", "tool_use_id":"call-1", "tool_input":{"command":"true"}, "tool_response":"x".repeat(1024 * 1024)});
        if !explicit {
            payload["event"] = serde_json::json!("PostToolUse");
        }
        let mut args = vec!["dispatch", "--product", "claude", "--format", "json"];
        if explicit {
            args.extend(["--event", "PostToolUse"]);
        }
        let result = fixture.run_with_env(
            &args,
            Some(&payload.to_string()),
            &[
                ("AGENT_SESSION_BIN", fake.to_str().unwrap()),
                ("AGENT_SESSION_ID", "managed-session"),
                ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"),
                ("CAPTURE_STDIN", input.to_str().unwrap()),
            ],
        );
        assert_eq!(
            result.code,
            0,
            "explicit={explicit}: {}",
            result.stderr_text()
        );
        let event: serde_json::Value = serde_json::from_slice(&fs::read(&input).unwrap()).unwrap();
        assert_eq!(event["tool_call"]["phase"], "finished");
    }
}

#[test]
fn blocked_claude_call_records_its_finish() {
    let policy = format!(
        "{TOOL_CALL_POLICY}\n[[rules]]\nid = \"guard.block\"\nproducts = [\"claude\"]\nevents = [\"PreToolUse\"]\nmatcher = \"Bash\"\npriority = 20\nmode = \"enforce\"\nfailure_posture = \"closed\"\noverride_class = \"locked\"\ncapability = {{ id = \"decision.block.v1\", reason_code = \"blocked\", message = \"blocked\" }}\n"
    );
    let fixture = Fixture::new(&policy);
    let fake = fixture.root.join("agent-session-fake");
    let input = fixture.root.join("activity.json");
    fs::write(
        &fake,
        "#!/bin/sh\nif [ \"$2\" = hook ]; then exit 0; fi\ndd of=\"$CAPTURE_STDIN\" status=none\n",
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let payload = r#"{"hook_event_name":"PreToolUse","session_id":"session-1","prompt_id":"turn-1","tool_name":"Bash","tool_use_id":"call-1","tool_input":{"command":"true"}}"#;
    let result = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(payload),
        &[
            ("AGENT_SESSION_BIN", fake.to_str().unwrap()),
            ("AGENT_SESSION_ID", "managed-session"),
            ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"),
            ("CAPTURE_STDIN", input.to_str().unwrap()),
        ],
    );
    assert_eq!(result.code, 1, "{}", result.stderr_text());
    let event: serde_json::Value = serde_json::from_slice(&fs::read(input).unwrap()).unwrap();
    assert_eq!(event["tool_call"]["phase"], "finished");
}

#[test]
fn claude_tool_call_evidence_correlates_without_leaking_content() {
    let fixture = Fixture::new(TOOL_CALL_POLICY);
    let fake = fixture.root.join("agent-session-fake");
    let input = fixture.root.join("activity.json");
    fs::write(
        &fake,
        "#!/bin/sh\nif [ \"$2\" = hook ]; then exit 0; fi\ndd of=\"$CAPTURE_STDIN\" status=none\n",
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let dispatch = |name: &str, tool_use_id: Option<&str>, command: &str| {
        let mut payload = serde_json::json!({
            "hook_event_name": name, "session_id": "session-1", "prompt_id": "turn-1",
            "tool_name": "Bash", "tool_input": {"command": command, "description": "private-text"},
        });
        if let Some(id) = tool_use_id {
            payload["tool_use_id"] = serde_json::json!(id);
        }
        let result = fixture.run_with_env(
            &["dispatch", "--product", "claude", "--format", "json"],
            Some(&payload.to_string()),
            &[
                ("AGENT_SESSION_BIN", fake.to_str().unwrap()),
                ("AGENT_SESSION_ID", "managed-session"),
                ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"),
                ("CAPTURE_STDIN", input.to_str().unwrap()),
            ],
        );
        assert_eq!(result.code, 0, "{}", result.stderr_text());
        let serialized = fs::read_to_string(&input).unwrap();
        for private in [
            "private-command",
            "other-command",
            "private-text",
            "toolu-secret",
        ] {
            assert!(!serialized.contains(private), "{name} leaked {private}");
        }
        serde_json::from_str::<serde_json::Value>(&serialized).unwrap()
    };

    let started = dispatch("PreToolUse", Some("toolu-secret"), "private-command");
    let requested = dispatch("PermissionRequest", None, "private-command");
    let other = dispatch("PermissionRequest", None, "other-command");
    let finished = dispatch("PostToolUse", Some("toolu-secret"), "private-command");
    let failed = dispatch(
        "PostToolUseFailure",
        Some("toolu-secret"),
        "private-command",
    );
    let denied = dispatch("PermissionDenied", Some("toolu-secret"), "private-command");

    assert_eq!(started["kind"], "progress");
    assert_eq!(started["tool_call"]["phase"], "started");
    assert!(started["tool_call"].get("subagent").is_none());
    assert_eq!(requested["kind"], "attention_requested");
    assert_eq!(requested["tool_call"]["phase"], "permission");
    assert_eq!(requested["tool_call"]["tool_name"], "Bash");
    // The request has no call id; it matches its call by the input digest.
    assert!(requested["tool_call"].get("call_id").is_none());
    assert_eq!(
        requested["tool_call"]["input_digest"],
        started["tool_call"]["input_digest"]
    );
    assert_ne!(
        other["tool_call"]["input_digest"],
        started["tool_call"]["input_digest"]
    );
    for result in [&finished, &failed, &denied] {
        assert_eq!(result["tool_call"]["phase"], "finished");
        assert_eq!(
            result["tool_call"]["call_id"],
            started["tool_call"]["call_id"]
        );
        assert!(result["tool_call"].get("input_digest").is_none());
    }
}

const PROMPT_ID_POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"

[[rules]]
id = "session.activity"
products = ["claude"]
events = ["Stop", "PermissionRequest"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.activity.v1", reason_code = "activity-recorded" }
"#;

const FAILURE_POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"

[[rules]]
id = "session.activity"
products = ["codex", "claude"]
events = ["PreToolUse", "Stop"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.activity.v1", reason_code = "activity-recorded" }
"#;

const FAILURE_COORDINATION_POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"

[[rules]]
id = "session.activity"
products = ["codex"]
events = ["Stop"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.activity.v1", reason_code = "activity-recorded" }

[[rules]]
id = "session.coordination"
products = ["codex"]
events = ["Stop"]
priority = 20
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.coordination.v1", reason_code = "coordination-admitted" }
"#;

#[test]
fn claude_prompt_id_is_correlated_as_the_provider_turn_id() {
    let fixture = Fixture::new(PROMPT_ID_POLICY);
    let fake = fixture.root.join("agent-session-fake");
    let args_path = fixture.root.join("activity.args");
    let input_path = fixture.root.join("activity.json");
    fs::write(
        &fake,
        "#!/bin/sh\nset -eu\nif [ \"$2\" = hook ]; then exit 0; fi\nprintf '%s\\n' \"$@\" > \"$CAPTURE_ARGS\"\ndd of=\"$CAPTURE_STDIN\" status=none\n",
    )
    .expect("fake agent-session");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).expect("fake mode");
    let envs = [
        ("AGENT_SESSION_BIN", fake.to_str().expect("fake path")),
        ("AGENT_SESSION_ID", "managed-session"),
        ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"),
        ("CAPTURE_ARGS", args_path.to_str().expect("args path")),
        ("CAPTURE_STDIN", input_path.to_str().expect("stdin path")),
    ];

    // Claude's real Stop payload carries `prompt_id`, never `turn_id`, so
    // correlation has to accept it or every Claude event stays uncorrelated.
    let stop = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(
            r#"{"hook_event_name":"Stop","session_id":"claude-session-secret","prompt_id":"claude-prompt-secret","stop_hook_active":false,"background_tasks":[],"last_assistant_message":"message-secret"}"#,
        ),
        &envs,
    );
    assert_eq!(stop.code, 0, "stderr={}", stop.stderr_text());
    let stop_event = fs::read_to_string(&input_path).expect("captured event");
    let stop_json: serde_json::Value = serde_json::from_str(&stop_event).expect("event JSON");
    assert_eq!(stop_json["provider"], "claude");
    assert_eq!(stop_json["kind"], "stop_observed");
    assert_eq!(stop_json["completion_candidate"], true);
    assert_eq!(stop_json["completion_candidate_reason"], "candidate");
    assert!(
        stop_json["provider_turn_id"]
            .as_str()
            .is_some_and(|value| value.starts_with("local:v1:")),
        "prompt_id was not correlated: {stop_event}"
    );
    for secret in [
        "claude-prompt-secret",
        "claude-session-secret",
        "message-secret",
        "last_assistant_message",
        "prompt_id",
    ] {
        assert!(!stop_event.contains(secret), "leaked {secret}");
    }

    let continuation = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(
            r#"{"hook_event_name":"Stop","session_id":"claude-session-secret","prompt_id":"claude-prompt-secret","stop_hook_active":true,"background_tasks":[]}"#,
        ),
        &envs,
    );
    assert_eq!(
        continuation.code,
        0,
        "stderr={}",
        continuation.stderr_text()
    );
    let continued: serde_json::Value =
        serde_json::from_slice(&fs::read(&input_path).unwrap()).unwrap();
    assert_eq!(continued["provider_turn_id"], stop_json["provider_turn_id"]);
    assert_ne!(continued["completion_candidate"], true);
    assert_eq!(
        continued["completion_candidate_reason"],
        "stop_hook_active_no_background_tasks"
    );

    // An explicit `turn_id` still wins, so a provider that grows the documented
    // field keeps its own identity instead of the fallback.
    let explicit = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(
            r#"{"hook_event_name":"Stop","session_id":"claude-session-secret","turn_id":"explicit-turn","prompt_id":"claude-prompt-secret","stop_hook_active":false}"#,
        ),
        &envs,
    );
    assert_eq!(explicit.code, 0, "stderr={}", explicit.stderr_text());
    let explicit_event = fs::read_to_string(&input_path).expect("captured event");
    let explicit_json: serde_json::Value =
        serde_json::from_str(&explicit_event).expect("event JSON");
    assert_ne!(
        explicit_json["provider_turn_id"], stop_json["provider_turn_id"],
        "turn_id must not be shadowed by prompt_id"
    );

    // Claude stamps a subagent's hooks with the session's current `prompt_id`
    // (Claude Code 2.1.285 canary), so a subagent approval request binds to the
    // same turn as the parent's events and cannot supersede it.
    let subagent = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(
            r#"{"hook_event_name":"PermissionRequest","tool_name":"Bash","session_id":"claude-session-secret","prompt_id":"claude-prompt-secret","agent_id":"agent-secret","agent_type":"general-purpose","tool_input":{"command":"command-secret"}}"#,
        ),
        &envs,
    );
    assert_eq!(subagent.code, 0, "stderr={}", subagent.stderr_text());
    let subagent_event = fs::read_to_string(&input_path).expect("captured event");
    let subagent_json: serde_json::Value =
        serde_json::from_str(&subagent_event).expect("event JSON");
    assert_eq!(subagent_json["kind"], "attention_requested");
    assert_eq!(subagent_json["attention_kind"], "approval");
    assert_eq!(
        subagent_json["provider_turn_id"], stop_json["provider_turn_id"],
        "a subagent request must bind to the parent's turn: {subagent_event}"
    );
    assert_eq!(subagent_json["tool_call"]["subagent"], true);
    for field in ["agent-secret", "command-secret", "general-purpose"] {
        assert!(!subagent_event.contains(field), "leaked {field}");
    }
}

#[test]
fn failed_stop_activity_is_terminally_degraded_without_weakening_pre_tool_admission() {
    let fixture = Fixture::new(FAILURE_POLICY);
    let fake = fixture.root.join("agent-session-failing");
    fs::write(&fake, "#!/bin/sh\nexit 65\n").expect("fake agent-session");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).expect("fake mode");
    let envs = [
        ("AGENT_SESSION_BIN", fake.to_str().expect("fake path")),
        ("AGENT_SESSION_ID", "managed-session"),
        ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"),
    ];

    for product in ["codex", "claude"] {
        let stop = fixture.run_with_env(
            &["dispatch", "--product", product, "--format", "json"],
            Some(r#"{"hook_event_name":"Stop"}"#),
            &envs,
        );
        assert_eq!(
            stop.code,
            0,
            "{product} failed terminal activity observation must not create an infinite Stop loop: stdout={} stderr={}",
            stop.stdout_text(),
            stop.stderr_text()
        );
        assert_eq!(stop.stdout_json()["data"]["action"], "warn");
        assert_eq!(
            stop.stdout_json()["data"]["reasons"][0]["code"],
            "activity-stop-reconciliation-required"
        );

        // Consecutive failing Stops never hand the model context: Claude
        // would turn it into a new turn on every stop (sympoies/nils-cli#1962),
        // and Codex Stop cannot carry it.
        for attempt in 0..2 {
            let provider = fixture.run_with_env(
                &["dispatch", "--product", product, "--format", "provider"],
                Some(r#"{"hook_event_name":"Stop"}"#),
                &envs,
            );
            assert_eq!(
                provider.code,
                0,
                "{product} provider rendering must preserve terminal admission: stdout={} stderr={}",
                provider.stdout_text(),
                provider.stderr_text()
            );
            assert_eq!(
                provider.stdout_json(),
                serde_json::json!({}),
                "{product} Stop attempt {attempt} renders no model-visible context"
            );
        }
    }

    let pre_tool = fixture.run_with_env(
        &["dispatch", "--product", "codex", "--format", "json"],
        Some(r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"true"}}"#),
        &envs,
    );
    assert_eq!(
        pre_tool.code, 1,
        "ordinary tool admission must remain fail closed when activity recording fails"
    );
    assert_eq!(pre_tool.stdout_json()["data"]["action"], "block");
    assert_eq!(
        pre_tool.stdout_json()["data"]["reasons"][0]["code"],
        "session.activity:capability-failure-closed"
    );
}

#[test]
fn failed_stop_activity_does_not_override_authoritative_coordination_block() {
    let fixture = Fixture::new(FAILURE_COORDINATION_POLICY);
    let fake = fixture.root.join("agent-session-failing");
    fs::write(&fake, "#!/bin/sh\nexit 65\n").expect("fake agent-session");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).expect("fake mode");

    let hooks = fixture.home.join(".codex/hooks");
    fs::create_dir_all(&hooks).expect("hook directory");
    let handler = hooks.join("session-coordination-guard.py");
    fs::write(
        &handler,
        "#!/bin/sh\nset -eu\nprintf '%s\\n' '{\"decision\":\"block\",\"reason\":\"claim-conflict\"}'\n",
    )
    .expect("coordination handler");
    fs::set_permissions(&handler, fs::Permissions::from_mode(0o700)).expect("handler mode");

    let blocked = fixture.run_with_env(
        &["dispatch", "--product", "codex", "--format", "json"],
        Some(r#"{"hook_event_name":"Stop"}"#),
        &[
            ("AGENT_SESSION_BIN", fake.to_str().expect("fake path")),
            ("AGENT_SESSION_ID", "managed-session"),
            ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"),
        ],
    );
    assert_eq!(blocked.code, 1, "stderr={}", blocked.stderr_text());
    let decision = blocked.stdout_json();
    assert_eq!(decision["data"]["action"], "block");
    let reasons = decision["data"]["reasons"]
        .as_array()
        .expect("decision reasons");
    assert!(
        reasons.iter().any(|reason| {
            reason["code"] == "activity-stop-reconciliation-required"
                && reason["disposition"] == "warn"
        }),
        "missing activity warning: {decision}"
    );
    assert!(
        reasons.iter().any(|reason| {
            reason["code"] == "coordination-admitted" && reason["disposition"] == "block"
        }),
        "missing coordination block: {decision}"
    );
}

#[test]
fn claude_native_clear_delivers_only_private_identity_to_lifecycle_helper() {
    let policy = POLICY.replace(
        "events = [\"UserPromptSubmit\", \"PreToolUse\"]",
        "events = [\"SessionStart\"]",
    );
    let fixture = Fixture::new(&policy);
    let session_dir = fixture.session_state.join("sessions/managed-session");
    fs::create_dir_all(&session_dir).unwrap();
    fs::set_permissions(&session_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(session_dir.join("session.json"), r#"{"id":"managed-session","agent":"claude","runtime":{"launch_id":"managed-runtime","generation":1}}"#).unwrap();
    let fake = fixture.root.join("agent-session-clear-helper");
    let receipt = fixture.root.join("clear-receipt.json");
    fs::write(
        &fake,
        "#!/bin/sh\nset -eu\nif [ \"$2\" = hook ]; then dd of=\"$CLEAR_RECEIPT\" status=none; fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let output = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(r#"{"hook_event_name":"SessionStart","source":"clear","session_id":"fresh-conversation","cwd":"/private-path-canary","prompt":"private-prompt-canary"}"#),
        &[("AGENT_SESSION_BIN", fake.to_str().unwrap()), ("AGENT_SESSION_ID", "managed-session"),
          ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"), ("CLEAR_RECEIPT", receipt.to_str().unwrap())],
    );
    assert_eq!(output.code, 0, "{}", output.stderr_text());
    let captured: serde_json::Value = serde_json::from_slice(&fs::read(receipt).unwrap()).unwrap();
    assert_eq!(
        captured,
        serde_json::json!({"hook_event_name":"SessionStart","source":"clear","session_id":"fresh-conversation"})
    );
    let retained: serde_json::Value =
        serde_json::from_slice(&fs::read(session_dir.join("provider-conversation.json")).unwrap())
            .unwrap();
    assert_eq!(retained["session_id"], "fresh-conversation");
    assert_eq!(retained["runtime_generation"], 1);
    // A failing helper cannot erase the exact recovery evidence.
    fs::write(&fake, "#!/bin/sh\nexit 65\n").unwrap();
    let failed = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(r#"{"hook_event_name":"SessionStart","source":"clear","session_id":"recovery-conversation"}"#),
        &[("AGENT_SESSION_BIN", fake.to_str().unwrap()), ("AGENT_SESSION_ID", "managed-session"),
          ("AGENT_SESSION_RUNTIME_ID", "managed-runtime")],
    );
    assert_ne!(failed.code, 0);
    let retained: serde_json::Value =
        serde_json::from_slice(&fs::read(session_dir.join("provider-conversation.json")).unwrap())
            .unwrap();
    assert_eq!(retained["session_id"], "recovery-conversation");
    assert!(!failed.stdout_text().contains("recovery-conversation"));
    for canary in [
        "fresh-conversation",
        "private-path-canary",
        "private-prompt-canary",
    ] {
        assert!(!output.stdout_text().contains(canary));
        assert!(!output.stderr_text().contains(canary));
    }
}

#[test]
fn archive_projection_is_separate_from_activity_and_contains_only_turn_fields() {
    let fixture = Fixture::new(POLICY);
    let fake = fixture.root.join("agent-session-fake");
    let path = fixture.root.join("archive.json");
    fs::write(
        &fake,
        r#"#!/bin/sh
if [ "$6" = ConversationArchive ]; then cat > "$CAPTURE_STDIN"; exit 1; fi
cat >/dev/null
"#,
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let result = fixture.run_with_env(
        &["dispatch","--product","claude","--format","json"],
        Some(r#"{"hook_event_name":"UserPromptSubmit","session_id":"thread","prompt_id":"turn","prompt":"synthetic text","tool_input":{"command":"excluded"},"transcript_path":"excluded","thinking":"excluded"}"#),
        &[("AGENT_SESSION_BIN",fake.to_str().unwrap()),("AGENT_SESSION_ID","managed-session"),
          ("AGENT_SESSION_RUNTIME_ID","managed-runtime"),("CAPTURE_STDIN",path.to_str().unwrap())]);
    assert_eq!(result.code, 0);
    assert!(path.exists(), "missing private archive projection");
    let payload: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        payload,
        serde_json::json!({"hook_event_name":"UserPromptSubmit","session_id":"thread","prompt_id":"turn","prompt":"synthetic text"})
    );
    assert!(!result.stdout_text().contains("synthetic text"));
}

fn archive_dispatch(event: &str, fail_activity: bool) -> serde_json::Value {
    let fixture = Fixture::new(&POLICY.replace("UserPromptSubmit", event));
    let fake = fixture.root.join("agent-session-fake");
    let path = fixture.root.join("archive.json");
    fs::write(
        &fake,
        r#"#!/bin/sh
if [ "$6" = ConversationArchive ]; then cat > "$CAPTURE_STDIN"; exit 0; fi
cat > "$CAPTURE_EVENT"
exit "$ACTIVITY_STATUS"
"#,
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let activity = fixture.root.join("event.json");
    let raw = serde_json::json!({"hook_event_name":event,"session_id":"thread","prompt_id":"turn","prompt":"fixture"});
    let result = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(&raw.to_string()),
        &[
            ("AGENT_SESSION_BIN", fake.to_str().unwrap()),
            ("AGENT_SESSION_ID", "managed-session"),
            ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"),
            ("CAPTURE_STDIN", path.to_str().unwrap()),
            ("CAPTURE_EVENT", activity.to_str().unwrap()),
            ("ACTIVITY_STATUS", if fail_activity { "1" } else { "0" }),
        ],
    );
    if !fail_activity {
        assert_eq!(result.code, 0, "{}", result.stdout_text());
        assert!(
            fs::read_to_string(activity)
                .unwrap()
                .contains("stop_observed")
        );
    }
    assert!(path.exists(), "archive skipped on {event}");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn archive_still_runs_when_activity_recording_fails() {
    let payload = archive_dispatch("UserPromptSubmit", true);
    assert_eq!(payload["prompt"], "fixture");
}

#[test]
fn archive_claude_interrupt_reaches_private_capture_without_inventing_an_answer() {
    let payload = archive_dispatch("Interrupt", false);
    assert_eq!(
        payload,
        serde_json::json!({"hook_event_name":"Interrupt","session_id":"thread","prompt_id":"turn"})
    );
}

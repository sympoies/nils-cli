mod support;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use support::{Fixture, now_epoch};

const POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"

[[rules]]
id = "runtime.pre-edit"
products = ["codex", "claude"]
events = ["PreToolUse"]
matcher = "Write|Edit|NotebookEdit|MultiEdit|apply_patch"
priority = 100
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "decision.allow.v1", reason_code = "pre-edit-allowed" }

[[rules]]
id = "runtime.semantic-conflict"
products = ["codex", "claude"]
events = ["PreToolUse"]
priority = 110
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.semantic-conflict.v1", reason_code = "semantic-conflict" }
"#;

const UNKNOWN_PRODUCT: &str = "retired-provider";

#[test]
fn product_options_reject_unknown_values() {
    let fixture = Fixture::new(POLICY);
    for command in ["dispatch", "setup", "doctor"] {
        let mut args = vec![command, "--product", UNKNOWN_PRODUCT, "--format", "json"];
        if command == "setup" {
            args.push("--dry-run");
        }
        let result = fixture.run(&args, None);
        assert_eq!(result.code, 64, "{command}");
        let error = &result.stdout_json()["error"];
        assert_eq!(error["code"], "parse-error");
        assert!(
            error["message"]
                .as_str()
                .expect("parse message")
                .contains(UNKNOWN_PRODUCT),
            "{error}"
        );
    }
}

#[test]
fn doctor_all_lists_only_supported_products() {
    let fixture = Fixture::new(POLICY);
    let result = fixture.run(&["doctor", "--all", "--format", "json"], None);
    assert_eq!(result.code, 0, "{}", result.stderr_text());
    let report = result.stdout_json();
    let rows = report["data"].as_array().expect("doctor results");
    let products = rows
        .iter()
        .map(|row| row["product"].as_str().expect("product"))
        .collect::<Vec<_>>();
    assert_eq!(products, ["codex", "claude", "hermes"]);
    for row in rows {
        assert!(row.get("dispatch_supported").is_none(), "{row}");
        assert!(row.get("registration_owner").is_none(), "{row}");
    }
}

#[test]
fn validation_names_unknown_policy_products_and_capabilities() {
    let capability = format!("{UNKNOWN_PRODUCT}.policy.v1");
    let policy = codex_policy("enforce", "PreToolUse", BLOCK_CAPABILITY);
    let policies = [
        policy.replace(r#""codex""#, &format!(r#""{UNKNOWN_PRODUCT}""#)),
        policy.replace(
            BLOCK_CAPABILITY,
            &format!(r#"{{ id = "{capability}", group = "block-direct-git-commit" }}"#),
        ),
    ];
    for (policy, name) in policies.iter().zip([UNKNOWN_PRODUCT, &capability]) {
        let result = Fixture::new(policy).run(&["validate", "--format", "json"], None);
        assert_eq!(result.code, 65, "{}", result.stdout_text());
        let error = &result.stdout_json()["error"];
        assert_eq!(error["code"], "policy-invalid");
        assert!(
            error["message"]
                .as_str()
                .expect("diagnostic")
                .contains(name),
            "{error}"
        );
    }
}

#[test]
fn strict_policy_accepts_grouped_matcher_and_inventory_hides_parameters() {
    let fixture = Fixture::new(POLICY);
    let validate = fixture.run(&["validate", "--format", "json"], None);
    assert_eq!(validate.code, 0, "stderr={}", validate.stderr_text());
    let envelope = validate.stdout_json();
    assert_eq!(envelope["schema_version"], "cli.agent-hook.validate.v1");
    assert!(envelope.get("command").is_none());
    assert_eq!(envelope["ok"], true);
    assert_eq!(envelope["data"]["rule_count"], 2);

    let inventory = fixture.run(&["inventory", "--format", "json"], None);
    assert_eq!(inventory.code, 0);
    let text = inventory.stdout_text();
    assert!(text.contains("Write|Edit|NotebookEdit|MultiEdit|apply_patch"));
    assert!(!text.contains("replacement"));
    assert!(!text.contains("handler_id"));
}

#[test]
fn matcher_expression_rejects_regex_constructs() {
    let invalid = POLICY.replace(
        "Write|Edit|NotebookEdit|MultiEdit|apply_patch",
        "^(Write|Edit)$",
    );
    let fixture = Fixture::new(&invalid);
    let output = fixture.run(&["validate", "--format", "json"], None);
    assert_eq!(output.code, 65);
    assert_eq!(
        output.stdout_json()["error"]["code"],
        "matcher-expression-invalid"
    );
}

const HANDLER_POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.09.02.1"

[[rules]]
id = "runtime.test-handler"
products = ["codex", "claude"]
events = ["PreToolUse"]
matcher = "Bash"
priority = 100
mode = "enforce"
failure_posture = "closed"
timeout_posture = "warn"
override_class = "locked"
capability = { id = "runtime-kit.handler.v1", handler_id = "HANDLER_ID" }
"#;

/// `runtime-kit.handler.v1` is an allowlist, not arbitrary execution: a handler
/// ID is admitted only when the compiled map resolves it to one exact
/// runtime-kit-owned basename. Both halves are asserted so widening the
/// allowlist stays a deliberate edit rather than a hole.
#[test]
fn runtime_kit_handler_allowlist_admits_only_compiled_ids() {
    let admitted = HANDLER_POLICY.replace("HANDLER_ID", "block-agent-artifact-routing");
    let fixture = Fixture::new(&admitted);
    let output = fixture.run(&["validate", "--format", "json"], None);
    assert_eq!(output.code, 0, "stderr={}", output.stderr_text());
    assert_eq!(output.stdout_json()["ok"], true);

    let advisory = HANDLER_POLICY.replace("HANDLER_ID", "remote-ssh-advisory");
    let fixture = Fixture::new(&advisory);
    let hooks = fixture.home.join(".codex/hooks");
    fs::create_dir_all(&hooks).expect("trusted fixture hooks");
    let handler = hooks.join("remote-ssh-advisory.py");
    fs::write(
        &handler,
        "#!/bin/sh\nprintf '%s\n' '{\"decision\":\"block\",\"reason\":\"fixture\"}'\n",
    )
    .expect("synthetic handler");
    fs::set_permissions(&handler, fs::Permissions::from_mode(0o700)).expect("handler mode");
    let output = fixture.run(
        &["dispatch", "--product", "codex", "--format", "json"],
        Some(r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"fixture"}}"#),
    );
    assert_eq!(output.code, 1, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["reasons"][0]["code"],
        "remote-ssh-advisory"
    );

    let foreground = HANDLER_POLICY.replace("HANDLER_ID", "foreground-bash-limit");
    let fixture = Fixture::new(&foreground);
    let hooks = fixture.home.join(".codex/hooks");
    fs::create_dir_all(&hooks).expect("trusted fixture hooks");
    let handler = hooks.join("foreground-bash-limit.py");
    fs::write(
        &handler,
        "#!/bin/sh\nprintf '%s\n' '{\"decision\":\"block\",\"reason\":\"fixture\"}'\n",
    )
    .expect("synthetic handler");
    fs::set_permissions(&handler, fs::Permissions::from_mode(0o700)).expect("handler mode");
    let output = fixture.run(
        &["dispatch", "--product", "codex", "--format", "json"],
        Some(r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"fixture"}}"#),
    );
    assert_eq!(output.code, 1, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["reasons"][0]["code"],
        "foreground-bash-limit"
    );

    for id in ["block-privileged-containers", "block-unsafe-tmux-cleanup"] {
        let policy = HANDLER_POLICY.replace("HANDLER_ID", id);
        let fixture = Fixture::new(&policy);
        let hooks = fixture.home.join(".codex/hooks");
        fs::create_dir_all(&hooks).expect("trusted fixture hooks");
        let handler = hooks.join(format!("{id}.py"));
        fs::write(
            &handler,
            "#!/bin/sh\nprintf '%s\n' '{\"decision\":\"block\",\"reason\":\"fixture\"}'\n",
        )
        .expect("synthetic handler");
        fs::set_permissions(&handler, fs::Permissions::from_mode(0o700)).expect("handler mode");
        let output = fixture.run(
            &["dispatch", "--product", "codex", "--format", "json"],
            Some(r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"fixture"}}"#),
        );
        assert_eq!(output.code, 1, "{}", output.stdout_text());
        assert_eq!(output.stdout_json()["data"]["reasons"][0]["code"], id);
    }

    let rejected = HANDLER_POLICY.replace("HANDLER_ID", "block-agent-artifact-routing-typo");
    let fixture = Fixture::new(&rejected);
    let output = fixture.run(
        &["dispatch", "--product", "codex", "--format", "json"],
        Some(
            r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"fixture"}}"#,
        ),
    );
    assert_eq!(output.code, 65);
    assert_eq!(
        output.stdout_json()["error"]["code"],
        "handler-id-unsupported"
    );
}

#[test]
fn sensitive_file_read_handler_dispatches_and_blocks_without_exposing_input() {
    const ID: &str = "block-sensitive-file-reads";
    const REQUEST_MARKER: &str = "fixture-only-request-marker";
    let policy = HANDLER_POLICY.replace("HANDLER_ID", ID);

    for product in ["codex", "claude"] {
        let fixture = Fixture::new(&policy);
        let hooks = fixture.home.join(format!(".{product}/hooks"));
        fs::create_dir_all(&hooks).expect("trusted fixture hooks");
        let handler = hooks.join(format!("{ID}.py"));
        fs::write(
            &handler,
            r#"#!/usr/bin/env python3
import json
import os
import sys

request = json.load(sys.stdin)
assert request["hook_event_name"] == "PreToolUse"
assert request["tool_name"] == "Bash"
assert os.environ["AGENT_RUNTIME_PRODUCT"] in ("codex", "claude")
command = request["tool_input"]["command"]
if command == "fixture-only-request-marker":
    print(command, file=sys.stderr)
    print(json.dumps({"decision": "block", "reason": "synthetic denial"}))
else:
    assert command == "fixture-allow"
"#,
        )
        .expect("synthetic Python handler");
        fs::set_permissions(&handler, fs::Permissions::from_mode(0o700)).expect("handler mode");

        for (command, action, code) in [("fixture-allow", "allow", 0), (REQUEST_MARKER, "block", 1)]
        {
            let request = json!({
                "hook_event_name": "PreToolUse",
                "tool_name": "Bash",
                "cwd": fixture.root,
                "tool_input": {"command": command},
            });
            let output = fixture.run(
                &[
                    "dispatch",
                    "--product",
                    product,
                    "--format",
                    "json",
                    "--trace",
                ],
                Some(&request.to_string()),
            );
            assert!(!output.stdout_text().contains(REQUEST_MARKER));
            assert!(!output.stderr_text().contains(REQUEST_MARKER));
            assert_eq!(output.code, code, "{product}: {}", output.stdout_text());
            let decision = output.stdout_json();
            assert_eq!(decision["data"]["action"], action);
            assert_eq!(decision["data"]["reasons"][0]["code"], ID);
        }

        let trace = fs::read_to_string(fixture.state_home.join("agent-hook/trace.jsonl"))
            .expect("dispatch trace");
        assert!(trace.contains(r#""action":"block""#));
        assert!(!trace.contains(REQUEST_MARKER));
        let spool = nils_common::observation::spool_root(&fixture.session_state);
        let logs = fs::read_dir(spool).expect("dispatch observation spool");
        let mut recorded_block = false;
        for path in logs.map(|entry| entry.expect("spool entry").path()) {
            if path.extension() == Some(OsStr::new("jsonl")) {
                let log = fs::read_to_string(path).expect("observation log");
                assert!(!log.contains(REQUEST_MARKER));
                recorded_block |= log.contains(r#""disposition":"block""#);
            }
        }
        assert!(recorded_block, "the dispatch block was logged");
    }
}

#[test]
fn session_start_source_is_the_exact_matcher_for_codex_and_claude() {
    let policy = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"

[[rules]]
id = "runtime.session-start"
products = ["codex", "claude"]
events = ["SessionStart"]
matcher = "startup|resume|clear"
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "decision.allow.v1", reason_code = "session-start-known" }
"#;
    let fixture = Fixture::new(policy);
    for product in ["codex", "claude"] {
        let known = fixture.run(
            &["dispatch", "--product", product, "--format", "json"],
            Some(r#"{"hook_event_name":"SessionStart","source":"resume"}"#),
        );
        assert_eq!(known.code, 0, "stderr={}", known.stderr_text());
        assert_eq!(
            known.stdout_json()["data"]["reasons"][0]["code"],
            "session-start-known"
        );

        let unknown = fixture.run(
            &["dispatch", "--product", product, "--format", "json"],
            Some(r#"{"hook_event_name":"SessionStart","source":"future-source"}"#),
        );
        assert_eq!(unknown.code, 0, "stderr={}", unknown.stderr_text());
        assert_eq!(unknown.stdout_json()["data"]["reasons"], json!([]));
    }
}

#[test]
fn forged_payload_conflict_is_ignored_but_registry_conflict_blocks() {
    let fixture = Fixture::new(POLICY);
    let payload = json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Write",
        "cwd": fixture.root,
        "tool_input": {"path": fixture.root.join("target.txt")},
        "semantic_conflict": "definite"
    })
    .to_string();
    let forged = fixture.run(
        &["dispatch", "--product", "codex", "--format", "json"],
        Some(&payload),
    );
    assert_eq!(forged.code, 0, "stderr={}", forged.stderr_text());
    assert_eq!(forged.stdout_json()["data"]["action"], "warn");

    let coordination = fixture.session_state.join("coordination");
    fs::create_dir_all(&coordination).expect("coordination dir");
    fs::set_permissions(&coordination, fs::Permissions::from_mode(0o700))
        .expect("coordination mode");
    let now = now_epoch();
    let registry_path = coordination.join("registry.json");
    for (session, incarnation) in [("current", "inc-current"), ("peer", "inc-peer")] {
        let heartbeat = fixture
            .session_state
            .join("sessions")
            .join(session)
            .join("coordination/heartbeat");
        fs::create_dir_all(heartbeat.parent().expect("heartbeat parent"))
            .expect("heartbeat directory");
        fs::write(&heartbeat, format!("{incarnation}:{now}\n")).expect("heartbeat");
        Fixture::set_private(&heartbeat);
    }

    for (current_mode, peer_mode, expected_code, expected_action) in [
        ("advisory", "enforce", 0, "warn"),
        ("enforce", "advisory", 1, "block"),
        ("off", "enforce", 0, "allow"),
        ("enforce", "off", 0, "allow"),
    ] {
        let registry = json!({
            "schema_version": "agent-session.coordination-registry.v1",
            "fingerprint_epoch": 1,
            "fingerprint_key": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "brokers": {
                "current": {"session_id":"current","incarnation":"inc-current","state":"ready","heartbeat_epoch":now,"coordination_mode":current_mode},
                "peer": {"session_id":"peer","incarnation":"inc-peer","state":"ready","heartbeat_epoch":now,"coordination_mode":peer_mode}
            },
            "claims": [
                {"schema_version":"agent-session.work-context.v1","session_id":"current","session_incarnation":"inc-current","state":"active","worktrees":["hmac-sha256:1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],"repositories":["owner/repo"],"provider_refs":[],"scopes":[],"expires_at_epoch":now+300},
                {"schema_version":"agent-session.work-context.v1","session_id":"peer","session_incarnation":"inc-peer","state":"active","worktrees":["hmac-sha256:1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],"repositories":["owner/repo"],"provider_refs":[],"scopes":[],"expires_at_epoch":now+300}
            ]
        });
        fs::write(
            &registry_path,
            serde_json::to_vec(&registry).expect("registry JSON"),
        )
        .expect("registry");
        Fixture::set_private(&registry_path);
        if current_mode == "advisory" {
            let absent = dispatch_managed(&fixture, &payload, "advisory");
            assert_eq!(
                absent.code, 1,
                "an environment-only advisory mode must not downgrade without a durable record"
            );
            assert_eq!(absent.stdout_json()["data"]["action"], "block");

            write_session_record(&fixture, "current", "inc-current", "enforce");
            let mismatched = dispatch_managed(&fixture, &payload, "advisory");
            assert_eq!(
                mismatched.code, 1,
                "a broker/session/environment mode mismatch must fail closed"
            );
            assert_eq!(mismatched.stdout_json()["data"]["action"], "block");
        }
        write_session_record(&fixture, "current", "inc-current", current_mode);

        let backed = dispatch_managed(&fixture, &payload, current_mode);
        assert_eq!(
            backed.code,
            expected_code,
            "current={current_mode} peer={peer_mode} stderr={}",
            backed.stderr_text()
        );
        assert_eq!(
            backed.stdout_json()["data"]["action"],
            expected_action,
            "current={current_mode} peer={peer_mode}"
        );
        if current_mode == "advisory" {
            // A downgraded real conflict is a fired warning, so providers see
            // its code even though it carries no text (sympoies/nils-cli#1878).
            for product in ["codex", "claude"] {
                let rendered = run_managed_as(
                    &payload,
                    managed_options(&fixture)
                        .with_env("AGENT_SESSION_COORDINATION_MODE", current_mode),
                    product,
                    "provider",
                );
                assert_eq!(rendered.code, 0, "stderr={}", rendered.stderr_text());
                assert_eq!(
                    rendered.stdout_json(),
                    json!({
                        "hookSpecificOutput": {
                            "hookEventName": "PreToolUse",
                            "additionalContext": "semantic-conflict",
                        }
                    }),
                    "{product} advisory conflict warning"
                );
            }
        }

        if matches!(current_mode, "advisory" | "off") {
            let missing = dispatch_managed_without_hint(&fixture, &payload);
            assert_eq!(
                missing.code, expected_code,
                "a truly missing hint must preserve durable mode current={current_mode}"
            );
            assert_eq!(
                missing.stdout_json()["data"]["action"],
                expected_action,
                "missing hint current={current_mode}"
            );

            for invalid_hint in ["unsupported", "advisory "] {
                let invalid = dispatch_managed(&fixture, &payload, invalid_hint);
                assert_eq!(
                    invalid.code, 1,
                    "present invalid Unicode hint must fail closed current={current_mode} hint={invalid_hint:?}"
                );
                assert_eq!(
                    invalid.stdout_json()["data"]["action"],
                    "block",
                    "present invalid Unicode hint current={current_mode} hint={invalid_hint:?}"
                );
            }

            let invalid = dispatch_managed_with_non_unicode_hint(&fixture, &payload);
            assert_eq!(
                invalid.code, 1,
                "present non-Unicode hint must fail closed current={current_mode}"
            );
            assert_eq!(
                invalid.stdout_json()["data"]["action"],
                "block",
                "present non-Unicode hint current={current_mode}"
            );
        }
    }
}

/// Provider context carries rule text, never the configured rule list: an
/// allow-only dispatch and a textless warning both render the neutral `{}`,
/// while service JSON keeps the warning visible (sympoies/nils-cli#1878).
#[test]
fn provider_context_never_lists_allow_reason_codes() {
    let allow_rules = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"

[[rules]]
id = "runtime.first-allow"
products = ["codex", "claude"]
events = ["PreToolUse", "UserPromptSubmit"]
priority = 100
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "decision.allow.v1", reason_code = "first-allow" }

[[rules]]
id = "runtime.second-allow"
products = ["codex", "claude"]
events = ["PreToolUse", "UserPromptSubmit"]
priority = 120
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "decision.allow.v1", reason_code = "second-allow" }
"#;
    let with_conflict = format!(
        r#"{allow_rules}
[[rules]]
id = "runtime.semantic-conflict"
products = ["codex", "claude"]
events = ["PreToolUse"]
priority = 110
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = {{ id = "agent-session.semantic-conflict.v1", reason_code = "semantic-conflict" }}
"#
    );
    let allow_only = Fixture::new(allow_rules);
    let warned = Fixture::new(&with_conflict);
    let bash = json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "cwd": warned.root,
        "tool_input": {"command": "true"}
    })
    .to_string();
    let prompt = r#"{"hook_event_name":"UserPromptSubmit","prompt":"hello"}"#;

    for product in ["codex", "claude"] {
        for payload in [bash.as_str(), prompt] {
            let quiet = allow_only.run(
                &["dispatch", "--product", product, "--format", "provider"],
                Some(payload),
            );
            assert_eq!(quiet.code, 0, "stderr={}", quiet.stderr_text());
            assert_eq!(quiet.stdout_json(), json!({}), "{product} {payload}");
        }

        let decision = warned.run(
            &["dispatch", "--product", product, "--format", "json"],
            Some(&bash),
        );
        assert_eq!(decision.code, 0, "stderr={}", decision.stderr_text());
        assert_eq!(decision.stdout_json()["data"]["action"], "warn");

        let rendered = warned.run(
            &["dispatch", "--product", product, "--format", "provider"],
            Some(&bash),
        );
        assert_eq!(rendered.code, 0, "stderr={}", rendered.stderr_text());
        assert_eq!(
            rendered.stdout_json(),
            json!({}),
            "{product} textless warning must not inject reason codes"
        );
    }
}

#[test]
fn invalid_runtime_mode_hint_never_tolerates_coordination_store_failure() {
    let fixture = Fixture::new(POLICY);
    let coordination = fixture.session_state.join("coordination");
    fs::create_dir_all(&coordination).expect("coordination directory");
    let registry = coordination.join("registry.json");
    fs::write(&registry, b"{").expect("malformed registry");
    Fixture::set_private(&registry);
    let payload = json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Write",
        "cwd": fixture.root,
        "tool_input": {"path": fixture.root.join("target.txt")}
    })
    .to_string();

    for (mode, expected_action) in [("advisory", "warn"), ("off", "allow")] {
        write_session_record(&fixture, "current", "inc-current", mode);

        for trusted in [
            dispatch_managed_without_hint(&fixture, &payload),
            dispatch_managed(&fixture, &payload, mode),
        ] {
            assert_eq!(
                trusted.code, 0,
                "missing and exact hints must preserve trusted durable mode={mode}"
            );
            assert_eq!(
                trusted.stdout_json()["data"]["action"],
                expected_action,
                "trusted durable mode={mode}"
            );
        }

        for invalid_hint in ["unsupported", "off\n"] {
            let invalid = dispatch_managed(&fixture, &payload, invalid_hint);
            assert_eq!(
                invalid.code, 65,
                "invalid Unicode hint must not tolerate malformed coordination state mode={mode} hint={invalid_hint:?}"
            );
            assert_eq!(
                invalid.stdout_json()["error"]["code"],
                "coordination-invalid"
            );
        }

        let invalid = dispatch_managed_with_non_unicode_hint(&fixture, &payload);
        assert_eq!(
            invalid.code, 65,
            "non-Unicode hint must not tolerate malformed coordination state mode={mode}"
        );
        assert_eq!(
            invalid.stdout_json()["error"]["code"],
            "coordination-invalid"
        );
    }
}

fn dispatch_managed(
    fixture: &Fixture,
    payload: &str,
    mode: &str,
) -> nils_test_support::cmd::CmdOutput {
    run_managed(
        payload,
        managed_options(fixture).with_env("AGENT_SESSION_COORDINATION_MODE", mode),
    )
}

fn dispatch_managed_without_hint(
    fixture: &Fixture,
    payload: &str,
) -> nils_test_support::cmd::CmdOutput {
    run_managed(
        payload,
        managed_options(fixture).with_env_remove("AGENT_SESSION_COORDINATION_MODE"),
    )
}

fn dispatch_managed_with_non_unicode_hint(
    fixture: &Fixture,
    payload: &str,
) -> nils_test_support::cmd::CmdOutput {
    run_managed(
        payload,
        managed_options(fixture).with_env_os(
            OsStr::new("AGENT_SESSION_COORDINATION_MODE"),
            OsStr::from_bytes(b"advisory\xff"),
        ),
    )
}

fn managed_options(fixture: &Fixture) -> nils_test_support::cmd::CmdOptions {
    nils_test_support::cmd::CmdOptions::new()
        .with_cwd(&fixture.root)
        .with_env("HOME", fixture.home.to_str().expect("home"))
        .with_env(
            "XDG_CONFIG_HOME",
            fixture.config_home.to_str().expect("config"),
        )
        .with_env(
            "XDG_STATE_HOME",
            fixture.state_home.to_str().expect("state"),
        )
        .with_env(
            "AGENT_SESSION_STATE_DIR",
            fixture.session_state.to_str().expect("session"),
        )
        .with_env("AGENT_SESSION_ID", "current")
        .with_env("AGENT_SESSION_RUNTIME_ID", "inc-current")
}

fn run_managed(
    payload: &str,
    options: nils_test_support::cmd::CmdOptions,
) -> nils_test_support::cmd::CmdOutput {
    run_managed_as(payload, options, "codex", "json")
}

fn run_managed_as(
    payload: &str,
    options: nils_test_support::cmd::CmdOptions,
    product: &str,
    format: &str,
) -> nils_test_support::cmd::CmdOutput {
    let options = options.with_stdin_str(payload);
    nils_test_support::cmd::run_resolved(
        "agent-hook",
        &["dispatch", "--product", product, "--format", format],
        &options,
    )
}

fn write_session_record(fixture: &Fixture, session: &str, incarnation: &str, mode: &str) {
    let directory = fixture.session_state.join("sessions").join(session);
    fs::create_dir_all(&directory).expect("session directory");
    let path = directory.join("session.json");
    fs::write(
        &path,
        serde_json::to_vec(&json!({
            "schema_version": "agent-session.session.v1",
            "id": session,
            "coordination_mode": mode,
            "runtime": {"launch_id": incarnation}
        }))
        .expect("session JSON"),
    )
    .expect("session record");
    Fixture::set_private(&path);
}

#[test]
fn cli_help_version_and_completion_surface_are_complete() {
    let fixture = Fixture::new(POLICY);
    let help = fixture.run(&["--help"], None);
    assert_eq!(help.code, 0, "stderr={}", help.stderr_text());
    let help_text = help.stdout_text();
    for required in [
        "dispatch",
        "validate",
        "inventory",
        "doctor",
        "setup",
        "recovery",
        "finish-line",
        "workspace-lease",
        "workspace-recovery",
        "completion",
        "-V, --version",
    ] {
        assert!(
            help_text.contains(required),
            "missing {required}: {help_text}"
        );
    }

    let version = fixture.run(&["--version"], None);
    assert_eq!(version.code, 0, "stderr={}", version.stderr_text());
    assert!(version.stdout_text().starts_with("agent-hook "));

    let finish_line_help = fixture.run(&["finish-line", "--help"], None);
    assert_eq!(
        finish_line_help.code,
        0,
        "stderr={}",
        finish_line_help.stderr_text()
    );
    let finish_line_help_text = finish_line_help.stdout_text();
    assert!(finish_line_help_text.contains("Probe or supervise one foreground DSH Bash command"));
    assert!(finish_line_help_text.contains("classify exact validation targets"));
    for required in [
        "open", "begin", "run", "register", "admit", "observe", "verdict", "stop", "status",
    ] {
        assert!(
            finish_line_help_text.contains(required),
            "finish-line help missing {required}: {finish_line_help_text}"
        );
    }
    for removed in ["complete", "waive", "approve", "revoke"] {
        assert!(
            !finish_line_help_text.contains(removed),
            "finish-line help retains removed {removed}: {finish_line_help_text}"
        );
    }
    assert!(
        !finish_line_help_text.contains("quiesce"),
        "internal quiesce leaked into public finish-line help: {finish_line_help_text}"
    );
    assert!(
        !finish_line_help_text.contains("release"),
        "internal release leaked into public finish-line help: {finish_line_help_text}"
    );
    let begin_help = fixture.run(&["finish-line", "begin", "--help"], None);
    assert_eq!(begin_help.code, 0, "stderr={}", begin_help.stderr_text());
    assert!(begin_help.stdout_text().contains("[default: json]"));
    assert!(!begin_help.stdout_text().contains("text output (default)"));
    let run_help = fixture.run(&["finish-line", "run", "--help"], None);
    assert_eq!(run_help.code, 0, "stderr={}", run_help.stderr_text());
    assert!(run_help.stdout_text().contains("[default: json]"));
    assert!(!run_help.stdout_text().contains("text output (default)"));

    let workspace_help = fixture.run(&["workspace-lease", "--help"], None);
    assert_eq!(
        workspace_help.code,
        0,
        "stderr={}",
        workspace_help.stderr_text()
    );
    let workspace_help_text = workspace_help.stdout_text();
    for required in ["bind", "begin", "complete", "renew", "release"] {
        assert!(
            workspace_help_text.contains(required),
            "workspace-lease help missing {required}: {workspace_help_text}"
        );
    }
    let workspace_bind_help = fixture.run(&["workspace-lease", "bind", "--help"], None);
    assert_eq!(workspace_bind_help.code, 0);
    assert!(
        workspace_bind_help
            .stdout_text()
            .contains("[default: json]")
    );

    let recovery_help = fixture.run(&["workspace-recovery", "--help"], None);
    assert_eq!(
        recovery_help.code,
        0,
        "stderr={}",
        recovery_help.stderr_text()
    );
    let recovery_help_text = recovery_help.stdout_text();
    for required in ["inspect", "verify-handoff"] {
        assert!(
            recovery_help_text.contains(required),
            "workspace-recovery help missing {required}: {recovery_help_text}"
        );
    }
    let recovery_inspect_help = fixture.run(&["workspace-recovery", "inspect", "--help"], None);
    assert_eq!(recovery_inspect_help.code, 0);
    assert!(
        recovery_inspect_help
            .stdout_text()
            .contains("[default: json]")
    );

    for shell in ["bash", "zsh"] {
        let completion = fixture.run(&["completion", shell], None);
        assert_eq!(completion.code, 0, "shell={shell}");
        let script = completion.stdout_text();
        assert!(
            !script.contains("quiesce"),
            "internal quiesce leaked anywhere in public completion; shell={shell}"
        );
        assert!(script.contains("dispatch"), "shell={shell}");
        assert!(script.contains("workspace-lease"), "shell={shell}");
        assert!(script.contains("workspace-recovery"), "shell={shell}");
        assert!(script.contains("verify-handoff"), "shell={shell}");
        assert!(script.contains("renew"), "shell={shell}");
        assert!(script.contains("--expected-plan-digest"), "shell={shell}");
        let (scope_start, scope_end) = if shell == "bash" {
            (
                "        agent__hook__finish__line)\n",
                "        agent__hook__finish__line__begin)\n",
            )
        } else {
            (
                "_agent-hook__subcmd__finish-line_commands() {\n",
                "_agent-hook__subcmd__finish-line__subcmd__begin_commands() {\n",
            )
        };
        let start = script
            .find(scope_start)
            .expect("finish-line completion start");
        let relative_end = script[start + scope_start.len()..]
            .find(scope_end)
            .expect("finish-line completion end");
        let finish_line_scope = &script[start..start + scope_start.len() + relative_end];
        for required in [
            "open", "begin", "run", "register", "admit", "observe", "verdict", "stop", "status",
        ] {
            assert!(
                finish_line_scope.contains(required),
                "missing {required}; shell={shell}"
            );
        }
        for removed in ["complete", "waive", "approve", "revoke"] {
            assert!(
                !finish_line_scope.contains(removed),
                "retains removed {removed}; shell={shell}"
            );
        }
        assert!(
            !finish_line_scope.contains("quiesce"),
            "internal quiesce leaked into public completion; shell={shell}"
        );
        assert!(
            !finish_line_scope.contains("release"),
            "internal release leaked into public completion; shell={shell}"
        );
        if shell == "zsh" {
            assert!(
                finish_line_scope.contains("foreground DSH Bash command"),
                "finish-line run description drifted; shell={shell}"
            );
        }
        assert!(!finish_line_scope.contains("text output (default)"));
    }
}

#[test]
fn finish_line_public_docs_freeze_the_same_acceptance_rpc_surface() {
    let contract = include_str!("../docs/specs/agent-hook-v1.md");
    let acceptance = include_str!("../docs/specs/finish-line-acceptance-v1.md");
    let public_surface = "The public CLI surface is exactly `open`, `begin`, `run`, `register`, `admit`,\n`observe`, `verdict`, `stop`, and `status`.";
    assert!(
        contract.contains(public_surface),
        "normative public finish-line inventory drifted"
    );
    for command in ["register", "admit", "observe", "verdict"] {
        let request_schema = format!("`agent-hook.finish-line.{command}.v1`");
        let result_schema = format!("`agent-hook.finish-line.{command}-result.v1`");
        assert!(
            acceptance.contains(&request_schema),
            "missing documented request schema {request_schema}"
        );
        assert!(
            acceptance.contains(&result_schema)
                || acceptance.contains("`agent-hook.finish-line.<command>-result.v1`"),
            "missing documented result schema {result_schema}"
        );
    }
    for hidden in ["Hidden `quiesce`", "`release`"] {
        assert!(
            contract.contains(hidden),
            "missing hidden RPC boundary {hidden}"
        );
    }
}

const BLOCK_CAPABILITY: &str = r#"{ id = "decision.block.v1", reason_code = "codex-permission-denied", message = "denied by policy" }"#;
const RULE_ID: &str = "codex.tool";

fn add_override(fixture: &Fixture, rule_id: &str, mode: &str) {
    let mut config = fs::read_to_string(&fixture.config).expect("config");
    config.push_str(&format!("\n[overrides.\"{rule_id}\"]\nmode = \"{mode}\"\n"));
    fs::write(&fixture.config, config).expect("config with override");
    Fixture::set_private(&fixture.config);
}

fn codex_policy(mode: &str, event: &str, capability: &str) -> String {
    format!(
        r#"schema_version = "agent-hook.policy.v1"
bundle_id = "codex-advise"
version = "2026.09.06.1"

[[rules]]
id = "{RULE_ID}"
products = ["codex"]
events = ["{event}"]
priority = 10
mode = "{mode}"
failure_posture = "closed"
override_class = "downgrade-only"
capability = {capability}
"#
    )
}

#[test]
fn advise_is_rejected_where_the_bound_event_cannot_render_context() {
    // Codex PermissionRequest supports block but not context, so an advise
    // projection there would be a silent allow.
    let declared = Fixture::new(&codex_policy(
        "advise",
        "PermissionRequest",
        BLOCK_CAPABILITY,
    ));
    let output = declared.run(&["validate", "--format", "json"], None);
    assert_eq!(output.code, 65, "stdout={}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["error"]["code"],
        "rule-override-advise-unsupported"
    );

    let overridden = Fixture::new(&codex_policy(
        "enforce",
        "PermissionRequest",
        BLOCK_CAPABILITY,
    ));
    add_override(&overridden, RULE_ID, "advise");
    let output = overridden.run(&["validate", "--format", "json"], None);
    assert_eq!(output.code, 65, "stdout={}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["error"]["code"],
        "rule-override-advise-unsupported"
    );

    let inventory = Fixture::new(&codex_policy(
        "enforce",
        "PermissionRequest",
        BLOCK_CAPABILITY,
    ));
    let output = inventory.run(&["inventory", "--format", "json"], None);
    assert_eq!(output.code, 0);
    let rule = output.stdout_json()["data"]["rules"][0].clone();
    assert_eq!(rule.get("tier"), Some(&Value::Null));
    assert_eq!(rule.get("enforcement_default"), Some(&Value::Null));
}

#[test]
fn advise_only_marks_projected_blocks_as_downgrades() {
    for (capability, action, code, enforcement) in [
        (
            BLOCK_CAPABILITY,
            "context",
            "codex-permission-denied",
            Some("advise"),
        ),
        (
            r#"{ id = "decision.allow.v1", reason_code = "allowed" }"#,
            "allow",
            "allowed",
            None,
        ),
        (
            r#"{ id = "decision.context.v1", reason_code = "hint", text = "check files" }"#,
            "context",
            "hint",
            Some("context"),
        ),
    ] {
        let fixture = Fixture::new(&codex_policy("enforce", "PreToolUse", capability));
        add_override(&fixture, RULE_ID, "advise");
        let input = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": "git status"}
        });
        let output = fixture.run(
            &["dispatch", "--product", "codex", "--format", "json"],
            Some(&input.to_string()),
        );
        assert_eq!(output.code, 0, "{}", output.stdout_text());
        let data = &output.stdout_json()["data"];
        assert_eq!(data["action"], action);
        assert_eq!(data["reasons"][0]["code"], code);
        assert_eq!(data.get("enforcement").and_then(Value::as_str), enforcement);
        if enforcement == Some("advise") {
            let source = format!("{} [overrides.{RULE_ID}]", fixture.config.display());
            assert_eq!(data["reasons"][0]["disposition"], "context");
            assert_eq!(data["downgraded_by"], source);
            assert!(
                data["context"]
                    .as_str()
                    .expect("remediation")
                    .ends_with(&format!("downgraded to advise by {source}"))
            );
        } else {
            assert!(data.get("downgraded_by").is_none());
            assert!(
                !data["context"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("downgraded to advise")
            );
        }
    }
}

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::cli::{fake_tmux, run, tmux_calls};

const CLAUDE: &str = include_str!("../fixtures/context-usage/claude.jsonl");
const CODEX: &str = include_str!("../fixtures/context-usage/codex.jsonl");

fn record(root: &Path, agent: &str) -> Value {
    json!({
        "schema_version":"agent-session.session.v1","id":"managed","agent":agent,
        "mode":"interactive","cwd":"/workspace/project","tmux_session":"fixture",
        "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z",
        "runtime":{"kind":"tmux","tmux_session":"fixture","generation":2,
            "started_at":"2026-01-01T00:00:00Z","launch_id":"runtime",
            "agent_profile":"fixture","agent_profile_provider_config_dir":root.join("private-canary")},
        "provider_resume":{"provider":agent,"session_id":"provider-session",
            "captured_at":"2026-01-01T00:00:00Z","capture_method":"fixture","resume_args":[]}
    })
}

fn write(root: &Path, name: &str, data: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn check(root: &Path, expected: Value, text: &str) {
    let path = root.join("sessions/managed/session.json");
    let entries = || fs::read_dir(path.parent().unwrap()).unwrap().count();
    let initial_count = entries();
    let before = fs::read(&path).unwrap();
    let (tmux, log) = fake_tmux(root);
    let calls = tmux_calls(&log);
    let env = [
        ("AGENT_SESSION_TMUX_BIN", tmux.to_str().unwrap()),
        ("AGENT_SESSION_FAKE_TMUX_LOG", log.to_str().unwrap()),
        ("AGENT_SESSION_FAKE_TMUX_HAS_SESSION", "0"),
    ];
    let args = [
        "--state-dir",
        ".",
        "context-usage",
        "man",
        "--format",
        "json",
    ];
    let output = run(root, &args, &env);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json(),
        json!({
            "schema_version":"cli.agent-session.context-usage.v1","ok":true,"data":expected
        })
    );
    assert_eq!(output.stderr_text(), "");
    let plain = run(root, &args[..4], &env);
    assert_eq!(plain.code, 0);
    assert_eq!(plain.stdout_text(), format!("{text}\n"));
    assert_eq!(tmux_calls(&log), calls);
    assert_eq!(entries(), initial_count);
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn projection_matches_command_across_compaction_and_the_first_complete_line() {
    for (agent, fixture, source) in [
        (
            "claude",
            CLAUDE,
            "private-canary/projects/project/provider-session.jsonl",
        ),
        ("codex", CODEX, "private-canary/sessions/rollout.jsonl"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut session = record(root, agent);
        if agent == "claude" {
            session["agent_args"] = json!([
                "--settings",
                r#"{"env":{"CLAUDE_CODE_MAX_CONTEXT_TOKENS":"131072"}}"#
            ]);
        }
        write(root, "sessions/managed/session.json", session.to_string());
        let boundary = fixture
            .find(r#"{"type": "system""#)
            .or_else(|| fixture.find(r#"{"type": "compacted""#))
            .unwrap();
        for (rows, count) in [
            (&fixture[..boundary], Some(130)),
            (fixture.trim_end(), None),
            (fixture, Some(17)),
        ] {
            write(root, source, rows);
            let view = run(
                root,
                &["--state-dir", ".", "command", "managed", "--format", "json"],
                &[("AGENT_SESSION_TMUX_BIN", "false")],
            );
            assert_eq!(view.code, 0, "{}", view.stdout_text());
            let mut expected = json!({"id":"managed"});
            if let Some(usage) = view.stdout_json()["data"].get("context_usage") {
                assert_eq!(usage["used_tokens"], json!(count));
                if agent == "claude" {
                    assert_eq!(usage["window_tokens"], 131072);
                }
                expected["context_usage"] = usage.clone();
            } else {
                assert_eq!(count, None);
            }
            check(
                root,
                expected,
                &count.map_or("unavailable".into(), |n| n.to_string()),
            );
        }
    }
}

#[test]
fn stopped_codex_does_not_recover_history_until_command_records_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut session = record(root, "codex");
    session["provider_resume"] = Value::Null;
    write(root, "sessions/managed/session.json", session.to_string());
    write(root, "private-canary/sessions/rollout.jsonl", CODEX);
    check(root, json!({"id":"managed"}), "unavailable");
    let view = run(
        root,
        &["--state-dir", ".", "command", "managed", "--format", "json"],
        &[("AGENT_SESSION_TMUX_BIN", "false")],
    );
    let usage = view.stdout_json()["data"]["context_usage"].clone();
    assert_eq!(usage["used_tokens"], 17);
    check(root, json!({"id":"managed","context_usage":usage}), "17");
}

#[test]
fn partial_usage_is_distinct_from_unavailable_or_ambiguous_history() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "sessions/managed/session.json",
        record(root, "claude").to_string(),
    );
    let source = "private-canary/projects/project/provider-session.jsonl";
    let row = json!({
        "type":"assistant", "sessionId":"provider-session", "cwd":"/workspace/project",
        "message":{"usage":{}, "content":"private-canary"}
    });
    write(root, source, format!("{row}\n"));
    check(
        root,
        json!({"id":"managed", "context_usage":{
            "used_tokens":null, "window_tokens":null, "source":"claude-transcript",
            "observed_at":null, "model":null
        }}),
        "unavailable",
    );

    write(
        root,
        source,
        format!("{CLAUDE}{}\n", "x".repeat(256 * 1024)),
    );
    check(root, json!({"id":"managed"}), "unavailable");
    write(root, source, CLAUDE);
    write(
        root,
        "private-canary/projects/other/provider-session.jsonl",
        CLAUDE,
    );
    check(root, json!({"id":"managed"}), "unavailable");
}

#[test]
fn only_bound_snapshots_report_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "sessions/managed/session.json",
        record(root, "agy").to_string(),
    );
    for conversation in ["foreign", "provider-session"] {
        let snapshot = json!({
            "conversation":conversation,"used":0,"size":1024,"observed_at":"2026-01-01T00:00:00Z"
        });
        write(
            root,
            "sessions/managed/agy-usage.json",
            snapshot.to_string(),
        );
        if conversation == "foreign" {
            check(root, json!({"id":"managed"}), "unavailable");
        } else {
            check(
                root,
                json!({"id":"managed","context_usage":{"used_tokens":0,"window_tokens":1024,
                "source":"agy-usage-update","observed_at":"2026-01-01T00:00:00Z","model":null}}),
                "0",
            );
        }
    }
}

#[test]
fn lookup_preserves_typed_errors_without_echoing_private_data() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "sessions/managed/session.json",
        record(root, "claude").to_string(),
    );
    write(
        root,
        "sessions/managed-other/session.json",
        "private-canary",
    );
    symlink(root.join("sessions/managed"), root.join("sessions/alias")).unwrap();
    fs::create_dir(root.join("sessions/escaped")).unwrap();
    symlink(
        root.join("sessions/managed/session.json"),
        root.join("sessions/escaped/session.json"),
    )
    .unwrap();
    for (id, exit, code) in [
        ("", 64, "parse-error"),
        ("../private-canary", 64, "invalid-session-id"),
        ("man", 64, "ambiguous-session-id"),
        ("missing", 1, "session-not-found"),
        ("managed-other", 65, "session-json-invalid"),
        ("alias", 65, "session-record-mismatch"),
        ("escaped", 64, "session-path-escaped"),
    ] {
        let mut args = vec!["--state-dir", ".", "context-usage", "--format", "json"];
        if !id.is_empty() {
            args.push(id);
        }
        let out = run(root, &args, &[]);
        assert_eq!(out.code, exit, "{id}");
        let envelope = out.stdout_json();
        assert_eq!(
            envelope["schema_version"],
            "cli.agent-session.context-usage.v1"
        );
        assert_eq!(envelope["error"]["code"], code);
        assert!(envelope["error"].get("details").is_none());
        assert!(!out.stdout_text().contains(root.to_str().unwrap()));
        assert!(!out.stdout_text().contains("private-canary"));
    }
    let exact = run(root, &["--state-dir", ".", "context-usage", "managed"], &[]);
    assert_eq!(exact.stdout_text(), "unavailable\n");
}

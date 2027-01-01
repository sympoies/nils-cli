//! Regression tests for restoring interrupted turns (`stop_reason: cancelled`)
//! during archive import and reconcile for Claude and Codex transcripts.

use std::fs;
use std::path::PathBuf;

use agent_memory::transcript_import::{Harness, ImportOptions, LastTurn, Owner, Source, import};
use agent_memory::{Archive, ArchiveConfig, Cls, Outcome, Row, SessionContext, capture};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tempfile::TempDir;

/// The archive directory is a subdirectory of the TempDir: the spool directory
/// is a sibling of the archive directory (`OsString::push` concatenates
/// `.spool` without a separator), so a bare TempDir archive directory would
/// leave `<tempdir>.spool` beside it when the TempDir is dropped.
fn archive_dir(dir: &TempDir) -> PathBuf {
    dir.path().join("archive")
}

fn owner() -> Owner {
    Owner {
        role: "builder".into(),
        session_id: "sess-1".into(),
        host: "host-a".into(),
        account: Some("acct-1".into()),
        last_turn: LastTurn::IfEnded,
    }
}

fn import_options(dir: &TempDir, capture_kind: &'static str) -> ImportOptions {
    ImportOptions {
        config: ArchiveConfig::resolve(
            &|_| None,
            Some("[archive]\nroles = [\"builder\"]"),
            archive_dir(dir),
        ),
        host: "host-a".into(),
        since: None,
        dry_run: false,
        notice: |_| None,
        owners: Default::default(),
        capture: capture_kind,
        batch: None,
        session: None,
        unchanged: None,
        repeated_text: false,
        held_texts: None,
    }
}

fn read_archive_rows(dir: &TempDir) -> Vec<Row> {
    let path = archive_dir(dir).join("builder/2026-12.host-a.jsonl");
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Row>(line).unwrap())
        .collect()
}

fn json_lines(lines: &[Value]) -> String {
    lines
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

const INTERRUPT: &str = "[Request interrupted by user]";
const TOOL_INTERRUPT: &str = "[Request interrupted by user for tool use]";

#[test]
fn new_marker_id_preserves_completed_turn_without_id() {
    let mut results = Vec::new();
    for marker in [INTERRUPT, TOOL_INTERRUPT] {
        let transcripts = TempDir::new().unwrap();
        let file = transcripts.path().join("session.jsonl");
        let lines = [
            json!({
                "type": "user", "uuid": "input", "sessionId": "session",
                "timestamp": "2026-12-10T10:00:00Z",
                "message": {"role": "user", "content": "question"}
            }),
            json!({
                "type": "assistant", "uuid": "reply", "parentUuid": "input",
                "sessionId": "session", "session_id": "session", "timestamp": "2026-12-10T10:00:01Z",
                "message": {"role": "assistant", "stop_reason": "end_turn",
                            "content": [{"type": "text", "text": "answer"}]}
            }),
            json!({
                "type": "user", "uuid": "stop", "parentUuid": "reply",
                "sessionId": "session", "promptId": "new", "timestamp": "2026-12-10T10:00:02Z",
                "message": {"role": "user", "content": marker}
            }),
        ];
        fs::write(&file, json_lines(&lines)).unwrap();
        let sources = [Source {
            harness: Harness::Claude,
            owner: Some(owner()),
            conversation: "session".into(),
            files: vec![file],
        }];
        for kind in ["import", "reconcile"] {
            let dir = TempDir::new().unwrap();
            let options = import_options(&dir, kind);
            let path = archive_dir(&dir).join("builder/2026-12.host-a.jsonl");
            assert_eq!(import(&sources, &options).unwrap().total_written(), 2);
            let before = fs::read(&path).unwrap();
            assert_eq!(import(&sources, &options).unwrap().total_written(), 0);
            assert_eq!(fs::read(path).unwrap(), before);
            let rows = read_archive_rows(&dir);
            assert_eq!(rows[1].text, "answer");
            results.push(rows[1].stop_reason.clone());
        }
    }
    assert_eq!(results, vec![Some("end_turn".to_string()); 4]);
}

fn claude_transcript_lines() -> Vec<Value> {
    vec![
        // Turn 1: completed normally
        json!({
            "type": "user", "uuid": "c-1", "sessionId": "prov-claude-int",
            "promptId": "p-done", "turnPromptId": "p-done",
            "timestamp": "2026-12-10T10:00:00.000Z",
            "message": {"role": "user", "content": "complete question"}
        }),
        json!({
            "type": "assistant", "uuid": "c-2", "sessionId": "prov-claude-int",
            "timestamp": "2026-12-10T10:00:01.000Z",
            "message": {
                "role": "assistant", "model": "claude-test-1", "stop_reason": "end_turn",
                "content": [{"type": "text", "text": "complete answer"}]
            }
        }),
        // Turn 2: interrupted after some text
        json!({
            "type": "user", "uuid": "c-3", "sessionId": "prov-claude-int",
            "promptId": "p-text", "turnPromptId": "p-text",
            "timestamp": "2026-12-10T10:01:00.000Z",
            "message": {"role": "user", "content": "question interrupted after text"}
        }),
        json!({
            "type": "assistant", "uuid": "c-4", "sessionId": "prov-claude-int",
            "timestamp": "2026-12-10T10:01:01.000Z",
            "message": {
                "role": "assistant", "model": "claude-test-1", "stop_reason": "end_turn",
                "content": [{"type": "text", "text": "partial claude text"}]
            }
        }),
        json!({
            "type": "user", "uuid": "c-5", "sessionId": "prov-claude-int",
            "promptId": "p-text",
            "timestamp": "2026-12-10T10:01:02.000Z",
            "message": {"role": "user", "content": [{"type": "text", "text": "[Request interrupted by user]"}]}
        }),
        // Turn 3: interrupted during a tool call
        json!({
            "type": "user", "uuid": "c-6", "sessionId": "prov-claude-int",
            "promptId": "p-tool", "turnPromptId": "p-tool",
            "timestamp": "2026-12-10T10:02:00.000Z",
            "message": {"role": "user", "content": "question interrupted during tool"}
        }),
        json!({
            "type": "assistant", "uuid": "c-7", "sessionId": "prov-claude-int",
            "timestamp": "2026-12-10T10:02:01.000Z",
            "message": {
                "role": "assistant", "model": "claude-test-1", "stop_reason": "tool_use",
                "content": [
                    {"type": "text", "text": "checking before tool"},
                    {"type": "tool_use", "id": "tu-1", "name": "Read", "input": {"path": "a.txt"}}
                ]
            }
        }),
        json!({
            "type": "user", "uuid": "c-8", "sessionId": "prov-claude-int",
            "promptId": "p-tool",
            "timestamp": "2026-12-10T10:02:02.000Z",
            "message": {"role": "user", "content": [{"type": "text", "text": "[Request interrupted by user for tool use]"}]}
        }),
        // Turn 4: excluded marker prefix with an answer of its own
        json!({
            "type": "user", "uuid": "c-9", "sessionId": "prov-claude-int",
            "promptId": "p-quote-prefix", "turnPromptId": "p-quote-prefix",
            "timestamp": "2026-12-10T10:03:00.000Z",
            "message": {"role": "user", "content": "[Request interrupted by user] appeared in the log"}
        }),
        json!({
            "type": "assistant", "uuid": "c-10", "sessionId": "prov-claude-int",
            "timestamp": "2026-12-10T10:03:01.000Z",
            "message": {
                "role": "assistant", "model": "claude-test-1", "stop_reason": "end_turn",
                "content": [{"type": "text", "text": "that marker means the user cancelled"}]
            }
        }),
        // Turn 5: a new ID starts a separate turn but the marker stays excluded
        json!({
            "type": "user", "uuid": "c-11", "sessionId": "prov-claude-int",
            "promptId": "p-quote-exact", "turnPromptId": "p-quote-exact",
            "timestamp": "2026-12-10T10:04:00.000Z",
            "message": {"role": "user", "content": "[Request interrupted by user]"}
        }),
        json!({
            "type": "assistant", "uuid": "c-12", "sessionId": "prov-claude-int",
            "timestamp": "2026-12-10T10:04:01.000Z",
            "message": {
                "role": "assistant", "model": "claude-test-1", "stop_reason": "end_turn",
                "content": [{"type": "text", "text": "literal marker explained"}]
            }
        }),
        // Turn 6: an explicit human source does not lift the prefix exclusion
        json!({
            "type": "user", "uuid": "c-13", "sessionId": "prov-claude-int",
            "promptId": "p-quote-typed", "turnPromptId": "p-quote-typed",
            "promptSource": "typed",
            "timestamp": "2026-12-10T10:04:30.000Z",
            "message": {"role": "user", "content": "[Request interrupted by user for tool use]"}
        }),
        json!({
            "type": "assistant", "uuid": "c-14", "sessionId": "prov-claude-int",
            "timestamp": "2026-12-10T10:04:31.000Z",
            "message": {
                "role": "assistant", "model": "claude-test-1", "stop_reason": "end_turn",
                "content": [{"type": "text", "text": "tool marker explained"}]
            }
        }),
        // Turn 7 (last turn): interrupted before any text
        json!({
            "type": "user", "uuid": "c-15", "sessionId": "prov-claude-int",
            "promptId": "p-empty", "turnPromptId": "p-empty",
            "timestamp": "2026-12-10T10:05:00.000Z",
            "message": {"role": "user", "content": "question interrupted before text"}
        }),
        json!({
            "type": "user", "uuid": "c-16", "sessionId": "prov-claude-int",
            "promptId": "p-empty",
            "timestamp": "2026-12-10T10:05:01.000Z",
            "message": {"role": "user", "content": [{"type": "text", "text": "[Request interrupted by user]"}]}
        }),
    ]
}

fn codex_rollout_lines() -> Vec<Value> {
    let event = |ts: &str, payload: Value| json!({"timestamp": ts, "type": "event_msg", "payload": payload});
    vec![
        json!({"timestamp": "2026-12-10T11:00:00.000Z", "type": "session_meta", "payload": {"id": "prov-codex-int"}}),
        // Turn 1: completed normally
        event(
            "2026-12-10T11:00:01.000Z",
            json!({"type": "task_started", "turn_id": "t-done"}),
        ),
        json!({"timestamp": "2026-12-10T11:00:01.100Z", "type": "turn_context", "payload": {"turn_id": "t-done", "model": "gpt-test", "effort": "medium"}}),
        event(
            "2026-12-10T11:00:02.000Z",
            json!({"type": "user_message", "message": "codex complete question"}),
        ),
        event(
            "2026-12-10T11:00:03.000Z",
            json!({"type": "agent_message", "phase": "final_answer", "message": "codex complete answer"}),
        ),
        event(
            "2026-12-10T11:00:03.500Z",
            json!({"type": "task_complete", "turn_id": "t-done", "last_agent_message": "codex complete answer", "stop_reason": "end_turn"}),
        ),
        // Turn 2: interrupted after some text
        event(
            "2026-12-10T11:01:00.000Z",
            json!({"type": "task_started", "turn_id": "t-text"}),
        ),
        json!({"timestamp": "2026-12-10T11:01:00.100Z", "type": "turn_context", "payload": {"turn_id": "t-text", "model": "gpt-test", "effort": "medium"}}),
        event(
            "2026-12-10T11:01:01.000Z",
            json!({"type": "user_message", "message": "codex interrupted after text"}),
        ),
        event(
            "2026-12-10T11:01:02.000Z",
            json!({"type": "agent_message", "phase": "commentary", "message": "partial codex text"}),
        ),
        event(
            "2026-12-10T11:01:03.000Z",
            json!({"type": "turn_aborted", "turn_id": "t-text", "reason": "interrupted"}),
        ),
        // Turn 3: interrupted during a tool call
        event(
            "2026-12-10T11:02:00.000Z",
            json!({"type": "task_started", "turn_id": "t-tool"}),
        ),
        json!({"timestamp": "2026-12-10T11:02:00.100Z", "type": "turn_context", "payload": {"turn_id": "t-tool", "model": "gpt-test", "effort": "high"}}),
        event(
            "2026-12-10T11:02:01.000Z",
            json!({"type": "user_message", "message": "codex interrupted during tool"}),
        ),
        event(
            "2026-12-10T11:02:02.000Z",
            json!({"type": "agent_message", "phase": "commentary", "message": "running shell command"}),
        ),
        json!({"timestamp": "2026-12-10T11:02:02.500Z", "type": "response_item", "payload": {"type": "function_call", "name": "shell", "call_id": "call-1", "arguments": "{\"cmd\":\"ls\"}"}}),
        event(
            "2026-12-10T11:02:03.000Z",
            json!({"type": "turn_aborted", "turn_id": "t-tool", "reason": "interrupted"}),
        ),
        // Turn 4: user prompt quoting turn_aborted / marker text (must NOT count as interrupt)
        event(
            "2026-12-10T11:03:00.000Z",
            json!({"type": "task_started", "turn_id": "t-quote"}),
        ),
        json!({"timestamp": "2026-12-10T11:03:00.100Z", "type": "turn_context", "payload": {"turn_id": "t-quote", "model": "gpt-test", "effort": "low"}}),
        event(
            "2026-12-10T11:03:01.000Z",
            json!({"type": "user_message", "message": "turn_aborted [Request interrupted by user]"}),
        ),
        event(
            "2026-12-10T11:03:02.000Z",
            json!({"type": "agent_message", "phase": "final_answer", "message": "quoted marker explained"}),
        ),
        event(
            "2026-12-10T11:03:02.500Z",
            json!({"type": "task_complete", "turn_id": "t-quote", "last_agent_message": "quoted marker explained", "stop_reason": "end_turn"}),
        ),
        // Turn 5 (last turn): interrupted before any text
        event(
            "2026-12-10T11:04:00.000Z",
            json!({"type": "task_started", "turn_id": "t-empty"}),
        ),
        json!({"timestamp": "2026-12-10T11:04:00.100Z", "type": "turn_context", "payload": {"turn_id": "t-empty", "model": "gpt-test", "effort": "low"}}),
        event(
            "2026-12-10T11:04:01.000Z",
            json!({"type": "user_message", "message": "codex interrupted before text"}),
        ),
        event(
            "2026-12-10T11:04:02.000Z",
            json!({"type": "turn_aborted", "turn_id": "t-empty", "reason": "interrupted"}),
        ),
    ]
}

#[test]
fn excluded_marker_text_does_not_cancel_a_completed_turn() {
    let lines = claude_transcript_lines();
    let parse = |turn: &[Value]| {
        agent_memory::transcript_import::parse(Harness::Claude, &[&json_lines(turn)], &owner())
    };
    let mut marker = lines[4].clone();
    marker["promptId"] = "p-done".into();
    marker["turnPromptId"] = "p-done".into();
    for text in [INTERRUPT, TOOL_INTERRUPT] {
        marker["message"]["content"] = text.into();
        // Even a proven first row with a prompt ID stays excluded.
        assert!(parse(std::slice::from_ref(&marker)).is_empty());

        let mut human = marker.clone();
        human["origin"] = json!({"kind": "human"});
        let mut typed = marker.clone();
        typed["promptSource"] = "typed".into();
        let mut quoted = marker.clone();
        quoted["message"]["content"] = format!("{text} appeared in the log").into();
        for excluded in [human, typed, quoted] {
            let rows = parse(&[lines[0].clone(), lines[1].clone(), excluded]);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1].text, "complete answer");
            assert_eq!(rows[1].stop_reason.as_deref(), Some("end_turn"));
        }
    }
}

#[test]
fn idless_interrupts_and_repeats_close_only_the_active_turn() {
    let answer = |text: &str| {
        json!({
            "type": "assistant", "sessionId": "session", "session_id": "session",
            "timestamp": "2026-12-10T10:01:00Z",
            "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}
        })
    };
    for (marker, expected) in [(INTERRUPT, "partial"), (TOOL_INTERRUPT, "")] {
        let mut turn = vec![json!({
            "type": "user", "sessionId": "session", "timestamp": "2026-12-10T10:00:00Z",
            "promptId": "active", "turnPromptId": "active",
            "message": {"role": "user", "content": "question"}
        })];
        if !expected.is_empty() {
            turn.push(answer(expected));
        }
        let mut stop = json!({
            "type": "user", "sessionId": "session", "timestamp": "2026-12-10T10:02:00Z",
            "message": {"role": "user", "content": marker}
        });
        turn.push(stop.clone());
        stop["promptId"] = "active".into();
        turn.push(stop);
        // An answer after the repeat must not reopen the interrupted turn.
        turn.push(answer("stray"));
        let rows = agent_memory::transcript_import::parse(
            Harness::Claude,
            &[&json_lines(&turn)],
            &owner(),
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].cls, Cls::Final);
        assert_eq!(rows[1].text, expected);
        assert_eq!(rows[1].stop_reason.as_deref(), Some("cancelled"));
    }
}

#[test]
fn claude_reconcile_and_import_restore_cancelled_stop_reason_and_are_idempotent() {
    let transcripts = TempDir::new().unwrap();
    let file = transcripts.path().join("prov-claude-int.jsonl");
    fs::write(&file, json_lines(&claude_transcript_lines())).unwrap();
    let source = Source {
        harness: Harness::Claude,
        owner: Some(owner()),
        conversation: "prov-claude-int".into(),
        files: vec![file],
    };

    for capture_kind in ["reconcile", "import"] {
        let dir = TempDir::new().unwrap();
        let first = import(
            std::slice::from_ref(&source),
            &import_options(&dir, capture_kind),
        )
        .unwrap();
        assert_eq!(first.total_written(), 11, "{capture_kind}");

        let rows = read_archive_rows(&dir);
        let finals: Vec<(&str, &str, Option<&str>, Option<bool>)> = rows
            .iter()
            .filter(|r| r.cls == Cls::Final)
            .map(|r| {
                (
                    r.turn_id.as_str(),
                    r.text.as_str(),
                    r.stop_reason.as_deref(),
                    r.incomplete,
                )
            })
            .collect();
        assert_eq!(
            finals,
            vec![
                ("p-done", "complete answer", Some("end_turn"), None),
                ("p-text", "partial claude text", Some("cancelled"), None),
                (
                    "p-tool",
                    "checking before tool",
                    Some("cancelled"),
                    Some(true)
                ),
                (
                    "p-quote-prefix",
                    "that marker means the user cancelled",
                    Some("end_turn"),
                    None,
                ),
                (
                    "p-quote-exact",
                    "literal marker explained",
                    Some("end_turn"),
                    None,
                ),
                (
                    "p-quote-typed",
                    "tool marker explained",
                    Some("end_turn"),
                    None,
                ),
                ("p-empty", "", Some("cancelled"), None),
            ],
            "{capture_kind}"
        );

        let humans: Vec<(&str, &str)> = rows
            .iter()
            .filter(|r| r.cls == Cls::Human)
            .map(|r| (r.turn_id.as_str(), r.text.as_str()))
            .collect();
        assert_eq!(
            humans,
            vec![
                ("p-done", "complete question"),
                ("p-text", "question interrupted after text"),
                ("p-tool", "question interrupted during tool"),
                ("p-empty", "question interrupted before text"),
            ],
            "{capture_kind}"
        );

        // Second reconcile adds no row and leaves archive bytes untouched.
        let path = archive_dir(&dir).join("builder/2026-12.host-a.jsonl");
        let before = fs::read(&path).unwrap();
        let second = import(
            std::slice::from_ref(&source),
            &import_options(&dir, capture_kind),
        )
        .unwrap();
        assert_eq!(second.total_written(), 0, "{capture_kind}");
        assert_eq!(second.total_skipped(), 11, "{capture_kind}");
        assert_eq!(fs::read(&path).unwrap(), before, "{capture_kind}");
    }
}

#[test]
fn codex_reconcile_and_import_restore_cancelled_stop_reason_and_are_idempotent() {
    let transcripts = TempDir::new().unwrap();
    let file = transcripts.path().join("rollout-codex-int.jsonl");
    fs::write(&file, json_lines(&codex_rollout_lines())).unwrap();
    let source = Source {
        harness: Harness::Codex,
        owner: Some(owner()),
        conversation: "prov-codex-int".into(),
        files: vec![file],
    };

    for capture_kind in ["reconcile", "import"] {
        let dir = TempDir::new().unwrap();
        let first = import(
            std::slice::from_ref(&source),
            &import_options(&dir, capture_kind),
        )
        .unwrap();
        assert_eq!(first.total_written(), 10, "{capture_kind}");

        let rows = read_archive_rows(&dir);
        let finals: Vec<(&str, &str, Option<&str>, Option<bool>)> = rows
            .iter()
            .filter(|r| r.cls == Cls::Final)
            .map(|r| {
                (
                    r.turn_id.as_str(),
                    r.text.as_str(),
                    r.stop_reason.as_deref(),
                    r.incomplete,
                )
            })
            .collect();
        assert_eq!(
            finals,
            vec![
                ("t-done", "codex complete answer", Some("end_turn"), None),
                (
                    "t-text",
                    "partial codex text",
                    Some("cancelled"),
                    Some(true)
                ),
                (
                    "t-tool",
                    "running shell command",
                    Some("cancelled"),
                    Some(true),
                ),
                ("t-quote", "quoted marker explained", Some("end_turn"), None,),
                ("t-empty", "", Some("cancelled"), None),
            ],
            "{capture_kind}"
        );

        let humans: Vec<(&str, &str)> = rows
            .iter()
            .filter(|r| r.cls == Cls::Human)
            .map(|r| (r.turn_id.as_str(), r.text.as_str()))
            .collect();
        assert_eq!(
            humans,
            vec![
                ("t-done", "codex complete question"),
                ("t-text", "codex interrupted after text"),
                ("t-tool", "codex interrupted during tool"),
                ("t-quote", "turn_aborted [Request interrupted by user]"),
                ("t-empty", "codex interrupted before text"),
            ],
            "{capture_kind}"
        );

        // Second reconcile adds no row and leaves archive bytes untouched.
        let path = archive_dir(&dir).join("builder/2026-12.host-a.jsonl");
        let before = fs::read(&path).unwrap();
        let second = import(
            std::slice::from_ref(&source),
            &import_options(&dir, capture_kind),
        )
        .unwrap();
        assert_eq!(second.total_written(), 0, "{capture_kind}");
        assert_eq!(second.total_skipped(), 10, "{capture_kind}");
        assert_eq!(fs::read(&path).unwrap(), before, "{capture_kind}");
    }
}

#[test]
fn reconcile_does_not_duplicate_or_change_live_captured_interrupt_rows() {
    let dir = TempDir::new().unwrap();
    let opts = import_options(&dir, "reconcile");
    let archive = Archive::new(opts.config.clone());
    let ctx = SessionContext {
        role: Some("builder".into()),
        session_id: "sess-1".into(),
        host: "host-a".into(),
        account: Some("acct-1".into()),
        ..Default::default()
    };
    let ts_ms = "2026-12-10T10:05:01.000Z"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_millisecond();

    // Seed live-captured interrupt rows for both Claude and Codex (after text + before any text).
    let live_rows = [
        capture::claude_hook(
            &ctx,
            "Interrupt",
            &json!({
                "session_id": "prov-claude-int",
                "prompt_id": "p-text",
                "last_assistant_message": "partial claude text",
            }),
            ts_ms,
        ),
        capture::claude_hook(
            &ctx,
            "Interrupt",
            &json!({
                "session_id": "prov-claude-int",
                "prompt_id": "p-empty",
            }),
            ts_ms,
        ),
        capture::codex_hook(
            &ctx,
            "Interrupt",
            &json!({
                "session_id": "prov-codex-int",
                "turn_id": "t-text",
                "last_assistant_message": "partial codex text",
            }),
            ts_ms,
        ),
        capture::codex_hook(
            &ctx,
            "Interrupt",
            &json!({
                "session_id": "prov-codex-int",
                "turn_id": "t-empty",
            }),
            ts_ms,
        ),
    ];
    let mut live_ids = Vec::new();
    for rows in live_rows {
        assert_eq!(rows.len(), 1);
        live_ids.push(rows[0].id.clone());
        archive.append(rows[0].clone());
    }
    let path = archive_dir(&dir).join("builder/2026-12.host-a.jsonl");
    let live_lines: Vec<String> = fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(live_lines.len(), 4);

    let transcripts = TempDir::new().unwrap();
    let claude_file = transcripts.path().join("prov-claude-int.jsonl");
    let codex_file = transcripts.path().join("rollout-codex-int.jsonl");
    fs::write(&claude_file, json_lines(&claude_transcript_lines())).unwrap();
    fs::write(&codex_file, json_lines(&codex_rollout_lines())).unwrap();
    let sources = [
        Source {
            harness: Harness::Claude,
            owner: Some(owner()),
            conversation: "prov-claude-int".into(),
            files: vec![claude_file],
        },
        Source {
            harness: Harness::Codex,
            owner: Some(owner()),
            conversation: "prov-codex-int".into(),
            files: vec![codex_file],
        },
    ];

    let report = import(&sources, &opts).unwrap();
    assert_eq!(report.total_skipped(), 4);
    assert_eq!(report.total_written(), 17);

    // Every live-captured interrupt row stays untouched and appears exactly once.
    let all_lines: Vec<String> = fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(&all_lines[..4], &live_lines[..]);
    let rows = read_archive_rows(&dir);
    for id in &live_ids {
        let matching: Vec<&Row> = rows.iter().filter(|r| &r.id == id).collect();
        assert_eq!(matching.len(), 1, "live interrupt id {id} duplicated");
        assert_eq!(matching[0].capture, "hook");
        assert_eq!(matching[0].stop_reason.as_deref(), Some("cancelled"));
    }
}

#[test]
fn a_forced_spool_fallback_stays_inside_the_archive_tempdir() {
    let dir = TempDir::new().unwrap();
    let opts = import_options(&dir, "reconcile");
    let archive = Archive::new(opts.config.clone());
    let ctx = SessionContext {
        role: Some("builder".into()),
        session_id: "sess-1".into(),
        host: "host-a".into(),
        account: Some("acct-1".into()),
        ..Default::default()
    };
    let ts_ms = "2026-12-10T10:05:01.000Z"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_millisecond();
    // Hold the month lock so the append cannot store and falls back to the spool.
    let month_lock = opts.config.dir.join("builder/2026-12.host-a.lock");
    fs::create_dir_all(month_lock.parent().unwrap()).unwrap();
    fs::write(&month_lock, "").unwrap();
    let lock = fs::File::open(&month_lock).unwrap();
    lock.lock().unwrap();
    let rows = capture::claude_hook(
        &ctx,
        "Interrupt",
        &json!({
            "session_id": "prov-claude-int",
            "prompt_id": "p-text",
            "last_assistant_message": "partial claude text",
        }),
        ts_ms,
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(archive.append(rows[0].clone()), Outcome::Spooled);
    drop(lock);
    // The spool sits beside the archive directory, so a bare TempDir archive
    // directory would leave it behind when the TempDir is dropped. Only the
    // TempDir itself may sit beside it in the process temp root.
    let prefix = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let beside: Vec<String> = fs::read_dir(dir.path().parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(prefix.as_str()))
        .collect();
    assert_eq!(
        beside.len(),
        1,
        "entries beside the archive TempDir: {beside:?}"
    );
}

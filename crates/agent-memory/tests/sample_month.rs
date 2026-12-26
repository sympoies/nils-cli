//! A made-up month file for tools that read the archive. The real writer
//! produces it here, so the committed copy cannot fall behind the format.

use std::fs;
use std::path::Path;

use agent_memory::read::{read_file, select_records};
use agent_memory::row::validate;
use agent_memory::transcript_import::{
    Harness, ImportOptions, LastTurn, Owner, Owners, Source, import,
};
use agent_memory::{Archive, ArchiveConfig, Outcome, Row, SessionContext, capture};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const SAMPLE: &str = "docs/specs/fixtures/conversation-archive-v1/sample-month.jsonl";
const CLAUDE: &str = "22222222-2222-4222-8222-222222222222";
const CODEX: &str = "33333333-3333-4333-8333-333333333333";
const AGY: &str = "55555555-5555-4555-8555-555555555555";
const ENDED: &str = "66666666-6666-4666-8666-666666666666";

fn session(id: &str) -> SessionContext {
    SessionContext {
        role: Some("worker".into()),
        session_id: id.into(),
        host: "host-a".into(),
        account: Some("acct-example".into()),
        model: Some("example-model".into()),
        effort: Some("high".into()),
    }
}

fn owner(id: &str) -> Owner {
    Owner {
        role: "worker".into(),
        session_id: id.into(),
        host: "host-a".into(),
        account: Some("acct-example".into()),
        last_turn: LastTurn::Store,
    }
}

fn millis(ts: &str) -> i64 {
    ts.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

fn claude(event: &str, turn: &str, ts: &str, field: &str, text: Option<&str>) -> Vec<Row> {
    let mut payload = json!({"session_id": CLAUDE, "prompt_id": turn});
    if let Some(text) = text {
        payload[field] = text.into();
    }
    if event == "Stop" {
        payload["stop_reason"] = "end_turn".into();
    }
    let session = session("11111111-1111-4111-8111-111111111111");
    capture::claude_hook(&session, event, &payload, millis(ts))
}

/// Write the sample turns below `dir` and return the bytes of the month file.
fn write_month(dir: &Path) -> Vec<u8> {
    let file = "[archive]\nroles = [\"worker\"]";
    let config = ArchiveConfig::resolve(&|_| None, Some(file), dir.join("archive"));
    let archive = Archive::new(config.clone());
    let answer = "last_assistant_message";
    let codex = json!({
        "type": "agent-turn-complete", "thread-id": CODEX, "turn-id": "turn-0001",
        "input-messages": ["List the open follow-ups."],
        "last-assistant-message": "Two follow-ups are open.", "stop_reason": "end_turn",
    });
    // This session ended in the middle of its last turn.
    let ended = [
        json!({"type": "user", "sessionId": ENDED, "promptId": "prompt-0009", "uuid": "row-0001",
            "turnPromptId": "prompt-0009",
            "timestamp": "2026-12-14T06:00:00.000Z",
            "message": {"role": "user", "content": "Check every link in the guide."}}),
        json!({"type": "assistant", "sessionId": ENDED, "uuid": "row-0002",
            "timestamp": "2026-12-14T06:00:08.000Z",
            "message": {"role": "assistant", "model": "example-model",
                "content": [{"type": "text", "text": "I checked the first two pages so far."},
                    {"type": "tool_use", "id": "tool-1", "name": "Read", "input": {}}]}}),
    ];
    let turns = [
        claude(
            "UserPromptSubmit",
            "prompt-0001",
            "2026-12-14T03:04:05.678Z",
            "prompt",
            Some("Summarize the release notes."),
        ),
        claude(
            "Stop",
            "prompt-0001",
            "2026-12-14T03:04:09.012Z",
            answer,
            Some("The notes cover three fixes and one feature."),
        ),
        claude(
            "UserPromptSubmit",
            "prompt-0002",
            "2026-12-14T03:09:30.000Z",
            "prompt",
            Some("Rename the option to --limit."),
        ),
        // One id twice: the interrupted turn went on and then got its answer.
        claude(
            "Interrupt",
            "prompt-0002",
            "2026-12-14T03:10:00.000Z",
            answer,
            None,
        ),
        claude(
            "Stop",
            "prompt-0002",
            "2026-12-14T03:12:40.500Z",
            answer,
            Some("The option is now --limit."),
        ),
        capture::codex_notify(
            &session("44444444-4444-4444-8444-444444444444"),
            &codex,
            millis("2026-12-14T04:00:07.500Z"),
        ),
    ];
    for turn in turns {
        let outcomes = archive.append_turn(turn, || {});
        assert!(!outcomes.is_empty());
        assert!(outcomes.iter().all(|outcome| *outcome == Outcome::Written));
    }

    let add = |harness, session: &str, conversation: &str, rows: &[Value], capture| {
        let transcript = dir.join("transcript.jsonl");
        let lines: Vec<_> = rows.iter().map(Value::to_string).collect();
        fs::write(&transcript, lines.join("\n")).unwrap();
        let source = Source {
            harness,
            owner: Some(owner(session)),
            conversation: conversation.into(),
            files: vec![transcript],
        };
        let options = ImportOptions {
            config: config.clone(),
            host: "host-a".into(),
            since: None,
            dry_run: false,
            notice: |_| None,
            owners: Owners::default(),
            capture,
            batch: None,
            session: None,
            unchanged: None,
            repeated_text: false,
            held_texts: None,
        };
        assert_eq!(import(&[source], &options).unwrap().total_written(), 2);
    };
    let session = "77777777-7777-4777-8777-777777777777";
    add(Harness::Claude, session, ENDED, &ended, "reconcile");
    let steps = [
        json!({"step_index": 0, "type": "USER_INPUT", "source": "USER_EXPLICIT", "status": "DONE",
            "created_at": "2026-12-02T09:00:00Z",
            "content": "<USER_REQUEST>\nWhich page explains the setup?\n</USER_REQUEST>"}),
        json!({"step_index": 1, "type": "PLANNER_RESPONSE", "source": "MODEL", "status": "DONE",
            "created_at": "2026-12-02T09:00:04Z", "model": "example-model",
            "content": "The setup is on the first page."}),
    ];
    let session = "88888888-8888-4888-8888-888888888888";
    add(Harness::Agy, session, AGY, &steps, "import");
    fs::read(dir.join("archive/worker/2026-12.host-a.jsonl")).unwrap()
}

#[test]
fn the_sample_month_is_what_the_writer_produces() {
    let dir = tempfile::tempdir().unwrap();
    let written = String::from_utf8(write_month(dir.path())).unwrap();
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join(SAMPLE);
    if std::env::var_os("UPDATE_ARCHIVE_SAMPLE").is_some() {
        fs::write(&sample, &written).unwrap();
    }
    assert_eq!(written, fs::read_to_string(&sample).unwrap());
}

#[test]
fn a_reader_gets_one_record_for_each_id_of_the_sample() {
    let sample = read_file(&Path::new(env!("CARGO_MANIFEST_DIR")).join(SAMPLE)).unwrap();
    assert_eq!(sample.corrupt, 0);
    for row in &sample.rows {
        assert_eq!(validate(row), Ok(()));
    }
    let records = select_records(sample.rows.clone());
    assert_eq!((sample.rows.len(), records.len()), (11, 10));
    let of = |key: &str, value: Value| {
        let matching = records.iter().filter(|row| row[key] == value);
        matching
            .map(|row| row["text"].as_str().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        of("turn_id", json!("prompt-0002")),
        [
            "Rename the option to --limit.",
            "The option is now --limit."
        ]
    );
    assert_eq!(
        of("incomplete", json!(true)),
        ["I checked the first two pages so far."]
    );
    for (key, value, count) in [
        ("harness", "claude", 6),
        ("harness", "codex", 2),
        ("harness", "agy", 2),
        ("capture", "import", 2),
        ("capture", "reconcile", 2),
    ] {
        assert_eq!(of(key, json!(value)).len(), count, "{key} {value}");
    }
}

#[test]
fn a_complete_answer_wins_over_a_later_incomplete_one() {
    let row = |ts: &str, text: &str, incomplete: bool| {
        let mut row = json!({"id": "a", "cls": "final", "host": "host-a", "ts": ts, "text": text});
        if incomplete {
            row["incomplete"] = true.into();
        }
        row
    };
    let done = row("2026-12-14T06:00:08.000Z", "done", false);
    let partial = row("2026-12-14T06:00:09.000Z", "so far", true);
    let interrupted = row("2026-12-14T06:00:01.000Z", "", false);
    assert_eq!(
        select_records(vec![partial.clone(), done.clone(), interrupted.clone()]),
        vec![done]
    );
    assert_eq!(
        select_records(vec![interrupted, partial.clone()]),
        vec![partial]
    );
}

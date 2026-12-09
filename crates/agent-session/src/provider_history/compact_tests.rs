use super::*;
use pretty_assertions::assert_eq;

const TRANSCRIPT: &str = include_str!("../../tests/fixtures/history-parts/claude-compact.jsonl");

fn user_text(messages: &[HistoryMessage]) -> Vec<&str> {
    messages
        .iter()
        .filter(|message| message.role == "user")
        .map(|message| message.text.as_str())
        .collect()
}

#[test]
fn claude_compact_fixture_keeps_one_entry_per_compaction_across_history_pages() {
    for (line_count, expected) in [
        (5, vec!["/compact keep focus"]),
        (
            TRANSCRIPT.lines().count(),
            vec![
                "/compact keep focus",
                "/compact keep focus",
                "continue",
                "continue",
                "/compactness is an ordinary prompt",
                "/model",
                "/model",
            ],
        ),
    ] {
        let transcript = TRANSCRIPT
            .lines()
            .take(line_count)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("projects/repo");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("compact-fixture.jsonl"), &transcript).unwrap();
        let catalog = HistoryCatalog::new(
            vec![HistorySource {
                provider: "claude".into(),
                agent_profile: None,
                root: tmp.path().join("projects"),
            }],
            tmp.path().join("archives"),
            tmp.path().join("stars"),
        );
        let id = stable_history_id("claude", None, "compact-fixture");
        for include_parts in [false, true] {
            for reverse in [false, true] {
                let mut cursor = None;
                let mut messages = Vec::new();
                loop {
                    let direction = match (reverse, cursor.is_some()) {
                        (false, _) => HistoryMessageDirection::Forward,
                        (true, false) => HistoryMessageDirection::Latest,
                        (true, true) => HistoryMessageDirection::Older,
                    };
                    let mut page = catalog
                        .messages_with_parts(&id, cursor.as_deref(), 1, direction, include_parts)
                        .unwrap();
                    if reverse {
                        page.messages.extend(messages);
                        messages = page.messages;
                        cursor = page.older_cursor;
                    } else {
                        messages.extend(page.messages);
                        cursor = page.next_cursor;
                    }
                    if cursor.is_none() {
                        break;
                    }
                }
                assert_eq!(
                    user_text(&messages),
                    expected,
                    "parts={include_parts}, reverse={reverse}"
                );
            }
        }

        let session = catalog.resolve_fresh(&id).unwrap();
        let mut messages = Vec::new();
        for (offset, line) in transcript.lines().enumerate() {
            push_incremental_message(&session, line.as_bytes(), offset as u64, &mut messages);
        }
        assert_eq!(user_text(&messages), expected, "incremental");
    }
}

fn compaction_rows(lines: &[&str]) -> Vec<(String, String)> {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("projects/repo");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("compact-shapes.jsonl"), lines.join("\n") + "\n").unwrap();
    let catalog = HistoryCatalog::new(
        vec![HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: tmp.path().join("projects"),
        }],
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    );
    let id = stable_history_id("claude", None, "compact-shapes");
    let page = catalog
        .messages_with_parts(&id, None, 50, HistoryMessageDirection::Forward, false)
        .unwrap();
    page.messages
        .iter()
        .filter(|message| message.row_class == Some(RowClass::Compaction))
        .map(|message| (message.text.clone(), message.role.clone()))
        .chain(
            page.messages
                .iter()
                .filter(|message| message.row_class != Some(RowClass::Compaction))
                .map(|message| (format!("other:{}", message.text), message.role.clone())),
        )
        .collect()
}

const BOUNDARY: &str =
    r#"{"sessionId":"compact-shapes","type":"system","subtype":"compact_boundary","uuid":"b1"}"#;
const SUMMARY: &str = r#"{"sessionId":"compact-shapes","type":"user","uuid":"s1","isCompactSummary":true,"message":{"role":"user","content":"Synthetic summary"}}"#;
const ATTACHMENT: &str = r#"{"sessionId":"compact-shapes","type":"attachment","uuid":"a1","attachment":{"type":"synthetic"}}"#;
const DATA_FLOW: &str = r#"{"sessionId":"compact-shapes","type":"data-flow-records","uuid":"d1"}"#;
const FIRST: &str = r#"{"sessionId":"compact-shapes","cwd":"/workspace/fixture","type":"user","uuid":"u0","message":{"role":"user","content":"before"}}"#;

#[test]
fn compaction_summary_pairs_across_non_message_records() {
    for (name, shape) in [
        (
            "auto",
            vec![FIRST, BOUNDARY, ATTACHMENT, ATTACHMENT, ATTACHMENT, SUMMARY],
        ),
        ("manual-direct", vec![FIRST, BOUNDARY, SUMMARY]),
        (
            "manual-data-flow",
            vec![FIRST, BOUNDARY, DATA_FLOW, SUMMARY],
        ),
    ] {
        let rows = compaction_rows(&shape);
        assert_eq!(
            rows,
            vec![
                ("Synthetic summary".to_owned(), rows[0].1.clone()),
                ("other:before".to_owned(), "user".to_owned()),
            ],
            "{name}"
        );
    }
}

#[test]
fn compaction_boundary_followed_by_a_real_message_has_empty_text() {
    let next = r#"{"sessionId":"compact-shapes","type":"user","uuid":"u1","message":{"role":"user","content":"after"}}"#;
    let rows = compaction_rows(&[FIRST, BOUNDARY, next]);
    assert_eq!(rows[0].0, "");
    assert_eq!(
        rows[1..],
        [
            ("other:before".to_owned(), "user".to_owned()),
            ("other:after".to_owned(), "user".to_owned())
        ]
    );
}

const MANUAL_BOUNDARY: &str = r#"{"sessionId":"compact-shapes","type":"system","subtype":"compact_boundary","uuid":"b1","compactMetadata":{"trigger":"manual"}}"#;
const AUTO_BOUNDARY: &str = r#"{"sessionId":"compact-shapes","type":"system","subtype":"compact_boundary","uuid":"b1","compactMetadata":{"trigger":"auto"}}"#;
const ECHO: &str = r#"{"sessionId":"compact-shapes","type":"user","uuid":"e1","message":{"role":"user","content":"<command-name>/compact</command-name>\n<command-message>compact</command-message>\n<command-args></command-args>"}}"#;
const QUEUED_HUMAN: &str = r#"{"sessionId":"compact-shapes","type":"attachment","uuid":"q1","attachment":{"type":"queued_command","commandMode":"prompt","origin":{"kind":"human"},"prompt":"queued human"}}"#;

#[test]
fn compaction_summary_pairs_across_non_message_records_with_trigger_and_echo() {
    for (name, shape) in [
        (
            "auto-trigger",
            vec![
                FIRST,
                AUTO_BOUNDARY,
                ATTACHMENT,
                ATTACHMENT,
                ATTACHMENT,
                SUMMARY,
            ],
        ),
        (
            "manual-trigger-echo",
            vec![FIRST, MANUAL_BOUNDARY, DATA_FLOW, SUMMARY, ATTACHMENT, ECHO],
        ),
        (
            "manual-trigger-attachments-before-summary",
            vec![FIRST, MANUAL_BOUNDARY, ATTACHMENT, SUMMARY, ECHO],
        ),
    ] {
        let rows = compaction_rows(&shape);
        assert_eq!(rows[0].0, "Synthetic summary", "{name}: {rows:?}");
        assert_eq!(rows[0].1, "notice", "{name}");
        let mut others = vec![("other:before".to_owned(), "user".to_owned())];
        if shape.contains(&ECHO) {
            others.push(("other:/compact".to_owned(), "user".to_owned()));
        }
        assert_eq!(rows[1..], others[..], "{name}: {rows:?}");
    }
}

#[test]
fn a_human_queued_prompt_ends_the_compaction_pairing() {
    let rows = compaction_rows(&[FIRST, AUTO_BOUNDARY, ATTACHMENT, QUEUED_HUMAN, SUMMARY]);
    assert_eq!(rows[0].0, "", "{rows:?}");
    assert!(
        rows.iter().any(|row| row.0 == "other:queued human"),
        "{rows:?}"
    );
}

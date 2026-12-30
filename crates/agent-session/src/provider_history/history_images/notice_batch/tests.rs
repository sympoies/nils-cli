use super::*;
use crate::provider_history::{
    HistoryCatalog, HistoryMessageDirection, HistorySource, archive_root, stable_history_id,
    star_root,
};
use pretty_assertions::assert_eq;

fn batch_text() -> String {
    crate::notice::batch::tests::fixture_text()
}

fn catalog(temp: &Path, user_rows: &[String]) -> (HistoryCatalog, String) {
    let root = temp.join("history");
    fs::create_dir(&root).unwrap();
    let meta = serde_json::json!({"type":"session_meta","payload":{"id":"batch-history","cwd":temp,"timestamp":"2026-12-09T00:00:00Z","source":"cli"}});
    let mut rollout = format!("{meta}\n");
    for text in user_rows {
        rollout.push_str(&format!(
            "{}\n",
            serde_json::json!({"timestamp":"2026-12-09T10:00:00Z","type":"response_item","payload":{"type":"message","role":"user",
                "content":[{"type":"input_text","text":text}],
                "internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}})
        ));
    }
    fs::write(root.join("rollout.jsonl"), rollout).unwrap();
    let catalog = HistoryCatalog::new(
        vec![HistorySource {
            provider: "codex".into(),
            agent_profile: None,
            root,
        }],
        archive_root(temp),
        star_root(temp),
    );
    (catalog, stable_history_id("codex", None, "batch-history"))
}

#[test]
fn one_batch_submission_is_one_history_row_per_item_in_every_direction() {
    let temp = tempfile::TempDir::new().unwrap();
    let after = "an ordinary follow-up".to_string();
    let (catalog, id) = catalog(temp.path(), &[batch_text(), after.clone()]);
    for direction in [
        HistoryMessageDirection::Forward,
        HistoryMessageDirection::Latest,
    ] {
        let page = catalog.messages(&id, None, 50, direction).unwrap();
        for row in &page.messages[..3] {
            assert_eq!(serde_json::to_value(row).unwrap()["author"], "added");
        }
        let rows: Vec<_> = page
            .messages
            .iter()
            .map(|message| {
                let notice = crate::notice::parse_notice(&message.text);
                (
                    notice.map(|n| (n.metadata.kind().to_owned(), n.body.to_owned())),
                    message.timestamp.clone().unwrap(),
                )
            })
            .collect();
        assert_eq!(rows.len(), 4, "{direction:?}");
        for (row, (kind, body, at)) in rows.iter().zip([
            ("schedule.tick", "first", "2025-10-09T08:53:20Z"),
            ("monitoring.recovered", "second", "2025-10-09T08:54:20Z"),
            ("digest.daily", "third", "2025-10-09T08:55:20Z"),
        ]) {
            assert_eq!(row.0, Some((kind.to_owned(), body.to_owned())));
            assert_eq!(row.1, at);
        }
        assert_eq!(page.messages[3].text, after);
        let ids: HashSet<_> = page.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids.len(), 4, "row ids stay unique");
    }
}

#[test]
fn a_page_limit_never_splits_a_batch_and_the_cursor_stays_physical() {
    let temp = tempfile::TempDir::new().unwrap();
    let (catalog, id) = catalog(temp.path(), &[batch_text(), "after".into()]);
    let first = catalog
        .messages(&id, None, 1, HistoryMessageDirection::Forward)
        .unwrap();
    assert_eq!(first.messages.len(), 3);
    let second = catalog
        .messages(
            &id,
            first.next_cursor.as_deref(),
            1,
            HistoryMessageDirection::Forward,
        )
        .unwrap();
    assert_eq!(second.messages.len(), 1);
    assert_eq!(second.messages[0].text, "after");
}

#[test]
fn the_live_incremental_reader_splits_a_batch_too() {
    let temp = tempfile::TempDir::new().unwrap();
    let (catalog, id) = catalog(temp.path(), &[batch_text()]);
    let snapshot = catalog.snapshot();
    let session = snapshot
        .sessions
        .iter()
        .find(|session| session.id == id)
        .unwrap();
    let bytes = fs::read(&session.transcript_path).unwrap();
    let page = incremental::read_messages_incremental_from_reader(
        session,
        &mut std::io::Cursor::new(&bytes),
        bytes.len() as u64,
        0,
        bytes.len(),
        false,
    )
    .unwrap();
    assert_eq!(page.messages.len(), 3);
    assert_eq!(page.next_offset, bytes.len() as u64);
    assert_eq!(
        page.messages[2].timestamp.as_deref(),
        Some("2025-10-09T08:55:20Z")
    );
}

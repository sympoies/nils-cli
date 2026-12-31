use super::*;
use crate::provider_history::history_images::author::{Author, TextAuthor};
use crate::provider_prompt::row_classes::RowClass;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[path = "user_notice_header_repairs.rs"]
mod repairs;

const SYNTHETIC_HEADER_TEXT: &str = "<!-- agent-notice:v1 kind=runtime.resume source=fixture -->\n\nSynthetic task\n# Resume card\n";
const SYNTHETIC_PLAIN_TEXT: &str = "Synthetic task\n# Resume card\n";

fn fresh_catalog(root: &Path, provider: &str) -> HistoryCatalog {
    HistoryCatalog::new(
        vec![HistorySource {
            provider: provider.into(),
            agent_profile: None,
            root: root.join("provider"),
        }],
        root.join("archives"),
        root.join("stars"),
    )
    .with_session_state_dir(root.join("state"))
}

fn write_clear_card(
    state: &Path,
    session_id: &str,
    provider: &str,
    provider_session_id: &str,
    text: &str,
) {
    let dir = state.join("sessions").join(session_id).join("clear-cards");
    crate::ensure_private_dir(&dir).unwrap();
    let trimmed = text.trim();
    let body = serde_json::json!({
        "schema_version": "agent-session.clear-card.v1",
        "clear_id": "clear-1",
        "provider": provider,
        "provider_session_id": provider_session_id,
        "bytes": trimmed.len(),
        "sha256": digest(trimmed.as_bytes()),
    });
    crate::write_private_file(
        &dir.join(format!("{provider_session_id}.json")),
        body.to_string().as_bytes(),
    )
    .unwrap();
}

#[test]
fn typed_notice_header_without_cutoff_stays_user_turn_on_claude_and_codex() {
    for provider in ["claude", "codex"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let provider_id = format!("no-cutoff-{provider}");
        let dir = root.join("provider/project");
        fs::create_dir_all(&dir).unwrap();
        let (transcript, lines) = match provider {
            "claude" => {
                let header_row = serde_json::json!({
                    "type": "user",
                    "sessionId": provider_id,
                    "cwd": "/work/example",
                    "promptSource": "typed",
                    "message": {"role": "user", "content": SYNTHETIC_HEADER_TEXT}
                });
                let plain_row = serde_json::json!({
                    "type": "user",
                    "sessionId": provider_id,
                    "cwd": "/work/example",
                    "promptSource": "typed",
                    "message": {"role": "user", "content": SYNTHETIC_PLAIN_TEXT}
                });
                (
                    dir.join(format!("{provider_id}.jsonl")),
                    format!("{header_row}\n{plain_row}\n"),
                )
            }
            "codex" => {
                let meta = serde_json::json!({
                    "type": "session_meta",
                    "timestamp": "2026-09-01T00:00:00Z",
                    "payload": {"id": provider_id, "cwd": "/work/example", "source": "cli", "timestamp": "2026-09-01T00:00:00Z"}
                });
                let header_row = serde_json::json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [{"type": "input_text", "text": SYNTHETIC_HEADER_TEXT}],
                        "internal_chat_message_metadata_passthrough": {"content_item_kinds": ["user.text"]}
                    }
                });
                let plain_row = serde_json::json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [{"type": "input_text", "text": SYNTHETIC_PLAIN_TEXT}],
                        "internal_chat_message_metadata_passthrough": {"content_item_kinds": ["user.text"]}
                    }
                });
                (
                    dir.join("rollout-2026-09-01.jsonl"),
                    format!("{meta}\n{header_row}\n{plain_row}\n"),
                )
            }
            _ => unreachable!(),
        };
        fs::write(&transcript, lines).unwrap();

        let history_id = stable_history_id(provider, None, &provider_id);
        for _reload in 0..2 {
            let catalog = fresh_catalog(root, provider);
            for direction in [
                HistoryMessageDirection::Forward,
                HistoryMessageDirection::Latest,
            ] {
                let page = catalog
                    .messages_with_parts(&history_id, None, 10, direction, false)
                    .unwrap();
                assert_eq!(page.messages.len(), 2, "{provider} {direction:?}");
                let header_msg = &page.messages[0];
                let plain_msg = &page.messages[1];
                assert_eq!(header_msg.role, "user", "{provider}");
                assert_eq!(header_msg.row_class, None, "{provider}");
                assert!(header_msg.human_prompt, "{provider}");
                assert_eq!(
                    header_msg.author,
                    Some(Author::Uniform(TextAuthor::Unknown)),
                    "{provider}"
                );
                assert_eq!(plain_msg.role, "user", "{provider}");
                assert_eq!(plain_msg.row_class, None, "{provider}");
                assert!(plain_msg.human_prompt, "{provider}");
                assert_eq!(
                    plain_msg.author,
                    Some(Author::Uniform(TextAuthor::Person)),
                    "{provider}"
                );
            }
            let inc = catalog
                .incremental_messages(&history_id, None, 65536)
                .unwrap();
            assert_eq!(inc.messages[0].role, "user", "{provider}");
            assert_eq!(inc.messages[0].row_class, None, "{provider}");
            assert!(inc.messages[0].human_prompt, "{provider}");
            assert_eq!(
                inc.messages[0].author,
                Some(Author::Uniform(TextAuthor::Unknown)),
                "{provider}"
            );

            let listed = catalog.list("test", None, None, None, 25).unwrap();
            let preview = listed.sessions.iter().find(|s| s.id == history_id).unwrap();
            assert_eq!(
                preview.first_user_prompt_preview.as_deref(),
                Some(SYNTHETIC_HEADER_TEXT.trim()),
                "{provider}"
            );
            assert_eq!(
                preview.last_user_prompt_preview.as_deref(),
                Some(SYNTHETIC_PLAIN_TEXT.trim()),
                "{provider}"
            );
        }
    }
}

#[test]
fn identical_text_from_human_and_receipt_origins_stays_distinct_with_and_without_cutoff() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (_, id, _) = notice_catalog(root, SYNTHETIC_HEADER_TEXT);
    let transcript = root.join("provider/project/11111111-1111-4111-8111-111111111111.jsonl");
    let original = fs::read_to_string(&transcript).unwrap();
    // Append an unbound typed copy with the exact same notice-header text after the receipt.
    let later = serde_json::json!({
        "type": "user",
        "sessionId": "11111111-1111-4111-8111-111111111111",
        "cwd": "/work/example",
        "promptSource": "typed",
        "message": {"role": "user", "content": SYNTHETIC_HEADER_TEXT}
    });
    fs::write(&transcript, format!("{original}{later}\n")).unwrap();

    // Also create a second conversation with NO receipts at all.
    let no_cutoff_id = "88888888-8888-4888-8888-888888888888";
    let no_cutoff_row = serde_json::json!({
        "type": "user",
        "sessionId": no_cutoff_id,
        "cwd": "/work/example",
        "promptSource": "typed",
        "message": {"role": "user", "content": SYNTHETIC_HEADER_TEXT}
    });
    fs::write(
        root.join(format!("provider/project/{no_cutoff_id}.jsonl")),
        format!("{no_cutoff_row}\n"),
    )
    .unwrap();
    let no_cutoff_history = stable_history_id("claude", None, no_cutoff_id);

    for _reload in 0..2 {
        let catalog = fresh_catalog(root, "claude");
        let page = catalog
            .messages_with_parts(&id, None, 10, HistoryMessageDirection::Forward, false)
            .unwrap();
        // Row 0: unbound header BEFORE the receipt -> user turn, author unknown.
        assert_eq!(page.messages[0].role, "user");
        assert_eq!(page.messages[0].row_class, None);
        assert!(page.messages[0].human_prompt);
        assert_eq!(
            page.messages[0].author,
            Some(Author::Uniform(TextAuthor::Unknown))
        );
        // Row 1: receipt-bound notice -> notice role & class, no author.
        assert_eq!(page.messages[1].role, "notice");
        assert_eq!(page.messages[1].row_class, Some(RowClass::Notice));
        assert!(!page.messages[1].human_prompt);
        assert_eq!(page.messages[1].author, None);
        // Row 3: identical unbound header AFTER the receipt -> user turn, author unknown.
        assert_eq!(page.messages[3].role, "user");
        assert_eq!(page.messages[3].row_class, None);
        assert!(page.messages[3].human_prompt);
        assert_eq!(
            page.messages[3].author,
            Some(Author::Uniform(TextAuthor::Unknown))
        );

        let no_cutoff_page = catalog
            .messages_with_parts(
                &no_cutoff_history,
                None,
                10,
                HistoryMessageDirection::Forward,
                false,
            )
            .unwrap();
        assert_eq!(no_cutoff_page.messages[0].role, "user");
        assert_eq!(no_cutoff_page.messages[0].row_class, None);
        assert!(no_cutoff_page.messages[0].human_prompt);
        assert_eq!(
            no_cutoff_page.messages[0].author,
            Some(Author::Uniform(TextAuthor::Unknown))
        );
    }
}

#[test]
fn post_clear_card_with_notice_header_uses_receipt_and_keeps_typed_copy_as_user_turn() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let provider_id = "clear-card-header-thread";
    let dir = root.join("provider/project");
    fs::create_dir_all(&dir).unwrap();
    let card_text = SYNTHETIC_HEADER_TEXT.trim();
    let clear_cmd = serde_json::json!({
        "type": "user",
        "sessionId": provider_id,
        "cwd": "/work/example",
        "message": {"role": "user", "content": "<command-name>/clear</command-name>"}
    });
    let card_row = serde_json::json!({
        "type": "user",
        "sessionId": provider_id,
        "cwd": "/work/example",
        "promptSource": "typed",
        "message": {"role": "user", "content": card_text}
    });
    let typed_copy = serde_json::json!({
        "type": "user",
        "sessionId": provider_id,
        "cwd": "/work/example",
        "promptSource": "typed",
        "message": {"role": "user", "content": card_text}
    });
    fs::write(
        dir.join(format!("{provider_id}.jsonl")),
        format!("{clear_cmd}\n{card_row}\n{typed_copy}\n"),
    )
    .unwrap();
    write_clear_card(
        &root.join("state"),
        "session-clear",
        "claude",
        provider_id,
        card_text,
    );

    let history_id = stable_history_id("claude", None, provider_id);
    for _reload in 0..2 {
        let catalog = fresh_catalog(root, "claude");
        let page = catalog
            .messages_with_parts(
                &history_id,
                None,
                10,
                HistoryMessageDirection::Forward,
                false,
            )
            .unwrap();
        assert_eq!(page.messages[1].role, "notice");
        assert_eq!(page.messages[1].row_class, Some(RowClass::Notice));
        assert!(!page.messages[1].human_prompt);
        assert_eq!(page.messages[1].author, None);

        assert_eq!(page.messages[2].role, "user");
        assert_eq!(page.messages[2].row_class, None);
        assert!(page.messages[2].human_prompt);
        assert_eq!(
            page.messages[2].author,
            Some(Author::Uniform(TextAuthor::Unknown))
        );
    }
}

#[test]
fn codex_start_launch_notice_binds_first_user_row_only() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let state = root.join("state");
    let context = crate::CliContext {
        state_dir: state.clone(),
        host: None,
    };
    let launch_thread = "codex-launch-thread-1";
    let other_thread = "codex-other-thread-2";

    // Create a fresh Codex session record with no provider_resume yet, and save launch receipt.
    let mut record: crate::SessionRecord = serde_json::from_value(serde_json::json!({
        "schema_version": crate::SESSION_DOCUMENT_VERSION,
        "id": "codex-launch-session",
        "agent": "codex",
        "mode": "interactive",
        "title": "codex-launch",
        "cwd": "/work/example",
        "tmux_session": "agent-session-codex-launch",
        "prompt_file": null,
        "log_file": null,
        "created_at": "2026-09-01T00:00:00Z",
        "updated_at": "2026-09-01T00:00:00Z",
        "runtime": {
            "kind": "codex-app-server",
            "launch_id": "launch-1",
            "generation": 1,
            "started_at": "2026-09-01T00:00:00Z",
            "tmux_session": "agent-session-codex-launch"
        }
    }))
    .unwrap();
    crate::ensure_private_dir(&crate::session_dir(&context, &record.id)).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    crate::notice::launch::bind_codex_session(&context, &record, launch_thread).unwrap();
    crate::notice::launch::save(&context, &record, SYNTHETIC_HEADER_TEXT).unwrap();

    // Later, the Codex thread id arrives via hook/app-server and binds provider_resume.
    record.provider_resume = Some(crate::ProviderResume {
        provider: "codex".into(),
        session_id: launch_thread.into(),
        captured_at: "2026-09-01T00:00:01Z".into(),
        capture_method: "codex-user-prompt-submit-hook".into(),
        resume_args: vec!["resume".into(), launch_thread.into()],
        extra: BTreeMap::new(),
    });
    crate::write_session_record(&context, &record).unwrap();
    crate::notice::launch::bind_codex_session(&context, &record, launch_thread).unwrap();

    let dir = root.join("provider/project");
    fs::create_dir_all(&dir).unwrap();
    let write_codex_transcript = |path: &Path, thread_id: &str, with_later_copy: bool| {
        let meta = serde_json::json!({
            "type": "session_meta",
            "timestamp": "2026-09-01T00:00:00Z",
            "payload": {"id": thread_id, "cwd": "/work/example", "source": "cli", "timestamp": "2026-09-01T00:00:00Z"}
        });
        let env_frame = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "<environment_context>\n  <cwd>/work/example</cwd>\n</environment_context>"}],
                "internal_chat_message_metadata_passthrough": {"content_item_kinds": ["environments.environment_context"]}
            }
        });
        let first_user = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": SYNTHETIC_HEADER_TEXT}],
                "internal_chat_message_metadata_passthrough": {"content_item_kinds": ["user.text"]}
            }
        });
        let first_echo = serde_json::json!({
            "type": "event_msg",
            "payload": {"type": "user_message", "message": SYNTHETIC_HEADER_TEXT, "images": [], "local_images": []}
        });
        let mut content = format!("{meta}\n{env_frame}\n{first_user}\n{first_echo}\n");
        if with_later_copy {
            let later_user = serde_json::json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": SYNTHETIC_HEADER_TEXT}],
                    "internal_chat_message_metadata_passthrough": {"content_item_kinds": ["user.text"]}
                }
            });
            content.push_str(&format!("{later_user}\n"));
        }
        fs::write(path, content).unwrap();
    };
    write_codex_transcript(&dir.join("rollout-launch.jsonl"), launch_thread, true);
    write_codex_transcript(&dir.join("rollout-other.jsonl"), other_thread, false);

    let launch_history = stable_history_id("codex", None, launch_thread);
    let other_history = stable_history_id("codex", None, other_thread);

    for _reload in 0..2 {
        let catalog = fresh_catalog(root, "codex");
        for direction in [
            HistoryMessageDirection::Forward,
            HistoryMessageDirection::Latest,
        ] {
            let page = catalog
                .messages_with_parts(&launch_history, None, 10, direction, false)
                .unwrap();
            assert_eq!(page.messages.len(), 2, "{direction:?}");
            // First user row: bound launch notice.
            assert_eq!(page.messages[0].role, "notice", "{direction:?}");
            assert_eq!(
                page.messages[0].row_class,
                Some(RowClass::Notice),
                "{direction:?}"
            );
            assert!(!page.messages[0].human_prompt, "{direction:?}");
            assert_eq!(page.messages[0].author, None, "{direction:?}");
            // Same text typed later in the same conversation: ordinary user turn.
            assert_eq!(page.messages[1].role, "user", "{direction:?}");
            assert_eq!(page.messages[1].row_class, None, "{direction:?}");
            assert!(page.messages[1].human_prompt, "{direction:?}");
            assert_eq!(
                page.messages[1].author,
                Some(Author::Uniform(TextAuthor::Unknown)),
                "{direction:?}"
            );
        }
        let inc = catalog
            .incremental_messages(&launch_history, None, 65536)
            .unwrap();
        assert_eq!(inc.messages[0].role, "notice");
        assert_eq!(inc.messages[0].row_class, Some(RowClass::Notice));
        assert_eq!(inc.messages[1].role, "user");
        assert_eq!(inc.messages[1].row_class, None);

        // Same text in another conversation: ordinary user turn.
        let other_page = catalog
            .messages_with_parts(
                &other_history,
                None,
                10,
                HistoryMessageDirection::Forward,
                false,
            )
            .unwrap();
        assert_eq!(other_page.messages.len(), 1);
        assert_eq!(other_page.messages[0].role, "user");
        assert_eq!(other_page.messages[0].row_class, None);
        assert!(other_page.messages[0].human_prompt);
        assert_eq!(
            other_page.messages[0].author,
            Some(Author::Uniform(TextAuthor::Unknown))
        );
    }
}

#[test]
fn incomplete_receipt_lookup_preserves_notice_class_without_caching_until_complete_read() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let provider_id = "expired-deadline-session";
    let dir = root.join("provider/project");
    fs::create_dir_all(&dir).unwrap();
    let row = serde_json::json!({
        "type": "user",
        "sessionId": provider_id,
        "cwd": "/work/example",
        "promptSource": "typed",
        "message": {"role": "user", "content": SYNTHETIC_HEADER_TEXT}
    });
    let transcript = dir.join(format!("{provider_id}.jsonl"));
    fs::write(&transcript, format!("{row}\n")).unwrap();
    // Create a sessions directory with one entry so launch/clear-card scan enters the loop and observes the expired deadline.
    let state = root.join("state");
    fs::create_dir_all(state.join("sessions/other-session")).unwrap();

    let catalog = fresh_catalog(root, "claude");
    let listed = catalog.list("test", None, None, None, 25).unwrap();
    let session = listed.sessions.into_iter().next().unwrap();
    let reads = crate::provider_history::HistoryReadCache::default();

    // First read: expired deadline -> incomplete lookup -> keeps notice class, author unknown, not human_prompt, not cached.
    let expired = Instant::now() - Duration::from_secs(1);
    let normal = Instant::now() + Duration::from_secs(5);
    let incomplete_notices = history_images::native_notices::Bindings::load(
        Some(&state),
        &session,
        expired,
        &reads.live_notices,
    )
    .unwrap();
    assert!(incomplete_notices.incomplete());
    let first_page = reads
        .latest(&session, &incomplete_notices, 10, false, normal)
        .unwrap();
    assert_eq!(first_page.messages.len(), 1);
    assert_eq!(first_page.messages[0].role, "user");
    assert_eq!(first_page.messages[0].row_class, Some(RowClass::Notice));
    assert!(!first_page.messages[0].human_prompt);
    assert_eq!(
        first_page.messages[0].author,
        Some(Author::Uniform(TextAuthor::Unknown))
    );

    // Second read on the SAME cache with a normal deadline -> complete lookup -> user turn.
    let complete_notices = history_images::native_notices::Bindings::load(
        Some(&state),
        &session,
        normal,
        &reads.live_notices,
    )
    .unwrap();
    assert!(!complete_notices.incomplete());
    let second_page = reads
        .latest(&session, &complete_notices, 10, false, normal)
        .unwrap();
    assert_eq!(second_page.messages.len(), 1);
    assert_eq!(first_page.messages[0].id, second_page.messages[0].id);
    assert_eq!(second_page.messages[0].role, "user");
    assert_eq!(second_page.messages[0].row_class, None);
    assert!(second_page.messages[0].human_prompt);
    assert_eq!(
        second_page.messages[0].author,
        Some(Author::Uniform(TextAuthor::Unknown))
    );
}

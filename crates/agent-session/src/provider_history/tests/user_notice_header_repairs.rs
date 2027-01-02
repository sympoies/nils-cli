use super::*;
use crate::notice::launch::Lookup;
use crate::provider_history::history_images::author::{Author, TextAuthor};
use crate::provider_prompt::row_classes::RowClass;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const REPAIR_HEADER: &str =
    "<!-- agent-notice:v1 kind=dispatch.bootstrap source=fixture -->\n\nSynthetic bootstrap\n";

fn codex_record(
    id: &str,
    launch_id: &str,
    generation: u64,
    thread: Option<&str>,
) -> crate::SessionRecord {
    let mut val = serde_json::json!({
        "schema_version": crate::SESSION_DOCUMENT_VERSION,
        "id": id,
        "agent": "codex",
        "mode": "interactive",
        "title": id,
        "cwd": "/work/example",
        "tmux_session": format!("agent-session-{id}"),
        "prompt_file": null,
        "log_file": null,
        "created_at": "2026-09-01T00:00:00Z",
        "updated_at": "2026-09-01T00:00:00Z",
        "runtime": {
            "kind": "codex-app-server",
            "launch_id": launch_id,
            "generation": generation,
            "started_at": "2026-09-01T00:00:00Z",
            "tmux_session": format!("agent-session-{id}")
        }
    });
    if let Some(thread) = thread {
        val["provider_resume"] = serde_json::json!({
            "provider": "codex",
            "session_id": thread,
            "captured_at": "2026-09-01T00:00:01Z",
            "capture_method": "codex-user-prompt-submit-hook",
            "resume_args": ["resume", thread]
        });
    }
    serde_json::from_value(val).unwrap()
}

fn claude_record(id: &str, launch_id: &str, generation: u64, thread: &str) -> crate::SessionRecord {
    serde_json::from_value(serde_json::json!({
        "schema_version": crate::SESSION_DOCUMENT_VERSION,
        "id": id,
        "agent": "claude",
        "mode": "interactive",
        "title": id,
        "cwd": "/work/example",
        "tmux_session": format!("agent-session-{id}"),
        "prompt_file": null,
        "log_file": null,
        "created_at": "2026-09-01T00:00:00Z",
        "updated_at": "2026-09-01T00:00:00Z",
        "runtime": {
            "kind": "tmux",
            "launch_id": launch_id,
            "generation": generation,
            "started_at": "2026-09-01T00:00:00Z",
            "tmux_session": format!("agent-session-{id}")
        },
        "provider_resume": {
            "provider": "claude",
            "session_id": thread,
            "captured_at": "2026-09-01T00:00:00Z",
            "capture_method": "claude-explicit-session-id",
            "resume_args": ["--resume", thread]
        }
    }))
    .unwrap()
}

fn write_codex_file(path: &Path, thread: &str, rows: &[serde_json::Value]) {
    let meta = serde_json::json!({
        "type": "session_meta",
        "timestamp": "2026-09-01T00:00:00Z",
        "payload": {"id": thread, "cwd": "/work/example", "source": "cli", "timestamp": "2026-09-01T00:00:00Z"}
    });
    let mut out = format!("{meta}\n");
    for row in rows {
        out.push_str(&format!("{row}\n"));
    }
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, out).unwrap();
}

fn codex_user_row(text: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "response_item",
        "payload": {
            "type": "message",
            "role": "user",
            "content": [{"type": "input_text", "text": text}],
            "internal_chat_message_metadata_passthrough": {"content_item_kinds": ["user.text"]}
        }
    })
}

fn codex_event_row(text: &str, client_id: Option<&str>) -> serde_json::Value {
    let mut payload = serde_json::json!({
        "type": "user_message",
        "message": text,
        "images": [],
        "local_images": []
    });
    if let Some(cid) = client_id {
        payload["client_id"] = serde_json::json!(cid);
    }
    serde_json::json!({"type": "event_msg", "payload": payload})
}

#[test]
fn f1_unpinned_codex_launch_receipt_does_not_follow_new_conversation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let state = root.join("state");
    let context = crate::CliContext {
        state_dir: state.clone(),
        host: None,
    };
    let mut record = codex_record("f1-codex", "launch-1", 1, None);
    crate::ensure_private_dir(&crate::session_dir(&context, &record.id)).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    crate::notice::launch::submitted_notice(&context, &record, REPAIR_HEADER).unwrap();

    // Simulate `/new` without a card moving provider_resume to conversation B while receipt was never pinned.
    record.provider_resume = Some(crate::ProviderResume {
        provider: "codex".into(),
        session_id: "conv-b".into(),
        captured_at: "2026-09-01T00:00:02Z".into(),
        capture_method: "codex-user-prompt-submit-hook".into(),
        resume_args: vec!["resume".into(), "conv-b".into()],
        extra: BTreeMap::new(),
    });
    crate::write_session_record(&context, &record).unwrap();

    let transcript = root.join("provider/project/rollout-conv-b.jsonl");
    write_codex_file(&transcript, "conv-b", &[codex_user_row(REPAIR_HEADER)]);

    let catalog = fresh_catalog(root, "codex");
    let history_id = stable_history_id("codex", None, "conv-b");
    let page = catalog
        .messages_with_parts(
            &history_id,
            None,
            10,
            HistoryMessageDirection::Forward,
            false,
        )
        .unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].role, "user");
    assert_eq!(page.messages[0].row_class, None);
    assert!(page.messages[0].human_prompt);
    assert_eq!(
        page.messages[0].author,
        Some(Author::Uniform(TextAuthor::Unknown))
    );
}

#[test]
fn f2_pinned_launch_receipt_survives_resume_and_clear() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let state = root.join("state");
    let context = crate::CliContext {
        state_dir: state.clone(),
        host: None,
    };

    // 1. Codex: launch pinned to conv-a, then resumed (launch-2, gen 2) and cleared to conv-b.
    let mut codex = codex_record("f2-codex", "launch-1", 1, None);
    crate::ensure_private_dir(&crate::session_dir(&context, &codex.id)).unwrap();
    crate::write_session_record(&context, &codex).unwrap();
    crate::notice::launch::submitted_notice(&context, &codex, REPAIR_HEADER).unwrap();
    crate::notice::launch::bind_codex_session(&context, &codex, "codex-conv-a").unwrap();
    codex = codex_record("f2-codex", "launch-2", 2, Some("codex-conv-b"));
    crate::write_session_record(&context, &codex).unwrap();

    write_codex_file(
        &root.join("provider/project/rollout-a.jsonl"),
        "codex-conv-a",
        &[codex_user_row(REPAIR_HEADER)],
    );
    write_codex_file(
        &root.join("provider/project/rollout-b.jsonl"),
        "codex-conv-b",
        &[codex_user_row(REPAIR_HEADER)],
    );

    let codex_catalog = fresh_catalog(root, "codex");
    let codex_a = codex_catalog
        .messages_with_parts(
            &stable_history_id("codex", None, "codex-conv-a"),
            None,
            10,
            HistoryMessageDirection::Forward,
            false,
        )
        .unwrap();
    assert_eq!(codex_a.messages[0].role, "notice");
    assert_eq!(codex_a.messages[0].row_class, Some(RowClass::Notice));

    let codex_b = codex_catalog
        .messages_with_parts(
            &stable_history_id("codex", None, "codex-conv-b"),
            None,
            10,
            HistoryMessageDirection::Forward,
            false,
        )
        .unwrap();
    assert_eq!(codex_b.messages[0].role, "user");
    assert_eq!(codex_b.messages[0].row_class, None);

    // 2. Claude: launch bound to claude-conv-a, then resumed + cleared to claude-conv-b.
    let mut claude = claude_record("f2-claude", "launch-1", 1, "claude-conv-a");
    crate::ensure_private_dir(&crate::session_dir(&context, &claude.id)).unwrap();
    crate::write_session_record(&context, &claude).unwrap();
    crate::notice::launch::submitted_notice(&context, &claude, REPAIR_HEADER).unwrap();
    claude = claude_record("f2-claude", "launch-2", 2, "claude-conv-b");
    crate::write_session_record(&context, &claude).unwrap();

    let claude_dir = root.join("provider/claude-proj");
    fs::create_dir_all(&claude_dir).unwrap();
    for cid in ["claude-conv-a", "claude-conv-b"] {
        let row = serde_json::json!({
            "type": "user",
            "sessionId": cid,
            "isSidechain": false,
            "cwd": "/work/example",
            "message": {"role": "user", "content": REPAIR_HEADER}
        });
        fs::write(claude_dir.join(format!("{cid}.jsonl")), format!("{row}\n")).unwrap();
    }
    let claude_catalog = fresh_catalog(root, "claude");
    let claude_a = claude_catalog
        .messages_with_parts(
            &stable_history_id("claude", None, "claude-conv-a"),
            None,
            10,
            HistoryMessageDirection::Forward,
            false,
        )
        .unwrap();
    assert_eq!(claude_a.messages[0].role, "notice");
    assert_eq!(claude_a.messages[0].row_class, Some(RowClass::Notice));

    let claude_b = claude_catalog
        .messages_with_parts(
            &stable_history_id("claude", None, "claude-conv-b"),
            None,
            10,
            HistoryMessageDirection::Forward,
            false,
        )
        .unwrap();
    assert_eq!(claude_b.messages[0].role, "user");
    assert_eq!(claude_b.messages[0].row_class, None);
}

#[test]
fn f3_codex_launch_pair_excluded_from_last_prompt_until_typed_copy() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let state = root.join("state");
    let context = crate::CliContext {
        state_dir: state.clone(),
        host: None,
    };
    let record = codex_record("f3-codex", "launch-1", 1, None);
    crate::ensure_private_dir(&crate::session_dir(&context, &record.id)).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    crate::notice::launch::submitted_notice(&context, &record, REPAIR_HEADER).unwrap();
    crate::notice::launch::bind_codex_session(&context, &record, "f3-thread").unwrap();

    let transcript = root.join("provider/project/rollout-f3.jsonl");
    write_codex_file(
        &transcript,
        "f3-thread",
        &[
            codex_user_row(REPAIR_HEADER),
            codex_event_row(REPAIR_HEADER, None),
        ],
    );
    let binding = crate::notice::launch::binding_for_source(
        &state,
        "codex",
        "f3-thread",
        None,
        &transcript,
        Instant::now() + Duration::from_secs(5),
    )
    .found()
    .expect("bound launch");
    let source = crate::provider_prompt::ProviderPromptSource::for_history(
        "codex",
        "f3-thread",
        transcript.clone(),
    )
    .unwrap();
    let mut tracker = crate::provider_prompt::ProviderLastPromptTracker::open_source_unvalidated(
        source,
        Lookup::Found(binding),
        None,
        None,
        None,
    )
    .unwrap();
    let crate::provider_prompt::ProviderLastPromptRefresh::Current(initial) = tracker.refresh()
    else {
        panic!("expected current");
    };
    assert!(
        initial.is_none(),
        "bound Codex launch response + paired user_message must not set last_prompt"
    );

    // Append a later typed copy of the exact same text: MUST become last_prompt.
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&transcript)
        .unwrap();
    writeln!(file, "{}", codex_user_row(REPAIR_HEADER)).unwrap();
    writeln!(file, "{}", codex_event_row(REPAIR_HEADER, None)).unwrap();
    let crate::provider_prompt::ProviderLastPromptRefresh::Current(after) = tracker.refresh()
    else {
        panic!("expected current");
    };
    assert_eq!(after.map(|p| p.text), Some(REPAIR_HEADER.to_owned()));
}

#[test]
fn f4_codex_native_notice_paired_event_msg_excluded_from_previews() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let provider = "f4-codex-thread";
    let history = stable_history_id("codex", None, provider);
    let baseline = format!(
        "{}\n",
        serde_json::json!({"type":"session_meta","timestamp":"2026-09-01T00:00:00Z",
        "payload":{"id":provider,"cwd":"/work/example","source":"cli","timestamp":"2026-09-01T00:00:00Z"}})
    );
    let response = serde_json::json!({"type":"response_item","payload":{"type":"message",
        "role":"user","content":[{"type":"input_text","text":REPAIR_HEADER}],
        "internal_chat_message_metadata_passthrough":{"turn_id":"accepted-turn","content_item_kinds":["user.text"]}}}).to_string();
    let event = codex_event_row(REPAIR_HEADER, Some("agent-session-f4")).to_string();
    let transcript = root.join("provider/project/rollout-f4.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(&transcript, format!("{baseline}{response}\n{event}\n")).unwrap();

    let op = "44444444-4444-4444-8444-444444444444";
    let row_offset = baseline.len() as u64;
    let event_offset = row_offset + response.len() as u64 + 1;
    let claim = serde_json::json!({
        "schema_version": "agent-session.claude-notice-ledger.v1",
        "kind": "claim",
        "op": op,
        "history_id": history,
        "binding": {
            "launch": {"session_id": "f4", "incarnation": "r1", "generation": 1, "profile": null},
            "provider": "codex",
            "provider_session_id": provider
        },
        "codex": {"identity_sha256": "a".repeat(64), "client_message_id": "agent-session-f4"},
        "envelope_bytes": REPAIR_HEADER.len(),
        "envelope_sha256": digest(REPAIR_HEADER.as_bytes()),
        "original_budget_ms": 15000,
        "baseline": {"device": 0, "inode": 0, "eof": row_offset, "continuity_sha256": digest(baseline.as_bytes())}
    });
    let claim_bytes = claim.to_string();
    let terminal = serde_json::json!({
        "schema_version": "agent-session.claude-notice-ledger.v1",
        "kind": "terminal",
        "op": op,
        "claim_sha256": digest(claim_bytes.as_bytes()),
        "state": "submitted",
        "native_uuid": digest(response.as_bytes()),
        "row_offset": row_offset,
        "row_payload_sha256": digest(response.as_bytes()),
        "codex": {
            "event_offset": event_offset,
            "event_payload_sha256": digest(event.as_bytes()),
            "turn_id": "accepted-turn"
        },
        "envelope_sha256": digest(REPAIR_HEADER.as_bytes()),
        "timestamp": "2026-09-01T00:00:00Z",
        "confirmation_elapsed_ms": 10
    });
    let ledger_dir = root.join("state/history/claude-notices");
    fs::create_dir_all(&ledger_dir).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&ledger_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let ledger = ledger_dir.join("ledger.jsonl");
    fs::write(&ledger, format!("{claim_bytes}\n{terminal}\n")).unwrap();
    fs::set_permissions(&ledger, fs::Permissions::from_mode(0o600)).unwrap();

    let catalog = fresh_catalog(root, "codex");
    let listed = catalog.list("test", None, None, None, 25).unwrap();
    let session = listed.sessions.iter().find(|s| s.id == history).unwrap();
    assert_eq!(
        session.first_user_prompt_preview, None,
        "paired Codex user_message event must not become first preview"
    );
    assert_eq!(
        session.last_user_prompt_preview, None,
        "paired Codex user_message event must not become last preview"
    );
}

#[test]
fn f6_incremental_row_id_stays_stable_across_incomplete_to_complete_reclassification() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let provider_id = "f6-incremental-id";
    let dir = root.join("provider/project");
    fs::create_dir_all(&dir).unwrap();
    let row = serde_json::json!({
        "type": "user",
        "sessionId": provider_id,
        "cwd": "/work/example",
        "promptSource": "typed",
        "message": {"role": "user", "content": REPAIR_HEADER}
    });
    let transcript = dir.join(format!("{provider_id}.jsonl"));
    fs::write(&transcript, format!("{row}\n")).unwrap();
    let state = root.join("state");
    fs::create_dir_all(state.join("sessions/other-session")).unwrap();

    let catalog = fresh_catalog(root, "claude");
    let listed = catalog.list("test", None, None, None, 25).unwrap();
    let session = listed.sessions.into_iter().next().unwrap();
    let reads = crate::provider_history::HistoryReadCache::default();

    let expired = Instant::now() - Duration::from_secs(1);
    let incomplete = history_images::native_notices::Bindings::load(
        Some(&state),
        &session,
        expired,
        &reads.live_notices,
    );
    assert!(incomplete.incomplete());
    let mut file = fs::File::open(&transcript).unwrap();
    let len = file.metadata().unwrap().len();
    let first = history_images::read_messages_incremental_with_notices(
        &session,
        &mut file,
        len,
        0,
        65536,
        false,
        &incomplete,
    )
    .unwrap();
    assert_eq!(first.messages.len(), 1);
    assert_eq!(first.messages[0].row_class, Some(RowClass::Notice));

    let normal = Instant::now() + Duration::from_secs(5);
    let complete = history_images::native_notices::Bindings::load(
        Some(&state),
        &session,
        normal,
        &reads.live_notices,
    );
    assert!(!complete.incomplete());
    let mut file2 = fs::File::open(&transcript).unwrap();
    let second = history_images::read_messages_incremental_with_notices(
        &session, &mut file2, len, 0, 65536, false, &complete,
    )
    .unwrap();
    assert_eq!(second.messages.len(), 1);
    assert_eq!(second.messages[0].row_class, None);
    assert_eq!(
        first.messages[0].id, second.messages[0].id,
        "incremental row id must stay identical across incomplete->complete reclassification"
    );
}

#[test]
fn f8_exhausted_launch_scan_bound_returns_incomplete_not_missing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let state = root.join("state");
    let context = crate::CliContext {
        state_dir: state.clone(),
        host: None,
    };
    let record = claude_record("f8-claude", "launch-1", 1, "f8-thread");
    crate::ensure_private_dir(&crate::session_dir(&context, &record.id)).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    crate::notice::launch::submitted_notice(&context, &record, REPAIR_HEADER).unwrap();

    // Write > 1 MiB of non-user records before the real launch row.
    let transcript = root.join("provider/project/f8-thread.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let filler = serde_json::json!({
        "type": "system",
        "sessionId": "f8-thread",
        "note": "x".repeat(2048)
    })
    .to_string();
    let mut body = String::new();
    while body.len() <= 1024 * 1024 + 4096 {
        body.push_str(&filler);
        body.push('\n');
    }
    let launch_row = serde_json::json!({
        "type": "user",
        "sessionId": "f8-thread",
        "isSidechain": false,
        "cwd": "/work/example",
        "message": {"role": "user", "content": REPAIR_HEADER}
    });
    body.push_str(&format!("{launch_row}\n"));
    fs::write(&transcript, body).unwrap();

    let result = crate::notice::launch::binding_for_source(
        &state,
        "claude",
        "f8-thread",
        None,
        &transcript,
        Instant::now() + Duration::from_secs(5),
    );
    assert_eq!(
        result,
        Lookup::Incomplete,
        "exhausting the 1 MiB launch scan bound must return Incomplete, not Missing"
    );

    // True EOF without a matching user row still returns Missing.
    let short = root.join("provider/project/short.jsonl");
    fs::write(&short, format!("{filler}\n")).unwrap();
    let short_result = crate::notice::launch::binding_for_source(
        &state,
        "claude",
        "f8-thread",
        None,
        &short,
        Instant::now() + Duration::from_secs(5),
    );
    assert_eq!(short_result, Lookup::Missing);
}

#[test]
fn f5_incomplete_launch_lookup_keeps_live_tracker_pending_and_retries_on_both_providers() {
    for provider in ["claude", "codex"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let transcript = root.join(format!("transcript-{provider}.jsonl"));
        if provider == "claude" {
            let row = serde_json::json!({
                "type": "user",
                "sessionId": "f5-thread",
                "cwd": "/work/example",
                "promptSource": "typed",
                "message": {"role": "user", "content": REPAIR_HEADER}
            });
            fs::write(&transcript, format!("{row}\n")).unwrap();
        } else {
            write_codex_file(
                &transcript,
                "f5-thread",
                &[
                    codex_user_row(REPAIR_HEADER),
                    codex_event_row(REPAIR_HEADER, None),
                ],
            );
        }
        let source = crate::provider_prompt::ProviderPromptSource::for_history(
            provider,
            "f5-thread",
            transcript,
        )
        .unwrap();
        let mut tracker =
            crate::provider_prompt::ProviderLastPromptTracker::open_source_unvalidated(
                source.clone(),
                Lookup::Incomplete,
                None,
                None,
                None,
            )
            .unwrap();
        assert!(tracker.is_incomplete_lookup(), "{provider}");
        assert!(
            tracker.needs_launch_binding(),
            "{provider}: incomplete lookup must stay pending and retry"
        );
        assert!(
            matches!(
                tracker.cached_refresh(),
                crate::provider_prompt::ProviderLastPromptRefresh::Invalidated
            ),
            "{provider}: incomplete lookup must not return cached human prompt"
        );
        let crate::provider_prompt::ProviderLastPromptRefresh::Current(initial) = tracker.refresh()
        else {
            panic!("expected current");
        };
        assert!(
            initial.is_none(),
            "{provider}: incomplete lookup must not surface notice header as last_prompt"
        );

        // Once lookup completes as Missing, a reopened tracker surfaces the typed header as last_prompt.
        let mut complete =
            crate::provider_prompt::ProviderLastPromptTracker::open_source_unvalidated(
                source,
                Lookup::Missing,
                None,
                None,
                None,
            )
            .unwrap();
        assert!(!complete.is_incomplete_lookup(), "{provider}");
        let crate::provider_prompt::ProviderLastPromptRefresh::Current(after) = complete.refresh()
        else {
            panic!("expected current");
        };
        assert_eq!(
            after.map(|p| p.text),
            Some(REPAIR_HEADER.to_owned()),
            "{provider}"
        );
    }
}

#[test]
fn f7_codex_terminal_notice_receipt_binds_sent_row_and_keeps_typed_copy_as_user() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let state = root.join("state");
    let context = crate::CliContext {
        state_dir: state.clone(),
        host: None,
    };
    let thread_id = "f7-codex-tmux-thread";
    let record = codex_record("f7-codex-tmux", "launch-1", 1, Some(thread_id));
    crate::ensure_private_dir(&crate::session_dir(&context, &record.id)).unwrap();
    crate::write_session_record(&context, &record).unwrap();

    let transcript = root.join("provider/project/rollout-f7.jsonl");
    let meta = serde_json::json!({
        "type": "session_meta",
        "timestamp": "2026-09-01T00:00:00Z",
        "payload": {"id": thread_id, "cwd": "/work/example", "source": "cli", "timestamp": "2026-09-01T00:00:00Z"}
    })
    .to_string();
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(&transcript, format!("{meta}\n")).unwrap();

    // Capture baseline before terminal paste, then append sent row + paired event_msg.
    let mut baseline =
        crate::provider_prompt::native_notice::Baseline::pin(transcript.clone()).expect("baseline");
    use std::io::Write;
    {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        writeln!(file, "{}", codex_user_row(REPAIR_HEADER)).unwrap();
        writeln!(file, "{}", codex_event_row(REPAIR_HEADER, None)).unwrap();
    }
    crate::notice::terminal::confirm_and_save(
        &context,
        &record,
        &mut baseline,
        REPAIR_HEADER,
        Instant::now() + Duration::from_secs(5),
    );

    // Append an identical typed copy later in the same conversation.
    {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        writeln!(file, "{}", codex_user_row(REPAIR_HEADER)).unwrap();
        writeln!(file, "{}", codex_event_row(REPAIR_HEADER, None)).unwrap();
    }

    let catalog = fresh_catalog(root, "codex");
    let history_id = stable_history_id("codex", None, thread_id);
    let page = catalog
        .messages_with_parts(
            &history_id,
            None,
            10,
            HistoryMessageDirection::Forward,
            false,
        )
        .unwrap();
    assert_eq!(page.messages.len(), 2);
    // Sent terminal notice row -> notice.
    assert_eq!(page.messages[0].role, "notice");
    assert_eq!(page.messages[0].row_class, Some(RowClass::Notice));
    assert!(!page.messages[0].human_prompt);
    assert_eq!(page.messages[0].author, None);
    // Later identical typed copy -> ordinary user turn with author unknown.
    assert_eq!(page.messages[1].role, "user");
    assert_eq!(page.messages[1].row_class, None);
    assert!(page.messages[1].human_prompt);
    assert_eq!(
        page.messages[1].author,
        Some(Author::Uniform(TextAuthor::Unknown))
    );
}

#[test]
fn r2_codex_paired_event_appended_after_initial_lookup_is_bound_and_excluded() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let state = root.join("state");
    let context = crate::CliContext {
        state_dir: state.clone(),
        host: None,
    };
    let thread_id = "r2-pending-pair-thread";
    let record = codex_record("r2-codex", "launch-1", 1, None);
    crate::ensure_private_dir(&crate::session_dir(&context, &record.id)).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    crate::notice::launch::submitted_notice(&context, &record, REPAIR_HEADER).unwrap();
    crate::notice::launch::bind_codex_session(&context, &record, thread_id).unwrap();

    // Write response_item ONLY (no paired event_msg yet).
    let transcript = root.join("provider/project/rollout-r2.jsonl");
    write_codex_file(&transcript, thread_id, &[codex_user_row(REPAIR_HEADER)]);

    let initial = crate::notice::launch::binding_for_source(
        &state,
        "codex",
        thread_id,
        None,
        &transcript,
        Instant::now() + Duration::from_secs(5),
    )
    .found()
    .expect("bound row");
    assert!(initial.paired_event.is_none());
    assert!(
        initial.paired_pending,
        "EOF after response_item must mark paired_pending=true"
    );

    // Append the paired event_msg right after response_item.
    use std::io::Write;
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap(),
        "{}",
        codex_event_row(REPAIR_HEADER, None)
    )
    .unwrap();

    let after = crate::notice::launch::binding_for_source(
        &state,
        "codex",
        thread_id,
        None,
        &transcript,
        Instant::now() + Duration::from_secs(5),
    )
    .found()
    .expect("bound row after event");
    assert!(after.paired_event.is_some());
    assert!(!after.paired_pending);

    let catalog = fresh_catalog(root, "codex");
    let listed = catalog.list("test", None, None, None, 25).unwrap();
    let session = listed
        .sessions
        .iter()
        .find(|s| s.id == stable_history_id("codex", None, thread_id))
        .unwrap();
    assert_eq!(session.first_user_prompt_preview, None);
    assert_eq!(session.last_user_prompt_preview, None);
}

#[path = "notice_recovery.rs"]
mod recovery;

use super::*;
use pretty_assertions::assert_eq;
use std::io::Write;

const THREAD: &str = "recovery-thread";

fn fixture(root: &Path, provider: &str) -> (crate::CliContext, crate::SessionRecord, PathBuf) {
    let context = crate::CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    let path = root.join("provider/project/rollout-recovery-thread.jsonl");
    let record = if provider == "codex" {
        write_codex_file(&path, THREAD, &[]);
        codex_record("managed", "launch", 1, Some(THREAD))
    } else {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        claude_record("managed", "launch", 1, THREAD)
    };
    crate::ensure_private_dir(&crate::session_dir(&context, &record.id)).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    (context, record, path)
}

fn launch(root: &Path, provider: &str) -> (crate::CliContext, PathBuf) {
    let (context, mut record, mut path) = fixture(root, provider);
    if provider == "codex" {
        record.provider_resume = None;
        write_codex_file(
            &path,
            THREAD,
            &[
                codex_user_row(REPAIR_HEADER),
                codex_event_row(REPAIR_HEADER, None),
            ],
        );
    } else {
        path.set_file_name(format!("{THREAD}.jsonl"));
        let row = serde_json::json!({"type":"user","sessionId":THREAD,"isSidechain":false,"cwd":"/work/example","promptSource":"typed",
            "message":{"role":"user","content":REPAIR_HEADER}});
        fs::write(&path, format!("{row}\n")).unwrap();
    }
    crate::notice::launch::submitted_notice(&context, &record, REPAIR_HEADER).unwrap();
    if provider == "codex" {
        crate::notice::launch::bind_codex_session(&context, &record, THREAD).unwrap();
    }
    (context, path)
}

#[test]
fn notice_only_receipt_preserves_presentation() {
    for provider in ["claude", "codex"] {
        let temp = tempfile::tempdir().unwrap();
        let (context, _) = launch(temp.path(), provider);
        let dir = crate::session_dir(&context, "managed");
        let path = dir.join("launch-notice.json");
        let record = crate::load_session_record(&context, "managed").unwrap();
        let notice = serde_json::json!({
            "launch": crate::send::claude_notice::Launch::from_record(&record).unwrap(),
            "provider_session_id": THREAD, "kind": "dispatch.bootstrap", "source": "fixture",
            "bytes": REPAIR_HEADER.len(), "sha256": crate::send::claude_notice::sha256(REPAIR_HEADER.as_bytes())
        }).to_string();
        crate::write_private_file(&path, notice.as_bytes()).unwrap();
        let catalog = fresh_catalog(temp.path(), provider);
        let session = catalog
            .list("test", None, None, None, 25)
            .unwrap()
            .sessions
            .remove(0);
        let page = catalog
            .messages(&session.id, None, 10, HistoryMessageDirection::Forward)
            .unwrap();
        assert_eq!(page.messages[0].role, "notice");
        assert!(!page.messages[0].human_prompt);
        assert_eq!(session.first_user_prompt_preview, None);
        assert_eq!(session.last_user_prompt_preview, None);
        assert_eq!(session.prompt_preview, None);
        assert_eq!(fs::read_to_string(path).unwrap(), notice);
        assert!(!dir.join("initial-prompt.json").exists());
    }
}

#[test]
fn notice_only_receipt_cannot_replace_prompt_submission() {
    let temp = tempfile::tempdir().unwrap();
    let (context, path) = launch(temp.path(), "claude");
    let dir = crate::session_dir(&context, "managed");
    let notice = dir.join("launch-notice.json");
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&notice).unwrap()).unwrap();
    let lookup = || {
        crate::notice::launch::binding_for_source(
            &context.state_dir,
            "claude",
            THREAD,
            None,
            &path,
            Instant::now() + Duration::from_secs(2),
        )
    };
    // A missing state alone does not prove a notice-only launch.
    value.as_object_mut().unwrap().remove("state");
    crate::write_private_file(&notice, value.to_string().as_bytes()).unwrap();
    assert_eq!(lookup(), Lookup::Missing);
    let ordinary = dir.join("initial-prompt.json");
    fs::rename(&notice, &ordinary).unwrap();
    for key in ["provider", "schema_version", "kind", "source"] {
        value.as_object_mut().unwrap().remove(key);
    }
    let bytes = value.to_string();
    crate::write_private_file(&ordinary, bytes.as_bytes()).unwrap();
    assert_eq!(lookup(), Lookup::Missing);
    assert_eq!(fs::read_to_string(ordinary).unwrap(), bytes);
}

#[test]
fn recovery_f5_list_does_not_publish_unfiltered_headers_on_ledger_error() {
    for provider in ["claude", "codex"] {
        let temp = tempfile::tempdir().unwrap();
        let (context, _) = launch(temp.path(), provider);
        let ledger = context
            .state_dir
            .join("history/claude-notices/ledger.jsonl");
        crate::ensure_private_dir(ledger.parent().unwrap()).unwrap();
        fs::create_dir(&ledger).unwrap();
        let catalog = fresh_catalog(temp.path(), provider);
        let list = || {
            catalog
                .list("test", None, None, None, 25)
                .unwrap()
                .sessions
                .remove(0)
        };
        let session = list();
        assert_eq!(session.last_user_prompt_preview, None);
        assert_eq!(session.first_user_prompt_preview, None);
        assert_eq!(session.prompt_preview, None);
        fs::remove_file(crate::session_dir(&context, "managed").join("launch-notice.json"))
            .unwrap();
        // The same unbound input is provisional until the ledger recovers.
        assert_eq!(list().last_user_prompt_preview, None);
        let latest = || {
            catalog
                .messages(&session.id, None, 10, HistoryMessageDirection::Latest)
                .unwrap()
                .messages
                .remove(0)
        };
        let pending = latest();
        assert_eq!(pending.row_class, Some(RowClass::Notice));
        assert_eq!(pending.author, Some(Author::Uniform(TextAuthor::Unknown)));
        assert!(!pending.human_prompt);
        fs::remove_dir(ledger).unwrap();
        let resolved = latest();
        assert_eq!(resolved.id, pending.id);
        assert_eq!(resolved.row_class, None);
        assert!(resolved.human_prompt);
        assert_eq!(
            list().last_user_prompt_preview.as_deref(),
            Some(REPAIR_HEADER.trim())
        );
    }
}

#[test]
fn recovery_f6_applied_launch_id_survives_completed_lookup() {
    for provider in ["claude", "codex"] {
        let temp = tempfile::tempdir().unwrap();
        let (context, path) = launch(temp.path(), provider);
        let catalog = fresh_catalog(temp.path(), provider);
        let session = catalog
            .list("test", None, None, None, 25)
            .unwrap()
            .sessions
            .remove(0);
        let expired = history_images::native_notices::Bindings::load(
            Some(&context.state_dir),
            &session,
            Instant::now(),
            &catalog.history_reads.live_notices,
        );
        assert!(expired.incomplete());
        let mut file = fs::File::open(path).unwrap();
        let len = file.metadata().unwrap().len();
        let first = history_images::read_messages_incremental_with_notices(
            &session, &mut file, len, 0, 65536, false, &expired,
        )
        .unwrap();
        assert_eq!(first.messages[0].row_class, Some(RowClass::Notice));
        let applied = first.messages[0].id.clone();
        let second = catalog
            .incremental_messages(&session.id, None, 65536)
            .unwrap();
        assert_eq!(second.messages[0].role, "notice");
        assert_eq!(second.messages[0].id, applied);
        let replay = catalog
            .incremental_messages_with_applied_ids(&session.id, None, &[applied], 65536)
            .unwrap();
        assert!(replay.messages.is_empty());
    }
}

#[test]
fn recovery_f7_terminal_pair_arrives_after_confirmation_deadline() {
    let temp = tempfile::tempdir().unwrap();
    let (context, record, path) = fixture(temp.path(), "codex");
    let mut baseline = crate::provider_prompt::native_notice::Baseline::pin(path.clone()).unwrap();
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(file, "{}", codex_user_row(REPAIR_HEADER)).unwrap();
    crate::notice::terminal::confirm_and_save(
        &context,
        &record,
        &mut baseline,
        REPAIR_HEADER,
        Instant::now(),
    );
    let catalog = fresh_catalog(temp.path(), "codex");
    let latest = || {
        catalog
            .list("test", None, None, None, 25)
            .unwrap()
            .sessions
            .remove(0)
            .last_user_prompt_preview
    };
    use crate::provider_prompt::{
        ProviderLastPromptRefresh, ProviderLastPromptTracker, ProviderPromptSource,
    };
    let open = || {
        ProviderLastPromptTracker::open_source_unvalidated(
            ProviderPromptSource::for_history("codex", THREAD, path.clone()).unwrap(),
            Lookup::Missing,
            None,
            Some(context.state_dir.clone()),
            None,
        )
        .unwrap()
    };
    let mut live = open();
    assert_eq!(latest(), None);
    let event = codex_event_row(REPAIR_HEADER, None).to_string();
    write!(file, "{}", &event[..20]).unwrap();
    assert_eq!(latest(), None);
    writeln!(file, "{}", &event[20..]).unwrap();
    assert_eq!(latest(), None);
    assert!(matches!(
        live.refresh(),
        ProviderLastPromptRefresh::Current(None)
    ));
    assert!(matches!(
        open().refresh(),
        ProviderLastPromptRefresh::Current(None)
    ));
    writeln!(
        file,
        "{}\n{}",
        codex_user_row(REPAIR_HEADER),
        codex_event_row(REPAIR_HEADER, None)
    )
    .unwrap();
    assert_eq!(latest().as_deref(), Some(REPAIR_HEADER.trim()));
    assert!(
        matches!(live.refresh(),ProviderLastPromptRefresh::Current(Some(prompt)) if prompt.text == REPAIR_HEADER)
    );
}

#[test]
fn recovery_f11_terminal_limit_never_reports_partial_success() {
    let temp = tempfile::tempdir().unwrap();
    let (context, record, path) = fixture(temp.path(), "codex");
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    let text = format!("{REPAIR_HEADER}{}", "x".repeat(16_000));
    for _ in 0..70 {
        let offset = file.metadata().unwrap().len();
        let row = codex_user_row(&text).to_string();
        writeln!(file, "{row}").unwrap();
        crate::notice::terminal::save(
            &context,
            &record,
            &crate::notice::launch::BoundRow {
                offset,
                text: text.clone(),
                row_sha256: digest(row.as_bytes()),
                paired_event: None,
                paired_pending: false,
            },
        );
    }
    let lookup = crate::notice::terminal::bindings(
        &context.state_dir,
        "codex",
        THREAD,
        &path,
        Instant::now() + Duration::from_secs(5),
    );
    match lookup {
        Lookup::Found(rows) => assert_eq!(rows.len(), 70),
        Lookup::Incomplete => {}
        Lookup::Missing => panic!("receipts exist"),
    }
}

#[test]
fn claude_launch_row_preserves_exact_bytes_through_one_paste() {
    let prompt = REPAIR_HEADER.trim_end_matches('\n');
    let wrap = |text: &str| {
        format!("\n\n<pasted_content id=\"123a\">\n{text}</pasted_content id=\"123a\">\n")
    };
    let pasted = wrap(&format!("{prompt}\n"));
    for (first, claimed) in [
        (pasted.clone(), true),
        (wrap(prompt), true),
        (prompt.to_owned(), true),
        (format!("{prompt}\n"), false),
        (wrap(&format!("{prompt} \n")), false),
        (wrap(&format!("{prompt}\n\n")), false),
        (wrap(&pasted), false),
        (pasted.replacen("123a", "123b", 1), false),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (context, record, path) = fixture(temp.path(), "claude");
        crate::notice::launch::submitted_notice(&context, &record, prompt).unwrap();
        let row = |content: &str| {
            serde_json::json!({
                "type":"user", "sessionId":THREAD, "isSidechain":false, "cwd":"/work/example",
                "message":{"role":"user","content":content}
            })
        };
        fs::write(
            path.with_file_name(format!("{THREAD}.jsonl")),
            format!("{}\n{}\n", row(&first), row(prompt)),
        )
        .unwrap();
        let catalog = fresh_catalog(temp.path(), "claude");
        let id = stable_history_id("claude", None, THREAD);
        for direction in [
            HistoryMessageDirection::Forward,
            HistoryMessageDirection::Latest,
        ] {
            let page = catalog
                .messages_with_parts(&id, None, 10, direction, true)
                .unwrap();
            assert_eq!(page.messages.len(), 2);
            assert_eq!(
                page.messages[0].role,
                if claimed { "notice" } else { "user" }
            );
            if claimed {
                assert_eq!(page.messages[0].text, prompt);
            }
            assert_eq!(page.messages[1].role, "user");
            assert_eq!(
                page.messages[1].author,
                Some(Author::Uniform(TextAuthor::Unknown))
            );
            assert!(page.messages[1].human_prompt);
        }
    }
}

#[test]
fn codex_launch_row_cannot_drop_input_or_skip_a_mismatch() {
    let mut mixed = codex_user_row(REPAIR_HEADER);
    mixed["payload"]["content"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"type":"input_image","image_url":"fixture"}));
    mixed["payload"]["internal_chat_message_metadata_passthrough"]["content_item_kinds"] =
        serde_json::json!(["user.text", "user.image"]);
    let mut split = codex_user_row(REPAIR_HEADER.trim_end());
    split["payload"]["content"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"type":"input_text","text":""}));
    let mut missing = codex_user_row(REPAIR_HEADER);
    missing["payload"]["content"] = serde_json::Value::Null;
    for first in [mixed, split, missing, codex_user_row("different")] {
        let temp = tempfile::tempdir().unwrap();
        let (context, path) = launch(temp.path(), "codex");
        write_codex_file(&path, THREAD, &[first, codex_user_row(REPAIR_HEADER)]);
        let result = crate::notice::launch::binding_for_source(
            &context.state_dir,
            "codex",
            THREAD,
            None,
            &path,
            Instant::now() + Duration::from_secs(2),
        );
        assert_eq!(result, Lookup::Missing);
    }
}

#[test]
fn ordinary_initial_prompt_has_one_physical_origin_without_notice_presentation() {
    use crate::send::claude_notice::sha256;
    for provider in ["claude", "codex"] {
        let temp = tempfile::tempdir().unwrap();
        let (context, mut record, mut path) = fixture(temp.path(), provider);
        let dir = crate::session_dir(&context, &record.id);
        let marker = dir.join("initial-prompt.json");
        let prompt = REPAIR_HEADER;
        let row = if provider == "codex" {
            record.provider_resume = None;
            codex_user_row(prompt)
        } else {
            path.set_file_name(format!("{THREAD}.jsonl"));
            fs::write(&path, "").unwrap();
            serde_json::json!({"type":"user","sessionId":THREAD,"isSidechain":false,
                "cwd":"/work/example","message":{"role":"user","content":prompt}})
        };
        let submitted = serde_json::json!({
            "schema_version":"agent-session.initial-prompt.v1", "state":"submitted",
            "launch":crate::send::claude_notice::Launch::from_record(&record).unwrap(),
            "provider":provider, "provider_session_id":record.provider_resume.as_ref().map(|p| &p.session_id),
            "bytes":prompt.len(), "sha256":sha256(prompt.as_bytes())
        });
        crate::write_private_file(&marker, submitted.to_string().as_bytes()).unwrap();
        let read =
            || serde_json::from_slice::<serde_json::Value>(&fs::read(&marker).unwrap()).unwrap();
        let offset = fs::metadata(&path).unwrap().len();
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        write!(file, "{row}").unwrap();
        let lookup = |profile| {
            crate::notice::launch::binding_for_source(
                &context.state_dir,
                provider,
                THREAD,
                profile,
                &path,
                Instant::now() + Duration::from_secs(2),
            )
        };
        if provider == "codex" {
            let mut stale = record.clone();
            stale.runtime.as_mut().unwrap().generation += 1;
            crate::notice::launch::bind_codex_session(&context, &stale, "stale").unwrap();
            assert!(read()["provider_session_id"].is_null());
            for thread in [THREAD, THREAD, "other"] {
                crate::notice::launch::bind_codex_session(&context, &record, thread).unwrap();
            }
        }
        assert!(lookup(None).found().is_none());
        assert_eq!(read()["state"], "submitted");
        writeln!(file, "\n{row}").unwrap();
        assert_eq!(lookup(Some("other")), Lookup::Missing);
        assert_eq!(read()["state"], "submitted");
        let catalog = fresh_catalog(temp.path(), provider);
        let id = stable_history_id(provider, None, THREAD);
        let page = catalog
            .messages(&id, None, 10, HistoryMessageDirection::Forward)
            .unwrap();
        assert_eq!(page.messages.len(), 2);
        for message in &page.messages {
            assert_eq!(message.role, "user");
            assert_eq!(message.row_class, None);
            assert!(message.human_prompt);
        }
        let origin = read();
        assert_eq!(origin["state"], "accepted");
        assert_eq!(origin["provider_session_id"], THREAD);
        assert_eq!(origin["offset"], offset);
        assert_eq!(origin["row_sha256"], sha256(row.to_string().as_bytes()));
        assert!(origin.get("kind").is_none());
        assert_eq!(lookup(None), Lookup::Missing);
        assert_eq!(read(), origin);
    }
}

#[test]
fn initial_prompt_cannot_move_to_a_rewritten_first_frame() {
    for provider in ["claude", "codex"] {
        for accepted in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let (context, path) = launch(temp.path(), provider);
            let original = fs::read_to_string(&path).unwrap();
            let lookup = || {
                crate::notice::launch::binding_for_source(
                    &context.state_dir,
                    provider,
                    THREAD,
                    None,
                    &path,
                    Instant::now() + Duration::from_secs(2),
                )
            };
            if !accepted {
                fs::write(
                    &path,
                    original.replacen("Synthetic bootstrap", "Other input", 1),
                )
                .unwrap();
            }
            assert_eq!(lookup().found().is_some(), accepted);
            let marker = crate::session_dir(&context, "managed").join("launch-notice.json");
            let bytes = fs::read(&marker).unwrap();
            let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                value["state"],
                if accepted { "accepted" } else { "rejected" }
            );
            // Keep both the text and the physical offset. Only the JSON bytes change.
            fs::write(&path, original.replace("\"role\":", "\"role\": ")).unwrap();
            assert_eq!(lookup(), Lookup::Missing);
            assert_eq!(fs::read(&marker).unwrap(), bytes);
        }
    }
}

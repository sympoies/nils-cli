use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::io::Write;

#[test]
fn runtime_commands_are_live_display_rows_but_never_human_prompt_events() {
    for provider in [ProviderKind::Claude, ProviderKind::Codex] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("synthetic.jsonl");
        let initial = match provider {
            ProviderKind::Claude => {
                json!({"type":"user","sessionId":"synthetic","promptSource":"typed","message":{"role":"user","content":"human prompt"}})
            }
            ProviderKind::Codex => {
                json!({"type":"event_msg","payload":{"type":"user_message","message":"human prompt"}})
            }
        };
        fs::write(&path, format!("{initial}\n")).unwrap();
        let mut warm = ProviderLastPromptTracker::open_path(
            provider,
            "synthetic",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        for token in [
            "/compact", "/exit", "/quit", "/effort", "/model", "/usage", "/login", "/clear", "/new",
        ] {
            let text = format!("{token}\t keep 🌱 focus  ");
            let row = match provider {
                ProviderKind::Claude => {
                    json!({"type":"user","sessionId":"synthetic","message":{"role":"user","content":format!("<command-name>{token}</command-name>\n<command-message>{}</command-message>\n<command-args>\t keep 🌱 focus  </command-args>",token.trim_start_matches('/'))}})
                }
                ProviderKind::Codex => {
                    json!({"type":"event_msg","payload":{"type":"user_message","message":text}})
                }
            };
            let mut tail =
                ProviderPromptTail::open_path(provider, "synthetic", path.clone(), Duration::ZERO)
                    .unwrap();
            writeln!(
                fs::OpenOptions::new().append(true).open(&path).unwrap(),
                "{row}"
            )
            .unwrap();
            assert_eq!(tail.poll_submitted_prompts().unwrap(), Vec::<String>::new());
            let ProviderLastPromptRefresh::Current(Some(prompt)) = warm.refresh() else {
                panic!("current")
            };
            assert_eq!(prompt.text, "human prompt");
            let display = serde_json::to_value(warm.last_message().unwrap()).unwrap();
            assert_eq!(display["row_class"], "runtime_command");
            let expected = if provider == ProviderKind::Claude {
                format!("{token} \t keep 🌱 focus  ")
            } else {
                text
            };
            assert_eq!(display["text"], expected);
            let mut cold = ProviderLastPromptTracker::open_path(
                provider,
                "synthetic",
                path.clone(),
                Duration::ZERO,
            )
            .unwrap();
            assert_eq!(
                cold.refresh(),
                ProviderLastPromptRefresh::Current(Some(prompt))
            );
            assert_eq!(cold.last_message(), warm.last_message());
        }
    }
}

#[test]
fn compaction_card_preview_matches_history_summary_and_never_replaces_the_human_prompt() {
    for provider in [ProviderKind::Claude, ProviderKind::Codex] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("synthetic.jsonl");
        let initial = match provider {
            ProviderKind::Claude => {
                json!({"type":"user","sessionId":"synthetic","promptSource":"typed","message":{"role":"user","content":"human prompt"}})
            }
            ProviderKind::Codex => {
                json!({"type":"event_msg","payload":{"type":"user_message","message":"human prompt"}})
            }
        };
        fs::write(&path, format!("{initial}\n")).unwrap();
        let mut warm = ProviderLastPromptTracker::open_path(
            provider,
            "synthetic",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        for length in [65536, 65537] {
            let summary = format!(" {}", "🌱".repeat(length - 1));
            let rows = match provider {
                ProviderKind::Claude => vec![
                    json!({"type":"system","subtype":"compact_boundary"}),
                    json!({"type":"user","isCompactSummary":true,"message":{"role":"user","content":summary}}),
                ],
                ProviderKind::Codex => {
                    vec![json!({"type":"compacted","payload":{"message":summary}})]
                }
            };
            for row in rows {
                writeln!(
                    fs::OpenOptions::new().append(true).open(&path).unwrap(),
                    "{row}"
                )
                .unwrap();
            }
            let ProviderLastPromptRefresh::Current(Some(prompt)) = warm.refresh() else {
                panic!("current")
            };
            assert_eq!(prompt.text, "human prompt");
            let display = serde_json::to_value(warm.last_message().unwrap()).unwrap();
            assert_eq!(display["row_class"], "compaction");
            assert_eq!(
                display["text"],
                summary.chars().take(65536).collect::<String>()
            );
            assert_eq!(display["compaction"]["summary_truncated"], length > 65536);
            let mut cold = ProviderLastPromptTracker::open_path(
                provider,
                "synthetic",
                path.clone(),
                Duration::ZERO,
            )
            .unwrap();
            assert_eq!(
                cold.refresh(),
                ProviderLastPromptRefresh::Current(Some(prompt))
            );
            assert_eq!(cold.last_message(), warm.last_message());
        }
    }
}

#[test]
fn cold_and_warm_card_previews_wait_for_the_same_completed_compaction_record() {
    for provider in [ProviderKind::Claude, ProviderKind::Codex] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("synthetic.jsonl");
        let initial = match provider {
            ProviderKind::Claude => {
                json!({"type":"user","sessionId":"synthetic","message":{"role":"user","content":"human"}})
            }
            ProviderKind::Codex => {
                json!({"type":"event_msg","payload":{"type":"user_message","message":"human"}})
            }
        };
        fs::write(&path, format!("{initial}\n")).unwrap();
        let mut warm = ProviderLastPromptTracker::open_path(
            provider,
            "synthetic",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        let record = if provider == ProviderKind::Claude {
            writeln!(
                fs::OpenOptions::new().append(true).open(&path).unwrap(),
                "{}",
                json!({"type":"system","subtype":"compact_boundary"})
            )
            .unwrap();
            json!({"type":"user","isCompactSummary":true,"message":{"role":"user","content":"summary\n"}})
        } else {
            json!({"type":"compacted","payload":{"message":"summary\n"}})
        };
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(record.to_string().as_bytes())
            .unwrap();
        let mut cold = ProviderLastPromptTracker::open_path(
            provider,
            "synthetic",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        warm.refresh();
        cold.refresh();
        assert_eq!(cold.last_message(), warm.last_message());
        assert_eq!(warm.last_message().unwrap().text, "human");
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"\n")
            .unwrap();
        warm.refresh();
        cold.refresh();
        assert_eq!(cold.last_message(), warm.last_message());
        assert_eq!(warm.last_message().unwrap().text, "summary\n");
    }
}

#[test]
fn foreign_claude_records_cannot_replace_the_current_compaction_card() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("synthetic.jsonl");
    let opening =
        json!({"type":"user","sessionId":"synthetic","message":{"role":"user","content":"human"}});
    fs::write(&path, format!("{opening}\n")).unwrap();
    let mut warm = ProviderLastPromptTracker::open_path(
        ProviderKind::Claude,
        "synthetic",
        path.clone(),
        Duration::ZERO,
    )
    .unwrap();
    for key in ["sessionId", "session_id"] {
        let boundary =
            json!({"type":"system","subtype":"compact_boundary","sessionId":"synthetic"});
        let foreign = json!({"type":"user","isCompactSummary":true,key:"other","message":{"role":"user","content":"foreign"}});
        let summary = json!({"type":"user","isCompactSummary":true,"sessionId":"synthetic","message":{"role":"user","content":"current"}});
        for row in [
            boundary,
            foreign,
            summary,
            json!({"type":"system","subtype":"compact_boundary",key:"other"}),
        ] {
            writeln!(
                fs::OpenOptions::new().append(true).open(&path).unwrap(),
                "{row}"
            )
            .unwrap();
        }
        warm.refresh();
        let mut cold = ProviderLastPromptTracker::open_path(
            ProviderKind::Claude,
            "synthetic",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        cold.refresh();
        assert_eq!(cold.last_message(), warm.last_message());
        assert_eq!(warm.last_message().unwrap().text, "current");
    }
}

#[test]
fn codex_notice_submission_is_observable_without_a_human_prompt_event() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("synthetic.jsonl");
    let opening =
        json!({"type":"event_msg","payload":{"type":"user_message","message":"human prompt"}});
    fs::write(&path, format!("{opening}\n")).unwrap();
    let mut submissions = ProviderPromptTail::open_path(
        ProviderKind::Codex,
        "synthetic",
        path.clone(),
        Duration::ZERO,
    )
    .unwrap();
    let mut human_events = ProviderPromptTail::open_path(
        ProviderKind::Codex,
        "synthetic",
        path.clone(),
        Duration::ZERO,
    )
    .unwrap();
    let mut card = ProviderLastPromptTracker::open_path(
        ProviderKind::Codex,
        "synthetic",
        path.clone(),
        Duration::ZERO,
    )
    .unwrap();
    let encoded = crate::notice::NoticeEnvelope::new("mailbox.wake", "agent-session", None)
        .unwrap()
        .encode("Mailbox: agent-session message inbox")
        .unwrap();
    let text = encoded.as_str();
    let rows = [
        json!({"type":"event_msg","payload":{"type":"user_message","message":text}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
    ];
    for row in rows {
        writeln!(
            fs::OpenOptions::new().append(true).open(&path).unwrap(),
            "{row}"
        )
        .unwrap();
    }
    assert_eq!(submissions.poll_submitted_prompts().unwrap(), vec![text]);
    assert!(submissions.poll_submitted_prompts().unwrap().is_empty());
    assert!(human_events.poll().unwrap().is_empty());
    let ProviderLastPromptRefresh::Current(Some(prompt)) = card.refresh() else {
        panic!("current")
    };
    assert_eq!(prompt.text, "human prompt");
    let display = serde_json::to_value(card.last_message().unwrap()).unwrap();
    assert_eq!(display["row_class"], "notice");
    assert_eq!(display["text"], text);
    let internal = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["goal.internal_context"]}}});
    writeln!(
        fs::OpenOptions::new().append(true).open(&path).unwrap(),
        "{internal}"
    )
    .unwrap();
    assert!(submissions.poll_submitted_prompts().unwrap().is_empty());
    assert!(human_events.poll().unwrap().is_empty());
}

#[test]
fn notice_canonical_snapshot_does_not_replace_real_prompt() {
    let notice = "<!-- agent-notice:v1 kind=mailbox source=synthetic -->\n\nMailbox wake";
    let human = json!({"type":"user","sessionId":"synthetic","message":{"role":"user","content":"real prompt"}});
    let notice_row =
        json!({"type":"user","sessionId":"synthetic","message":{"role":"user","content":notice}});
    let snapshot = json!({"type":"last-prompt","sessionId":"synthetic","lastPrompt":notice});
    let transcript = format!(
        "{human}\n{}{snapshot}\n",
        format!("{notice_row}\n").repeat(40)
    );
    let (prompt, _, _) = extract_preview(
        transcript.as_bytes(),
        ProviderKind::Claude,
        "synthetic",
        true,
        None,
    );
    assert_eq!(prompt.unwrap().prompt, "real prompt");
}

#[test]
fn auto_compaction_attachments_do_not_end_the_summary_pairing_in_the_card_preview() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("synthetic.jsonl");
    let rows = [
        json!({"type":"user","sessionId":"synthetic","message":{"role":"user","content":"human"}}),
        json!({"type":"system","subtype":"compact_boundary","sessionId":"synthetic"}),
        json!({"type":"attachment","sessionId":"synthetic","attachment":{"type":"synthetic"}}),
        json!({"type":"attachment","sessionId":"synthetic","attachment":{"type":"synthetic"}}),
        json!({"type":"attachment","sessionId":"synthetic","attachment":{"type":"synthetic"}}),
        json!({"type":"user","isCompactSummary":true,"sessionId":"synthetic","message":{"role":"user","content":"auto summary"}}),
    ];
    let body = rows
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    fs::write(&path, body).unwrap();
    let mut tracker = ProviderLastPromptTracker::open_path(
        ProviderKind::Claude,
        "synthetic",
        path,
        Duration::ZERO,
    )
    .unwrap();
    tracker.refresh();
    let display = serde_json::to_value(tracker.last_message().unwrap()).unwrap();
    assert_eq!(display["row_class"], "compaction");
    assert_eq!(display["text"], "auto summary");
}

#[test]
fn a_human_queued_prompt_ends_the_summary_pairing_in_the_card_preview() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("synthetic.jsonl");
    let rows = [
        json!({"type":"user","sessionId":"synthetic","message":{"role":"user","content":"human"}}),
        json!({"type":"system","subtype":"compact_boundary","sessionId":"synthetic"}),
        json!({"type":"attachment","sessionId":"synthetic","attachment":{"type":"queued_command","commandMode":"prompt","origin":{"kind":"human"},"prompt":"queued human"}}),
        json!({"type":"user","isCompactSummary":true,"sessionId":"synthetic","message":{"role":"user","content":"late summary"}}),
    ];
    let body = rows
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    fs::write(&path, body).unwrap();
    let mut tracker = ProviderLastPromptTracker::open_path(
        ProviderKind::Claude,
        "synthetic",
        path,
        Duration::ZERO,
    )
    .unwrap();
    tracker.refresh();
    let display = serde_json::to_value(tracker.last_message().unwrap()).unwrap();
    assert_ne!(display["row_class"], "compaction");
    assert_eq!(display["text"], "queued human");
}

#[test]
fn shell_command_rows_are_display_rows_but_never_human_prompt_events() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("synthetic.jsonl");
    let initial = json!({"type":"user","sessionId":"synthetic","promptSource":"typed","message":{"role":"user","content":"human prompt"}});
    fs::write(&path, format!("{initial}\n")).unwrap();
    let mut warm = ProviderLastPromptTracker::open_path(
        ProviderKind::Claude,
        "synthetic",
        path.clone(),
        Duration::ZERO,
    )
    .unwrap();
    let rows = [
        (
            "<bash-input>ls -la</bash-input>",
            "ls -la",
            json!({"phase":"input","command":"ls -la"}),
        ),
        (
            "<bash-stdout>total 0\n</bash-stdout><bash-stderr>warn\n</bash-stderr>",
            "",
            json!({"phase":"output","stdout":"total 0\n","stderr":"warn\n","truncated":false}),
        ),
        (
            "<bash-stdout></bash-stdout><bash-stderr>boom</bash-stderr>",
            "",
            json!({"phase":"output","stdout":"","stderr":"boom","truncated":false}),
        ),
        (
            "<bash-stdout></bash-stdout><bash-stderr></bash-stderr>",
            "",
            json!({"phase":"output","stdout":"","stderr":"","truncated":false}),
        ),
    ];
    for (content, text, object) in rows {
        let row = json!({"type":"user","sessionId":"synthetic","message":{"role":"user","content":content}});
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Claude,
            "synthetic",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        writeln!(
            fs::OpenOptions::new().append(true).open(&path).unwrap(),
            "{row}"
        )
        .unwrap();
        assert_eq!(tail.poll_submitted_prompts().unwrap(), Vec::<String>::new());
        let ProviderLastPromptRefresh::Current(Some(prompt)) = warm.refresh() else {
            panic!("current")
        };
        assert_eq!(prompt.text, "human prompt");
        let display = serde_json::to_value(warm.last_message().unwrap()).unwrap();
        assert_eq!(display["role"], "user");
        assert_eq!(display["row_class"], "shell_command");
        assert_eq!(display["text"], text);
        assert_eq!(display["shell_command"], object);
        let mut cold = ProviderLastPromptTracker::open_path(
            ProviderKind::Claude,
            "synthetic",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        assert_eq!(
            cold.refresh(),
            ProviderLastPromptRefresh::Current(Some(prompt))
        );
        assert_eq!(cold.last_message(), warm.last_message());
    }
}

/// Documented gap (history-row-classes-v1, "Claude shell-escape rows"): a busy-session
/// `!cmd` is a bare `queue-operation` enqueue, so it still counts as a human queued prompt.
/// The later `<bash-input>` row is not a prompt event. No heuristic ties the two.
#[test]
fn busy_enqueue_of_shell_command_is_a_documented_gap() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("synthetic.jsonl");
    let initial = json!({"type":"user","sessionId":"synthetic","promptSource":"typed","message":{"role":"user","content":"human prompt"}});
    fs::write(&path, format!("{initial}\n")).unwrap();
    let mut tail = ProviderPromptTail::open_path(
        ProviderKind::Claude,
        "synthetic",
        path.clone(),
        Duration::ZERO,
    )
    .unwrap();
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(
        file,
        "{}",
        json!({"type":"queue-operation","operation":"enqueue","sessionId":"synthetic","content":"ls"})
    )
    .unwrap();
    assert_eq!(tail.poll_queued_prompts().unwrap(), vec!["ls".to_owned()]);
    writeln!(
        file,
        "{}",
        json!({"type":"user","sessionId":"synthetic","message":{"role":"user","content":"<bash-input>ls</bash-input>"}})
    )
    .unwrap();
    assert_eq!(tail.poll_submitted_prompts().unwrap(), Vec::<String>::new());
}

/// The shell-escape class only reclassifies Claude `type: "user"` rows. A queue enqueue, a human
/// `queued_command` attachment and the `last-prompt` marker whose text is exactly shell markup
/// keep their queued-prompt admission, so a prompt typed with that literal text during a busy
/// turn is still accepted.
#[test]
fn exact_shell_markup_in_a_queue_record_stays_a_queued_prompt() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("synthetic.jsonl");
    let initial = json!({"type":"user","sessionId":"synthetic","promptSource":"typed","message":{"role":"user","content":"human prompt"}});
    fs::write(&path, format!("{initial}\n")).unwrap();
    let mut tail = ProviderPromptTail::open_path(
        ProviderKind::Claude,
        "synthetic",
        path.clone(),
        Duration::ZERO,
    )
    .unwrap();
    let input = "<bash-input>ls</bash-input>";
    let output = "<bash-stdout>a</bash-stdout><bash-stderr></bash-stderr>";
    let enqueue = json!({"type":"queue-operation","operation":"enqueue","sessionId":"synthetic","content":input});
    writeln!(
        fs::OpenOptions::new().append(true).open(&path).unwrap(),
        "{enqueue}"
    )
    .unwrap();
    assert_eq!(tail.poll_queued_prompts().unwrap(), vec![input.to_owned()]);
    let queued_prompt = |value: &Value| {
        parse_claude_enqueued_prompt_value(value, "synthetic").map(|prompt| prompt.prompt)
    };
    assert_eq!(queued_prompt(&enqueue), Some(input.to_owned()));
    let attachment = json!({"type":"attachment","sessionId":"synthetic","attachment":{"type":"queued_command","commandMode":"prompt","origin":{"kind":"human"},"prompt":output}});
    assert_eq!(queued_prompt(&attachment), Some(output.to_owned()));
    let marker = json!({"type":"last-prompt","sessionId":"synthetic","lastPrompt":input});
    assert_eq!(
        parse_claude_last_prompt_value(&marker, "synthetic").map(|prompt| prompt.prompt),
        Some(input.to_owned())
    );
}

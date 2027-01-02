#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sessions_list_reports_explicit_last_prompt_state_during_recovery() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let state_dir = tmp.path().join("state");
    let codex_home = tmp.path().join("codex-home");
    let transcript = codex_home.join("sessions/2026/07/session.jsonl");
    std::fs::create_dir_all(transcript.parent().expect("transcript parent"))
        .expect("transcript dir");
    let provider_id = "list-background-recovery";
    let metadata = format!(
        "{}\n",
        json!({
            "type":"session_meta",
            "payload":{
                "id":provider_id,
                "session_id":provider_id,
                "cwd":"/tmp",
                "source":"cli",
                "timestamp":"2099-01-01T00:00:00Z"
            }
        })
    );
    let prompt_line = |text: &str| {
        format!(
            "{}\n",
            json!({
                "type":"event_msg",
                "payload":{"type":"user_message","message":text}
            })
        )
    };
    let assistant_line = |text: &str| {
        format!(
            "{}\n",
            json!({
                "type":"event_msg",
                "payload":{"type":"agent_message","message":text}
            })
        )
    };
    std::fs::write(
        &transcript,
        format!("{metadata}{}", prompt_line("cold prompt")),
    )
    .expect("transcript");
    let _codex_home = EnvGuard::set(&lock, "CODEX_HOME", codex_home.to_str().unwrap());
    seed_session_with_runtime(&state_dir, "prompt-list", "codex", "hs-prompt-list");
    let record_path = state_dir.join("sessions/prompt-list/session.json");
    let mut record: Value =
        serde_json::from_slice(&std::fs::read(&record_path).expect("session record"))
            .expect("session json");
    record["provider_resume"] = json!({
        "provider":"codex",
        "session_id":provider_id,
        "captured_at":"2099-01-01T00:00:00Z",
        "capture_method":"codex-explicit-session-id",
        "resume_args":["resume", provider_id]
    });
    std::fs::write(
        &record_path,
        serde_json::to_vec_pretty(&record).expect("session json"),
    )
    .expect("session record");
    let tmux = executable(
        &tmp.path().join("tmux"),
        "#!/bin/sh\n[ \"$1\" = list-panes ] || exit 1\nprintf 'hs-prompt-list|1|99|$1|100|%%1|77|0|0\\n'\n",
    );
    let state = state(&state_dir, Some(TOKEN), tmux);
    let persisted =
        load_session_record(&state.context, "prompt-list").expect("persisted prompt-list session");
    assert!(
        state
            .provider_prompt_discovery
            .resolve_source(&persisted)
            .await
            .is_some(),
        "the HTTP fixture must provide one exact transcript identity"
    );

    let (status, first) = call(router(state.clone()), get("/sessions")).await;
    assert_eq!(status, StatusCode::OK, "body={first}");
    assert_eq!(
        first["data"]["sessions"][0]["status"], "running",
        "the fixture must enter prompt enrichment: body={first}"
    );
    assert!(
        first["data"]["sessions"][0]
            .as_object()
            .is_some_and(|session| !session.contains_key("last_prompt")),
        "the first response must not wait for or expose partial cold recovery"
    );
    assert_eq!(
        first["data"]["sessions"][0]["last_prompt_state"], "pending",
        "cold recovery must be distinguishable from an authoritative empty prompt"
    );
    let initial_continuity = first["data"]["sessions"][0]["last_prompt_continuity"]
        .as_str()
        .expect("eligible prompt state must include an opaque continuity token")
        .to_string();
    let cold = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (_, body) = call(router(state.clone()), get("/sessions")).await;
            if let Some(text) = body["data"]["sessions"][0]["last_prompt"]["text"].as_str() {
                assert_eq!(
                    body["data"]["sessions"][0]["last_prompt_state"], "current",
                    "a caught-up preview must be marked current"
                );
                break text.to_string();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("cold prompt warmup");
    assert_eq!(cold, "cold prompt");

    OpenOptions::new()
        .append(true)
        .open(&transcript)
        .expect("append transcript")
        .write_all(assistant_line("output without a new user prompt").as_bytes())
        .expect("append output-only record");
    let (_, output_catching_up) = call(router(state.clone()), get("/sessions")).await;
    assert_eq!(
        output_catching_up["data"]["sessions"][0]["last_prompt_state"],
        "current"
    );
    assert_eq!(
        output_catching_up["data"]["sessions"][0]["last_message"]["role"],
        "assistant"
    );
    assert_eq!(
        output_catching_up["data"]["sessions"][0]["last_message"]["text"],
        "output without a new user prompt"
    );
    let unchanged = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (_, body) = call(router(state.clone()), get("/sessions")).await;
            if body["data"]["sessions"][0]["last_prompt_state"] == "current" {
                break body["data"]["sessions"][0]["last_prompt"]["text"]
                    .as_str()
                    .map(ToString::to_string);
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("output-only catch-up");
    assert_eq!(unchanged.as_deref(), Some("cold prompt"));

    for text in ["mid-turn request", "later request"] {
        OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap()
            .write_all(prompt_line(text).as_bytes())
            .unwrap();
        let (_, body) = call(router(state.clone()), get("/sessions")).await;
        let session = &body["data"]["sessions"][0];
        assert_eq!(body["data"]["capabilities"]["last_message"], true);
        assert_eq!(session["last_prompt_state"], "current");
        assert_eq!(session["last_prompt"]["text"], text);
        assert_eq!(session["last_message"]["text"], text);
        assert_eq!(session["last_message"]["role"], "user");
    }

    OpenOptions::new()
        .append(true)
        .open(&transcript)
        .expect("append transcript")
        .write_all(
            format!(
                "{}\n{}",
                " ".repeat(1024 * 1024),
                prompt_line("appended prompt")
            )
            .as_bytes(),
        )
        .expect("append backlog and prompt");
    let (_, catching_up) = call(router(state.clone()), get("/sessions")).await;
    assert!(
        catching_up["data"]["sessions"][0]
            .as_object()
            .is_some_and(|session| !session.contains_key("last_prompt")),
        "known unread backlog must omit rather than expose the stale cached prompt"
    );
    assert_eq!(
        catching_up["data"]["sessions"][0]["last_prompt_state"], "pending",
        "known append backlog must preserve the explicit pending state"
    );
    let appended = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (_, body) = call(router(state.clone()), get("/sessions")).await;
            if let Some(text) = body["data"]["sessions"][0]["last_prompt"]["text"].as_str() {
                assert_eq!(
                    body["data"]["sessions"][0]["last_prompt_state"], "current",
                    "the refreshed preview must return to current"
                );
                break text.to_string();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("append catch-up");
    assert_eq!(appended, "appended prompt");

    let recovery_hold = state
        .provider_prompt_discovery
        .recovery_permits
        .clone()
        .acquire_many_owned(PROVIDER_PROMPT_RECOVERY_MAX_CONCURRENT_SCANS as u32)
        .await
        .expect("hold recovery permits");
    OpenOptions::new()
        .append(true)
        .open(&transcript)
        .expect("append transcript")
        .write_all(
            format!(
                "{}\n{}",
                " ".repeat(1024 * 1024),
                assistant_line("output before replacement")
            )
            .as_bytes(),
        )
        .expect("append pre-replacement output");
    let (_, replacement_pending) = call(router(state.clone()), get("/sessions")).await;
    assert_eq!(
        replacement_pending["data"]["sessions"][0]["last_prompt_state"], "pending",
        "the controlled background catch-up must start pending"
    );
    std::fs::write(&transcript, &metadata).expect("replace transcript without a prompt");
    drop(recovery_hold);
    let key = ProviderPromptDiscoveryKey::from_record(&persisted).expect("discovery key");
    let slot = state
        .provider_prompt_discovery
        .entries
        .lock()
        .await
        .get(&key)
        .cloned()
        .expect("discovery slot");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if slot.lock().await.last_prompt_invalidated {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("background invalidation");
    let rediscovery_hold = state
        .provider_prompt_discovery
        .recovery_permits
        .clone()
        .acquire_many_owned(PROVIDER_PROMPT_RECOVERY_MAX_CONCURRENT_SCANS as u32)
        .await
        .expect("hold rediscovery permits");
    let (_, unavailable) = call(router(state.clone()), get("/sessions")).await;
    assert_eq!(
        unavailable["data"]["sessions"][0]["last_prompt_state"], "unavailable",
        "continuity loss must invalidate the old preview before rediscovery"
    );
    let invalidated_continuity = unavailable["data"]["sessions"][0]["last_prompt_continuity"]
        .as_str()
        .expect("unavailable projection must retain the opaque fence");
    assert_ne!(
        invalidated_continuity, initial_continuity,
        "continuity loss must rotate the consumer retention fence"
    );
    assert!(
        unavailable["data"]["sessions"][0]
            .as_object()
            .is_some_and(|session| !session.contains_key("last_prompt")
                && !session.contains_key("last_message")),
        "an unavailable source must not expose the old prompt"
    );
    let (_, still_unavailable) = call(router(state.clone()), get("/sessions")).await;
    assert_eq!(
        still_unavailable["data"]["sessions"][0]["last_prompt_state"], "unavailable",
        "every caller must see unavailable until authoritative recovery completes"
    );
    drop(rediscovery_hold);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = slot.lock().await;
            if !state.last_prompt_in_flight && state.last_prompt_invalidated {
                break;
            }
            drop(state);
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("background recovery before an authoritative response");
    OpenOptions::new()
        .append(true)
        .open(&transcript)
        .expect("append transcript")
        .write_all(assistant_line("output after unobserved recovery").as_bytes())
        .expect("append after unobserved recovery");
    let (_, appended_before_current_response) = call(router(state.clone()), get("/sessions")).await;
    assert_eq!(
        appended_before_current_response["data"]["sessions"][0]["last_prompt_state"], "current",
        "bounded warm catch-up can authoritatively expose recovered state"
    );
    let current_empty = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (_, body) = call(router(state.clone()), get("/sessions")).await;
            if body["data"]["sessions"][0]["last_prompt_state"] == "current" {
                break body;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("empty transcript recovery");
    assert!(
        current_empty["data"]["sessions"][0]
            .as_object()
            .is_some_and(|session| !session.contains_key("last_prompt")),
        "current without a prompt authoritatively represents an empty transcript"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_large_claude_list_refresh_recovers_real_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let mut record = provider_discovery_record("large-preview", "synthetic-runtime", "launch", 1);
    let provider_id = record.provider_resume.as_ref().unwrap().session_id.clone();
    let old_config = tmp.path().join("account-a");
    let new_config = tmp.path().join("account-b");
    for config in [&old_config, &new_config] {
        fs::create_dir_all(config.join("projects/project")).unwrap();
    }
    let old_path = old_config.join(format!("projects/project/{provider_id}.jsonl"));
    let new_path = new_config.join(format!("projects/project/{provider_id}.jsonl"));
    let mut file = fs::File::create(&old_path).unwrap();
    writeln!(
        file,
        "{}",
        json!({"type":"user", "sessionId":provider_id, "cwd":"/repo",
        "promptSource":"typed", "message":{"role":"user", "content":"initial request"}})
    )
    .unwrap();
    // The real prompt is inside the existing cold window of a transcript that
    // exceeds it; synthetic provider traffic and notices follow the prompt.
    writeln!(
        file,
        "{}",
        json!({"type":"progress", "padding":"x".repeat(
        crate::provider_prompt::MAX_LAST_PROMPT_RECOVERY_BYTES + 1024)})
    )
    .unwrap();
    writeln!(
        file,
        "{}",
        json!({"type":"user", "sessionId":provider_id,
        "promptSource":"typed", "message":{"role":"user", "content":"latest real request"}})
    )
    .unwrap();
    let notice = json!({"type":"user", "sessionId":provider_id, "promptSource":"system",
        "message":{"role":"user", "content":format!(
            "<!-- agent-notice:v1 kind=mailbox.wake source=agent-session -->\n{}", "x".repeat(64 * 1024))}});
    for _ in 0..180 {
        writeln!(file, "{notice}").unwrap();
    }
    drop(file);
    fs::hard_link(&old_path, &new_path).unwrap();
    record.runtime.as_mut().unwrap().extra.insert(
        "agent_profile_provider_config_dir".into(),
        json!(old_config),
    );
    let old_source = ProviderPromptTail::resolve_source(&record).unwrap();
    let mut tracker = ProviderLastPromptTracker::open_source(old_source.clone()).unwrap();
    let ProviderLastPromptRefresh::Current(Some(prompt)) = tracker.refresh() else {
        panic!("the required shape alone should recover within the existing bounds");
    };
    assert_eq!(prompt.text, "latest real request");

    let key = ProviderPromptDiscoveryKey::from_record(&record).unwrap();
    let tracker_cell = Arc::new(StdMutex::new(Some(tracker)));
    let slot = Arc::new(tokio::sync::Mutex::new(ProviderPromptDiscoverySlot {
        source: Some(old_source),
        last_prompt_tracker: tracker_cell.clone(),
        ..Default::default()
    }));
    let registry = Arc::new(ProviderPromptDiscoveryRegistry::default());
    registry
        .entries
        .lock()
        .await
        .insert(key.clone(), slot.clone());
    // Switch the configured path in place while retaining the same file.
    record.runtime.as_mut().unwrap().extra.insert(
        "agent_profile_provider_config_dir".into(),
        json!(new_config),
    );
    assert_eq!(
        ProviderPromptDiscoveryKey::from_record(&record).unwrap(),
        key
    );
    let new_source = ProviderPromptTail::resolve_source(&record).unwrap();
    assert_eq!(new_source.path(), new_path);
    assert!(new_source.validated_path().is_some());
    writeln!(
        fs::OpenOptions::new().append(true).open(&new_path).unwrap(),
        "{notice}"
    )
    .unwrap();

    // Hold the tracker to deterministically cancel a list request while its
    // bounded cached refresh is awaiting blocking work, without timing sleeps.
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let held_cell = tracker_cell.clone();
    let held = tokio::task::spawn_blocking(move || {
        let _guard = held_cell.lock().unwrap();
        locked_tx.send(()).unwrap();
        let _ = released.recv();
    });
    locked_rx.await.unwrap();
    let request = tokio::spawn({
        let registry = registry.clone();
        let record = record.clone();
        async move { registry.last_prompt_projection(&record, None).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while !slot.lock().await.last_prompt_in_flight {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("refresh started");
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    drop(release);
    held.await.unwrap();

    let recovered = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let projection = registry.last_prompt_projection(&record, None).await.unwrap();
            if projection.state == LastPromptState::Current {
                break projection;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("a cancelled list refresh must not strand the preview pending");
    assert_eq!(recovered.prompt.unwrap().text, "latest real request");
}

/// A tracker can open between the native record move and the clear writing its card
/// receipt; it must pick the receipt up instead of showing the card as the last prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tracker_opened_before_the_clear_card_receipt_rebinds_when_it_appears() {
    const CARD: &str = "Synthetic reset card\n\nSecond paragraph.\n";
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let state_dir = tmp.path().join("state");
    let transcript = tmp.path().join("prompt.jsonl");
    let record = provider_discovery_record("card-rebind", "hs-card-rebind", "launch-card-rebind", 1);
    let row = json!({"type":"user","sessionId":record.id,"isSidechain":false,
        "promptSource":"typed","uuid":"card","message":{"role":"user","content":CARD}});
    std::fs::write(&transcript, format!("{row}\n")).expect("transcript");
    let registry = Arc::new(
        ProviderPromptDiscoveryRegistry::with_resolver_and_tracker_opener(
            {
                let transcript = transcript.clone();
                move |record| {
                    Some(ProviderPromptSource::test_path(
                        ProviderKind::Claude,
                        record.id.clone(),
                        transcript.clone(),
                    ))
                }
            },
            ProviderLastPromptTracker::open_source_unvalidated,
        ),
    );
    let current = |expect_card: bool| {
        let registry = registry.clone();
        let record = record.clone();
        let state_dir = state_dir.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let projection = registry
                        .last_prompt_projection(&record, Some(&state_dir))
                        .await
                        .unwrap();
                    let shown = projection.prompt.is_none();
                    if projection.state == LastPromptState::Current && shown == expect_card {
                        break projection;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("preview settles")
        }
    };
    let before = current(false).await;
    assert_eq!(before.prompt.unwrap().text, CARD);

    let provider_id = record.provider_resume.as_ref().unwrap().session_id.clone();
    let dir = state_dir.join("sessions").join(&record.id).join("clear-cards");
    crate::ensure_private_dir(&dir).unwrap();
    crate::write_private_file(
        &dir.join(format!("{provider_id}.json")),
        json!({"schema_version":"agent-session.clear-card.v1","clear_id":"clear",
            "provider":"claude","provider_session_id":provider_id,"bytes":CARD.len(),
            "sha256":crate::send::claude_notice::sha256(CARD.as_bytes())})
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let after = current(true).await;
    let message = after.message.expect("card is the last message");
    assert_eq!(message.role, "notice");
    assert_eq!(message.row_class, Some(crate::provider_prompt::row_classes::RowClass::Notice));
}

#[tokio::test]
async fn r1_codex_ledger_and_terminal_notice_pairs_excluded_in_serve_projection_until_typed_copy() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    const NOTICE: &str =
        "<!-- agent-notice:v1 kind=mailbox.wake source=agent-session -->\n\nSynthetic wake\n";
    let temp = tempfile::tempdir().expect("temp dir");
    let state_dir = temp.path().join("state");
    let transcript = temp.path().join("rollout-r1.jsonl");
    let thread_id = "r1-codex-thread";
    let history_id = crate::provider_history::stable_history_id("codex", None, thread_id);

    let mut record = provider_discovery_record("r1-codex", "hs-r1-codex", "launch-r1", 1);
    record.agent = "codex".into();
    record.provider_resume = Some(crate::ProviderResume {
        provider: "codex".into(),
        session_id: thread_id.into(),
        captured_at: "2026-09-01T00:00:00Z".into(),
        capture_method: "codex-user-prompt-submit-hook".into(),
        resume_args: vec!["resume".into(), thread_id.into()],
        extra: Default::default(),
    });
    let ctx = crate::CliContext {
        state_dir: state_dir.clone(),
        host: None,
    };
    crate::ensure_private_dir(&crate::session_dir(&ctx, &record.id)).unwrap();
    crate::write_session_record(&ctx, &record).unwrap();

    let meta = json!({"type":"session_meta","timestamp":"2026-09-01T00:00:00Z",
        "payload":{"id":thread_id,"cwd":"/work/example","source":"cli","timestamp":"2026-09-01T00:00:00Z"}}).to_string();
    let human = json!({"type":"response_item","payload":{"type":"message","role":"user",
        "content":[{"type":"input_text","text":"real human"}],
        "internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}).to_string();
    let resp1 = json!({"type":"response_item","payload":{"type":"message","role":"user",
        "content":[{"type":"input_text","text":NOTICE}],
        "internal_chat_message_metadata_passthrough":{"turn_id":"turn-1","content_item_kinds":["user.text"]}}}).to_string();
    let evt1 = json!({"type":"event_msg","payload":{"type":"user_message",
        "client_id":"agent-session-r1-1","message":NOTICE,"images":[],"local_images":[]}}).to_string();
    let prefix = format!("{meta}\n{human}\n");
    let row_offset1 = prefix.len() as u64;
    let event_offset1 = row_offset1 + resp1.len() as u64 + 1;
    std::fs::write(&transcript, format!("{prefix}{resp1}\n{evt1}\n")).unwrap();

    let sha = |s: &str| crate::send::claude_notice::sha256(s.as_bytes());
    let write_ledger_entry = |ledger: &std::path::Path,
                              op: &str,
                              cid: &str,
                              turn: &str,
                              row_off: u64,
                              row_s: &str,
                              evt_off: u64,
                              evt_s: &str,
                              base_s: &str| {
        let claim = json!({
            "schema_version": "agent-session.claude-notice-ledger.v1",
            "kind": "claim",
            "op": op,
            "history_id": history_id,
            "binding": {
                "launch": {"session_id": record.id, "incarnation": "launch-r1", "generation": 1, "profile": null},
                "provider": "codex",
                "provider_session_id": thread_id
            },
            "codex": {"identity_sha256": "a".repeat(64), "client_message_id": cid},
            "envelope_bytes": NOTICE.len(),
            "envelope_sha256": sha(NOTICE),
            "original_budget_ms": 15000,
            "baseline": {"device": 0, "inode": 0, "eof": row_off, "continuity_sha256": sha(base_s)}
        });
        let claim_s = claim.to_string();
        let term = json!({
            "schema_version": "agent-session.claude-notice-ledger.v1",
            "kind": "terminal",
            "op": op,
            "claim_sha256": sha(&claim_s),
            "state": "submitted",
            "native_uuid": sha(row_s),
            "row_offset": row_off,
            "row_payload_sha256": sha(row_s),
            "codex": {"event_offset": evt_off, "event_payload_sha256": sha(evt_s), "turn_id": turn},
            "envelope_sha256": sha(NOTICE),
            "timestamp": "2026-09-01T00:00:00Z",
            "confirmation_elapsed_ms": 10
        });
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(ledger)
            .unwrap();
        writeln!(f, "{claim_s}").unwrap();
        writeln!(f, "{term}").unwrap();
    };
    let ledger_dir = state_dir.join("history/claude-notices");
    std::fs::create_dir_all(&ledger_dir).unwrap();
    std::fs::set_permissions(&ledger_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let ledger = ledger_dir.join("ledger.jsonl");
    write_ledger_entry(
        &ledger,
        "11111111-1111-4111-8111-111111111111",
        "agent-session-r1-1",
        "turn-1",
        row_offset1,
        &resp1,
        event_offset1,
        &evt1,
        &prefix,
    );
    std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(0o600)).unwrap();

    let registry = Arc::new(
        ProviderPromptDiscoveryRegistry::with_resolver_and_tracker_opener(
            {
                let transcript = transcript.clone();
                move |_| {
                    Some(ProviderPromptSource::test_path(
                        ProviderKind::Codex,
                        thread_id.to_string(),
                        transcript.clone(),
                    ))
                }
            },
            ProviderLastPromptTracker::open_source_unvalidated,
        ),
    );
    let wait_prompt = |expected: &'static str| {
        let registry = registry.clone();
        let record = record.clone();
        let state_dir = state_dir.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let projection = registry
                        .last_prompt_projection(&record, Some(&state_dir))
                        .await
                        .unwrap();
                    if projection.state == LastPromptState::Current
                        && projection.prompt.as_ref().map(|p| p.text.as_str()) == Some(expected)
                    {
                        break projection;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("expected last_prompt == {expected:?}"))
        }
    };

    // 1. Cold read: ledger-attested Codex mailbox pair must stay out of last_prompt.
    wait_prompt("real human").await;

    // 2. Late receipt: append second mailbox pair BEFORE its receipt lands, then write receipt.
    let before_2 = std::fs::read_to_string(&transcript).unwrap();
    let row_offset2 = before_2.len() as u64;
    let resp2 = json!({"type":"response_item","payload":{"type":"message","role":"user",
        "content":[{"type":"input_text","text":NOTICE}],
        "internal_chat_message_metadata_passthrough":{"turn_id":"turn-2","content_item_kinds":["user.text"]}}}).to_string();
    let evt2 = json!({"type":"event_msg","payload":{"type":"user_message",
        "client_id":"agent-session-r1-2","message":NOTICE,"images":[],"local_images":[]}}).to_string();
    let event_offset2 = row_offset2 + resp2.len() as u64 + 1;
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(&transcript).unwrap();
        writeln!(f, "{resp2}").unwrap();
        writeln!(f, "{evt2}").unwrap();
    }
    // Observe before receipt lands (may show NOTICE temporarily), then write receipt.
    wait_prompt(NOTICE).await;
    write_ledger_entry(
        &ledger,
        "22222222-2222-4222-8222-222222222222",
        "agent-session-r1-2",
        "turn-2",
        row_offset2,
        &resp2,
        event_offset2,
        &evt2,
        &before_2,
    );
    // Once receipt lands, re-evaluation restores "real human".
    wait_prompt("real human").await;

    // 3. Terminal notice pair with receipt -> still "real human".
    let before_3 = std::fs::read_to_string(&transcript).unwrap();
    let row_offset3 = before_3.len() as u64;
    let resp3 = json!({"type":"response_item","payload":{"type":"message","role":"user",
        "content":[{"type":"input_text","text":NOTICE}],
        "internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}).to_string();
    let evt3 = json!({"type":"event_msg","payload":{"type":"user_message",
        "message":NOTICE,"images":[],"local_images":[]}}).to_string();
    let event_offset3 = row_offset3 + resp3.len() as u64 + 1;
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(&transcript).unwrap();
        writeln!(f, "{resp3}").unwrap();
        writeln!(f, "{evt3}").unwrap();
    }
    crate::notice::terminal::save(
        &ctx,
        &record,
        &crate::notice::launch::BoundRow {
            offset: row_offset3,
            text: NOTICE.into(),
            row_sha256: sha(&resp3),
            paired_event: Some((event_offset3, sha(&evt3))),
            paired_pending: false,
        },
    );
    wait_prompt("real human").await;

    // 4. Identical typed copy without receipt -> MUST become last_prompt.
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(&transcript).unwrap();
        writeln!(f, "{resp3}").unwrap();
        writeln!(f, "{evt3}").unwrap();
    }
    wait_prompt(NOTICE).await;
}

#[tokio::test]
async fn r1_claude_native_notice_excluded_in_serve_projection_until_typed_copy() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    const NOTICE: &str =
        "<!-- agent-notice:v1 kind=runtime.resume source=agent-session -->\n\nSynthetic resume\n";
    let temp = tempfile::tempdir().expect("temp dir");
    let state_dir = temp.path().join("state");
    let transcript = temp.path().join("claude-r1.jsonl");
    let provider_id = "11111111-1111-4111-8111-111111111111";
    let row_uuid = "22222222-2222-4222-8222-222222222222";
    let op = "33333333-3333-4333-8333-333333333333";
    let history_id = crate::provider_history::stable_history_id("claude", None, provider_id);

    let mut record = provider_discovery_record("r1-claude", "hs-r1-claude", "launch-r1-c", 1);
    record.provider_resume.as_mut().unwrap().session_id = provider_id.into();
    let human = json!({"type":"user","sessionId":provider_id,"uuid":"44444444-4444-4444-8444-444444444444",
        "cwd":"/work/example","promptSource":"typed","version":"2.1.296",
        "message":{"role":"user","content":"real human"}}).to_string();
    let notice = json!({"type":"user","sessionId":provider_id,"uuid":row_uuid,
        "cwd":"/work/example","promptSource":"system","isSidechain":false,"version":"2.1.296",
        "timestamp":"2026-09-01T00:00:00Z",
        "origin":{"kind":"plugin","name":"agent-session-claude-notice","asUser":true},
        "message":{"role":"user","content":[{"type":"text","text":NOTICE}]}}).to_string();
    let prefix = format!("{human}\n");
    let offset = prefix.len() as u64;
    std::fs::write(&transcript, format!("{prefix}{notice}\n")).unwrap();

    let sha = |s: &str| crate::send::claude_notice::sha256(s.as_bytes());
    let claim = json!({
        "schema_version": "agent-session.claude-notice-ledger.v1",
        "kind": "claim",
        "op": op,
        "binding": {
            "launch": {"session_id": record.id, "incarnation": "launch-r1-c", "generation": 1, "profile": null},
            "provider": "claude",
            "provider_session_id": provider_id,
            "provider_version": "2.1.296",
            "module_sha256": "a".repeat(64)
        },
        "history_id": history_id,
        "envelope_bytes": NOTICE.len(),
        "envelope_sha256": sha(NOTICE),
        "original_budget_ms": 15000,
        "baseline": {"device": 0, "inode": 0, "eof": offset, "continuity_sha256": sha(&prefix)}
    });
    let claim_s = claim.to_string();
    let term = json!({
        "schema_version": "agent-session.claude-notice-ledger.v1",
        "kind": "terminal",
        "op": op,
        "claim_sha256": sha(&claim_s),
        "state": "submitted",
        "native_uuid": row_uuid,
        "row_offset": offset,
        "row_payload_sha256": sha(&notice),
        "envelope_sha256": sha(NOTICE),
        "timestamp": "2026-09-01T00:00:00Z",
        "confirmation_elapsed_ms": 10
    });
    let ledger_dir = state_dir.join("history/claude-notices");
    std::fs::create_dir_all(&ledger_dir).unwrap();
    std::fs::set_permissions(&ledger_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let ledger = ledger_dir.join("ledger.jsonl");
    std::fs::write(&ledger, format!("{claim_s}\n{term}\n")).unwrap();
    std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(0o600)).unwrap();

    let registry = Arc::new(
        ProviderPromptDiscoveryRegistry::with_resolver_and_tracker_opener(
            {
                let transcript = transcript.clone();
                move |_| {
                    Some(ProviderPromptSource::test_path(
                        ProviderKind::Claude,
                        provider_id.to_string(),
                        transcript.clone(),
                    ))
                }
            },
            ProviderLastPromptTracker::open_source_unvalidated,
        ),
    );
    let wait_prompt = |expected: &'static str| {
        let registry = registry.clone();
        let record = record.clone();
        let state_dir = state_dir.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let projection = registry
                        .last_prompt_projection(&record, Some(&state_dir))
                        .await
                        .unwrap();
                    if projection.state == LastPromptState::Current
                        && projection.prompt.as_ref().map(|p| p.text.as_str()) == Some(expected)
                    {
                        break projection;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("expected last_prompt == {expected:?}"))
        }
    };

    wait_prompt("real human").await;

    // Identical typed copy without a ledger receipt becomes last_prompt.
    let typed = json!({"type":"user","sessionId":provider_id,"uuid":"55555555-5555-4555-8555-555555555555",
        "cwd":"/work/example","promptSource":"typed","version":"2.1.296",
        "message":{"role":"user","content":NOTICE}}).to_string();
    writeln!(
        std::fs::OpenOptions::new().append(true).open(&transcript).unwrap(),
        "{typed}"
    )
    .unwrap();
    wait_prompt(NOTICE).await;
}

#[tokio::test]
async fn s1_incomplete_lookup_on_live_append_recovers_typed_header_text_when_complete() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    const TYPED: &str =
        "<!-- agent-notice:v1 kind=mailbox.wake source=agent-session -->\n\nTyped during incomplete lookup";
    let temp = tempfile::tempdir().expect("temp dir");
    let state_dir = temp.path().join("state");
    let sessions_dir = state_dir.join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let transcript = temp.path().join("rollout-s1.jsonl");
    let thread_id = "s1-codex-thread";

    let mut record = provider_discovery_record("s1-codex", "hs-s1-codex", "launch-s1", 1);
    record.agent = "codex".into();
    record.provider_resume = Some(crate::ProviderResume {
        provider: "codex".into(),
        session_id: thread_id.into(),
        captured_at: "2026-09-01T00:00:00Z".into(),
        capture_method: "codex-user-prompt-submit-hook".into(),
        resume_args: vec!["resume".into(), thread_id.into()],
        extra: Default::default(),
    });

    let meta = json!({"type":"session_meta","timestamp":"2026-09-01T00:00:00Z",
        "payload":{"id":thread_id,"cwd":"/work/example","source":"cli","timestamp":"2026-09-01T00:00:00Z"}}).to_string();
    let human = json!({"type":"response_item","payload":{"type":"message","role":"user",
        "content":[{"type":"input_text","text":"real human"}],
        "internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}).to_string();
    std::fs::write(&transcript, format!("{meta}\n{human}\n")).unwrap();

    let registry = Arc::new(
        ProviderPromptDiscoveryRegistry::with_resolver_and_tracker_opener(
            {
                let transcript = transcript.clone();
                move |_| {
                    Some(ProviderPromptSource::test_path(
                        ProviderKind::Codex,
                        thread_id.to_string(),
                        transcript.clone(),
                    ))
                }
            },
            ProviderLastPromptTracker::open_source_unvalidated,
        ),
    );
    let wait_prompt = |expected: &'static str| {
        let registry = registry.clone();
        let record = record.clone();
        let state_dir = state_dir.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let projection = registry
                        .last_prompt_projection(&record, Some(&state_dir))
                        .await
                        .unwrap();
                    if projection.state == LastPromptState::Current
                        && projection.prompt.as_ref().map(|p| p.text.as_str()) == Some(expected)
                    {
                        break projection;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
        }
    };

    wait_prompt("real human").await.expect("initial prompt");

    // Make sessions/ unreadable so Bindings::load_for_source returns notices.incomplete() == true.
    std::fs::set_permissions(&sessions_dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    let typed_row = json!({"type":"response_item","payload":{"type":"message","role":"user",
        "content":[{"type":"input_text","text":TYPED}],
        "internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}).to_string();
    {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        writeln!(f, "{typed_row}").unwrap();
    }
    let during_incomplete = registry
        .last_prompt_projection(&record, Some(&state_dir))
        .await
        .unwrap();
    // Restore permissions before asserting so TempDir cleanup always succeeds.
    std::fs::set_permissions(&sessions_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_ne!(
        during_incomplete.prompt.as_ref().map(|p| p.text.as_str()),
        Some(TYPED),
        "header row must stay masked while lookup is incomplete"
    );

    // Once lookup can complete again, the tracker must reopen and recover the typed header text.
    wait_prompt(TYPED)
        .await
        .expect("typed header text must become last_prompt once lookup completes");
}

#[tokio::test]
async fn s2_load_error_on_receipt_bound_notice_never_becomes_last_prompt() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    const NOTICE: &str =
        "<!-- agent-notice:v1 kind=runtime.resume source=agent-session -->\n\nSynthetic notice S2\n";
    let temp = tempfile::tempdir().expect("temp dir");
    let state_dir = temp.path().join("state");
    let transcript = temp.path().join("claude-s2.jsonl");
    let provider_id = "11111111-1111-4111-8111-111111111112";
    let row_uuid = "22222222-2222-4222-8222-222222222223";
    let op = "33333333-3333-4333-8333-333333333334";
    let history_id = crate::provider_history::stable_history_id("claude", None, provider_id);

    let mut record = provider_discovery_record("s2-claude", "hs-s2-claude", "launch-s2", 1);
    record.provider_resume.as_mut().unwrap().session_id = provider_id.into();
    let human = json!({"type":"user","sessionId":provider_id,"uuid":"44444444-4444-4444-8444-444444444445",
        "cwd":"/work/example","promptSource":"typed","version":"2.1.296",
        "message":{"role":"user","content":"real human"}}).to_string();
    let notice = json!({"type":"user","sessionId":provider_id,"uuid":row_uuid,
        "cwd":"/work/example","promptSource":"typed","isSidechain":false,"version":"2.1.296",
        "timestamp":"2026-09-01T00:00:00Z",
        "message":{"role":"user","content":[{"type":"text","text":NOTICE}]}}).to_string();
    let prefix = format!("{human}\n");
    let offset = prefix.len() as u64;
    std::fs::write(&transcript, format!("{prefix}{notice}\n")).unwrap();

    let sha = |s: &str| crate::send::claude_notice::sha256(s.as_bytes());
    let claim = json!({
        "schema_version": "agent-session.claude-notice-ledger.v1",
        "kind": "claim",
        "op": op,
        "binding": {
            "launch": {"session_id": record.id, "incarnation": "launch-s2", "generation": 1, "profile": null},
            "provider": "claude",
            "provider_session_id": provider_id,
            "provider_version": "2.1.296",
            "module_sha256": "a".repeat(64)
        },
        "history_id": history_id,
        "envelope_bytes": NOTICE.len(),
        "envelope_sha256": sha(NOTICE),
        "original_budget_ms": 15000,
        "baseline": {"device": 0, "inode": 0, "eof": offset, "continuity_sha256": sha(&prefix)}
    });
    let claim_s = claim.to_string();
    let term = json!({
        "schema_version": "agent-session.claude-notice-ledger.v1",
        "kind": "terminal",
        "op": op,
        "claim_sha256": sha(&claim_s),
        "state": "submitted",
        "native_uuid": row_uuid,
        "row_offset": offset,
        "row_payload_sha256": sha(&notice),
        "envelope_sha256": sha(NOTICE),
        "timestamp": "2026-09-01T00:00:00Z",
        "confirmation_elapsed_ms": 10
    });
    let ledger_dir = state_dir.join("history/claude-notices");
    std::fs::create_dir_all(&ledger_dir).unwrap();
    std::fs::set_permissions(&ledger_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let ledger = ledger_dir.join("ledger.jsonl");
    std::fs::write(&ledger, format!("{claim_s}\n{term}\n")).unwrap();
    // Mode 0o644 causes store::Reader::open (and Bindings::load_for_source) to return Err.
    std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(0o644)).unwrap();

    let registry = Arc::new(
        ProviderPromptDiscoveryRegistry::with_resolver_and_tracker_opener(
            {
                let transcript = transcript.clone();
                move |_| {
                    Some(ProviderPromptSource::test_path(
                        ProviderKind::Claude,
                        provider_id.to_string(),
                        transcript.clone(),
                    ))
                }
            },
            ProviderLastPromptTracker::open_source_unvalidated,
        ),
    );

    // Cold read under load error must never surface the notice row as last_prompt.
    for _ in 0..8 {
        let projection = registry
            .last_prompt_projection(&record, Some(&state_dir))
            .await
            .unwrap();
        assert_ne!(
            projection.prompt.as_ref().map(|p| p.text.as_str()),
            Some(NOTICE),
            "cold read load error must not expose receipt-bound notice as last_prompt"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Restore valid ledger permissions and wait for Current("real human").
    std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(0o600)).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let projection = registry
                .last_prompt_projection(&record, Some(&state_dir))
                .await
                .unwrap();
            if projection.state == LastPromptState::Current
                && projection.prompt.as_ref().map(|p| p.text.as_str()) == Some("real human")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("recovers to real human once ledger is readable");

    // Live append under load error must also never expose a header-prefixed notice row.
    std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(0o644)).unwrap();
    let notice2 = json!({"type":"user","sessionId":provider_id,"uuid":"66666666-6666-4666-8666-666666666666",
        "cwd":"/work/example","promptSource":"typed","isSidechain":false,"version":"2.1.296",
        "timestamp":"2026-09-01T00:00:01Z",
        "message":{"role":"user","content":[{"type":"text","text":NOTICE}]}}).to_string();
    writeln!(
        std::fs::OpenOptions::new().append(true).open(&transcript).unwrap(),
        "{notice2}"
    )
    .unwrap();
    for _ in 0..5 {
        let projection = registry
            .last_prompt_projection(&record, Some(&state_dir))
            .await
            .unwrap();
        assert_ne!(
            projection.prompt.as_ref().map(|p| p.text.as_str()),
            Some(NOTICE),
            "live append load error must not expose notice as last_prompt"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[tokio::test]
async fn s3_typed_header_prompt_does_not_reopen_without_new_evidence_and_preserves_clear_card() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    const CARD: &str = "Synthetic reset card for S3\n\nSecond paragraph.\n";
    const TYPED: &str =
        "<!-- agent-notice:v1 kind=mailbox.wake source=agent-session -->\n\nPerson typed header text";
    let temp = tempfile::tempdir().expect("temp dir");
    let state_dir = temp.path().join("state");
    let transcript = temp.path().join("claude-s3.jsonl");
    let record = provider_discovery_record("s3-claude", "hs-s3-claude", "launch-s3", 1);
    let provider_id = record.provider_resume.as_ref().unwrap().session_id.clone();

    let card_dir = state_dir.join("sessions").join(&record.id).join("clear-cards");
    crate::ensure_private_dir(&card_dir).unwrap();
    crate::write_private_file(
        &card_dir.join(format!("{provider_id}.json")),
        json!({
            "schema_version": "agent-session.clear-card.v1",
            "clear_id": "clear-s3",
            "provider": "claude",
            "provider_session_id": provider_id,
            "bytes": CARD.len(),
            "sha256": crate::send::claude_notice::sha256(CARD.as_bytes())
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();

    let card_row = json!({"type":"user","sessionId":provider_id,"isSidechain":false,
        "promptSource":"typed","uuid":"card-s3","message":{"role":"user","content":CARD}});
    let typed_row = json!({"type":"user","sessionId":provider_id,"isSidechain":false,
        "promptSource":"typed","uuid":"typed-s3","message":{"role":"user","content":TYPED}});
    std::fs::write(&transcript, format!("{card_row}\n{typed_row}\n")).unwrap();

    let open_count = Arc::new(AtomicUsize::new(0));
    let opened_with_card = Arc::new(StdMutex::new(Vec::<bool>::new()));
    let registry = Arc::new(
        ProviderPromptDiscoveryRegistry::with_resolver_and_tracker_opener(
            {
                let transcript = transcript.clone();
                let provider_id = provider_id.clone();
                move |_| {
                    Some(ProviderPromptSource::test_path(
                        ProviderKind::Claude,
                        provider_id.clone(),
                        transcript.clone(),
                    ))
                }
            },
            {
                let open_count = open_count.clone();
                let opened_with_card = opened_with_card.clone();
                move |source, binding, card, state_dir, profile| {
                    open_count.fetch_add(1, Ordering::SeqCst);
                    opened_with_card.lock().unwrap().push(card.is_some());
                    ProviderLastPromptTracker::open_source_unvalidated(
                        source, binding, card, state_dir, profile,
                    )
                }
            },
        ),
    );

    // Wait for initial cold recovery to settle on TYPED.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let projection = registry
                .last_prompt_projection(&record, Some(&state_dir))
                .await
                .unwrap();
            if projection.state == LastPromptState::Current
                && projection.prompt.as_ref().map(|p| p.text.as_str()) == Some(TYPED)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("initial typed header prompt");

    let opens_after_initial = open_count.load(Ordering::SeqCst);
    assert_eq!(opens_after_initial, 1, "initial cold open should happen once");

    // Several subsequent calls with no new evidence must not reopen the tracker.
    for _ in 0..5 {
        let projection = registry
            .last_prompt_projection(&record, Some(&state_dir))
            .await
            .unwrap();
        assert_eq!(projection.state, LastPromptState::Current);
        assert_eq!(
            projection.prompt.as_ref().map(|p| p.text.as_str()),
            Some(TYPED)
        );
    }
    assert_eq!(
        open_count.load(Ordering::SeqCst),
        opens_after_initial,
        "opener count must not grow when no new evidence arrived"
    );

    // When new evidence arrives (e.g., ledger created), reopening must pass the existing card through.
    let ledger_dir = state_dir.join("history/claude-notices");
    crate::ensure_private_dir(&ledger_dir).unwrap();
    crate::write_private_file(&ledger_dir.join("ledger.jsonl"), b"").unwrap();
    let after = registry
        .last_prompt_projection(&record, Some(&state_dir))
        .await
        .unwrap();
    assert_eq!(after.state, LastPromptState::Current);
    assert_eq!(after.prompt.as_ref().map(|p| p.text.as_str()), Some(TYPED));
    assert_eq!(
        open_count.load(Ordering::SeqCst),
        opens_after_initial + 1,
        "new evidence should trigger exactly one reopen"
    );
    assert!(
        opened_with_card.lock().unwrap().iter().all(|has_card| *has_card),
        "reopened tracker must preserve existing clear card: {:?}",
        *opened_with_card.lock().unwrap()
    );
}

#[tokio::test]
async fn t1_mismatched_launch_receipt_without_growth_skips_lookup() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let temp = tempfile::tempdir().expect("temp dir");
    let state_dir = temp.path().join("state");
    let sessions_dir = state_dir.join("sessions");
    let transcript = temp.path().join("claude-t1.jsonl");
    let record = provider_discovery_record("t1-claude", "hs-t1-claude", "launch-t1", 1);
    let provider_id = record.provider_resume.as_ref().unwrap().session_id.clone();

    // Write a launch-notice.json bound to a *different* conversation id (e.g., before /clear).
    let session_dir = sessions_dir.join(&record.id);
    crate::ensure_private_dir(&session_dir).unwrap();
    let other_notice =
        "<!-- agent-notice:v1 kind=dispatch.bootstrap source=agent-session -->\n\nOld launch\n";
    crate::write_private_file(
        &session_dir.join("launch-notice.json"),
        json!({
            "schema_version":"agent-session.initial-prompt.v1","state":"submitted","provider":"claude",
        "launch": {
                "session_id": record.id,
                "incarnation": "launch-t1",
                "generation": 1,
                "profile": null
            },
            "provider_session_id": "different-conversation-id",
            "kind": "dispatch.bootstrap",
            "source": "agent-session",
            "bytes": other_notice.len(),
            "sha256": crate::send::claude_notice::sha256(other_notice.as_bytes())
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();

    let human = json!({"type":"user","sessionId":provider_id,"isSidechain":false,
        "promptSource":"typed","uuid":"human-t1","message":{"role":"user","content":"real human"}});
    std::fs::write(&transcript, format!("{human}\n")).unwrap();

    let open_count = Arc::new(AtomicUsize::new(0));
    let registry = Arc::new(
        ProviderPromptDiscoveryRegistry::with_resolver_and_tracker_opener(
            {
                let transcript = transcript.clone();
                let provider_id = provider_id.clone();
                move |_| {
                    Some(ProviderPromptSource::test_path(
                        ProviderKind::Claude,
                        provider_id.clone(),
                        transcript.clone(),
                    ))
                }
            },
            {
                let open_count = open_count.clone();
                move |source, binding, card, state_dir, profile| {
                    open_count.fetch_add(1, Ordering::SeqCst);
                    ProviderLastPromptTracker::open_source_unvalidated(
                        source, binding, card, state_dir, profile,
                    )
                }
            },
        ),
    );

    // Wait for initial cold recovery to settle on "real human".
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let projection = registry
                .last_prompt_projection(&record, Some(&state_dir))
                .await
                .unwrap();
            if projection.state == LastPromptState::Current
                && projection.prompt.as_ref().map(|p| p.text.as_str()) == Some("real human")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("initial prompt");
    let opens_after_initial = open_count.load(Ordering::SeqCst);
    assert_eq!(opens_after_initial, 1);

    // Mode 0o100 allows traversing sessions/<id>/launch-notice.json (is_file() == true)
    // while failing read_dir(sessions/) if binding_for_source is erroneously called again.
    std::fs::set_permissions(&sessions_dir, std::fs::Permissions::from_mode(0o100)).unwrap();
    let mut results = Vec::new();
    for _ in 0..4 {
        results.push(
            registry
                .last_prompt_projection(&record, Some(&state_dir))
                .await
                .unwrap(),
        );
    }
    let opens_after_polls = open_count.load(Ordering::SeqCst);
    // Restore permissions before asserting so TempDir cleanup always succeeds.
    std::fs::set_permissions(&sessions_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

    for projection in results {
        assert_eq!(
            projection.state,
            LastPromptState::Current,
            "without transcript growth, binding_for_source must not run again"
        );
        assert_eq!(
            projection.prompt.as_ref().map(|p| p.text.as_str()),
            Some("real human")
        );
    }
    assert_eq!(
        opens_after_polls, opens_after_initial,
        "repeated projection calls without transcript growth must not re-run lookup or reopen"
    );
}

#[tokio::test]
async fn t2_unreadable_ledger_does_not_blank_transcript_without_notice_header() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("temp dir");
    let state_dir = temp.path().join("state");
    let transcript = temp.path().join("claude-t2.jsonl");
    let record = provider_discovery_record("t2-claude", "hs-t2-claude", "launch-t2", 1);
    let provider_id = record.provider_resume.as_ref().unwrap().session_id.clone();

    let human = json!({"type":"user","sessionId":provider_id,"isSidechain":false,
        "promptSource":"typed","uuid":"human-t2","message":{"role":"user","content":"ordinary prompt"}});
    std::fs::write(&transcript, format!("{human}\n")).unwrap();

    // Create an invalid-mode ledger (0o644) so store::Reader::open would return Err if called.
    let ledger_dir = state_dir.join("history/claude-notices");
    std::fs::create_dir_all(&ledger_dir).unwrap();
    std::fs::set_permissions(&ledger_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let ledger = ledger_dir.join("ledger.jsonl");
    std::fs::write(&ledger, b"").unwrap();
    std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(0o644)).unwrap();

    let registry = Arc::new(
        ProviderPromptDiscoveryRegistry::with_resolver_and_tracker_opener(
            {
                let transcript = transcript.clone();
                let provider_id = provider_id.clone();
                move |_| {
                    Some(ProviderPromptSource::test_path(
                        ProviderKind::Claude,
                        provider_id.clone(),
                        transcript.clone(),
                    ))
                }
            },
            ProviderLastPromptTracker::open_source_unvalidated,
        ),
    );

    let settled = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let projection = registry
                .last_prompt_projection(&record, Some(&state_dir))
                .await
                .unwrap();
            if projection.state == LastPromptState::Current
                && projection.prompt.as_ref().map(|p| p.text.as_str()) == Some("ordinary prompt")
            {
                break projection;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(0o600)).unwrap();

    let projection = settled.expect(
        "unreadable ledger must not blank a transcript that has no agent-notice:v1 marker",
    );
    assert_eq!(projection.state, LastPromptState::Current);
    assert_eq!(
        projection.prompt.as_ref().map(|p| p.text.as_str()),
        Some("ordinary prompt")
    );
}

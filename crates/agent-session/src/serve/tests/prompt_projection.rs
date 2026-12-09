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

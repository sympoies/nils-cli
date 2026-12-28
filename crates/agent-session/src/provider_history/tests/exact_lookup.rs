use super::*;

#[test]
fn exact_claude_id_survives_catalog_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let crowded = tmp.path().join("crowded");
    let project = tmp.path().join("projects/repo");
    fs::create_dir_all(&crowded).unwrap();
    fs::create_dir_all(&project).unwrap();
    for n in 0..=SCAN_MAX_ENTRIES {
        fs::create_dir(crowded.join(format!("{n}"))).unwrap();
    }
    let id = "12345678-1234-1234-1234-123456789abc";
    fs::write(project.join(format!("{id}.jsonl")), format!("{{\"sessionId\":\"{id}\",\"cwd\":\"/work/repo\",\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"hello\"}}}}\n")).unwrap();
    let sources = [
        HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: crowded,
        },
        HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: tmp.path().join("projects"),
        },
    ];
    let title_state: crate::SessionTitleState = serde_json::from_value(serde_json::json!({
        "topic": "Saved topic",
        "topic_source": "auto",
        "references": [],
        "activity": "Saved activity"
    }))
    .unwrap();
    write_archive(
        &tmp.path().join("archives"),
        &ArchivedSession {
            account: Default::default(),
            title_mode: crate::display_metadata::TitleMode::Pinned,
            schema_version: "agent-session.history-archive.v1".to_string(),
            agy_acp_home: None,
            history_id: stable_history_id("claude", None, id),
            provider: "claude".to_string(),
            provider_session_id: id.to_string(),
            agent_profile: None,
            session_id: Some("managed-abc".to_string()),
            title: Some("Saved topic - Saved activity".to_string()),
            title_state: Some(title_state.clone()),
            cwd: "/work/repo".to_string(),
            created_at: "2026-09-30T00:00:00Z".to_string(),
            updated_at: "2026-09-30T00:00:00Z".to_string(),
            archived_at: "2026-09-30T00:00:01Z".to_string(),
            hierarchy: Default::default(),
        },
    )
    .unwrap()
    .commit();
    let catalog = HistoryCatalog::new(
        sources.to_vec(),
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    );
    let page = catalog.list("test", Some(id), None, None, 50).unwrap();
    assert_eq!(page.sessions.len(), 1);
    assert_eq!(page.sessions[0].provider_session_id, id);
    assert!(page.truncated);
    let messages = catalog
        .messages(
            &page.sessions[0].id,
            None,
            10,
            HistoryMessageDirection::Forward,
        )
        .unwrap();
    assert_eq!(messages.messages.len(), 1);
    // The list advertises star and resume, so both must work for this row.
    let history_id = page.sessions[0].id.clone();
    assert!(page.sessions[0].resumable);
    let starred_at = "2026-01-01T00:00:00Z";
    assert_eq!(
        catalog
            .set_star(&history_id, Some(starred_at))
            .unwrap()
            .as_deref(),
        Some(starred_at)
    );
    let resumed = catalog.resolve_fresh(&history_id).unwrap();
    assert_eq!(resumed.provider_session_id, id);
    assert_eq!(resumed.archived_session_id.as_deref(), Some("managed-abc"));
    assert_eq!(
        resumed.title.as_deref(),
        Some("Saved topic - Saved activity")
    );
    assert_eq!(resumed.archived_title_state, Some(title_state));
    assert_eq!(
        resumed.archived_title_mode,
        crate::display_metadata::TitleMode::Pinned
    );
    fs::remove_file(project.join(format!("{id}.jsonl"))).unwrap();
    std::os::unix::fs::symlink(
        tmp.path().join("outside.jsonl"),
        project.join(format!("{id}.jsonl")),
    )
    .unwrap();
    fs::write(
        tmp.path().join("outside.jsonl"),
        format!("{{\"sessionId\":\"{id}\",\"cwd\":\"/work\"}}\n"),
    )
    .unwrap();
    assert!(catalog.direct_session(&page.sessions[0].id).is_none());
    assert!(catalog.set_star(&history_id, Some(starred_at)).is_err());
    assert!(catalog.resolve_fresh(&history_id).is_err());
}

#[test]
fn exact_claude_lookup_with_many_transcripts() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("projects/repo");
    fs::create_dir_all(&project).unwrap();
    let id = "12345678-1234-1234-1234-123456789abc";
    fs::write(
        project.join(format!("{id}.jsonl")),
        format!("{{\"sessionId\":\"{id}\",\"cwd\":\"/work/repo\"}}\n"),
    )
    .unwrap();
    let catalog = HistoryCatalog::new(
        vec![HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: tmp.path().join("projects"),
        }],
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    );
    for n in 0..10_000 {
        fs::write(project.join(format!("fixture-{n}.jsonl")), "").unwrap();
        if n == 999 || n == 9_999 {
            let start = Instant::now();
            let page = catalog
                .list("test", Some(id), Some("claude"), None, 10)
                .unwrap();
            eprintln!("{} transcripts: {:?}", n + 2, start.elapsed());
            assert_eq!(page.sessions.len(), 1);
        }
    }
}

#[test]
fn exact_claude_lookup_accepts_uppercase_with_provider_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("projects/repo");
    fs::create_dir_all(&project).unwrap();
    let id = "12345678-1234-1234-1234-123456789abc";
    fs::write(
        project.join(format!("{id}.jsonl")),
        format!("{{\"sessionId\":\"{id}\",\"cwd\":\"/work/repo\"}}\n"),
    )
    .unwrap();
    let catalog = HistoryCatalog::new(
        vec![HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: tmp.path().join("projects"),
        }],
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    );
    let page = catalog
        .list("test", Some(&id.to_uppercase()), Some("claude"), None, 50)
        .unwrap();
    assert_eq!(page.sessions.len(), 1);
}

#[test]
fn exact_claude_list_rejects_symlinked_project_and_transcript() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("projects");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(root.join("real")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let id = "12345678-1234-1234-1234-123456789abc";
    let target = outside.join(format!("{id}.jsonl"));
    fs::write(
        &target,
        format!("{{\"sessionId\":\"{id}\",\"cwd\":\"/work\"}}\n"),
    )
    .unwrap();
    std::os::unix::fs::symlink(&target, root.join("real").join(format!("{id}.jsonl"))).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
    let catalog = HistoryCatalog::new(
        vec![HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root,
        }],
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    );
    let page = catalog
        .list("test", Some(id), Some("claude"), None, 50)
        .unwrap();
    assert!(page.sessions.is_empty());
}

#[test]
fn full_id_search_includes_mentions_after_exact_once() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("fixture");
    let project = root.join("projects/repo");
    fs::create_dir_all(&project).unwrap();
    let id = "12345678-1234-1234-1234-123456789abc";
    let mention = "87654321-4321-4321-4321-cba987654321";
    for (session, prompt) in [(id, "hello".to_string()), (mention, format!("see {id}"))] {
        fs::write(project.join(format!("{session}.jsonl")), format!("{{\"sessionId\":\"{session}\",\"cwd\":\"/work/repo\",\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"{prompt}\"}}}}\n")).unwrap();
    }
    write_star(
        &root.join("stars"),
        &stable_history_id("claude", None, mention),
        "2026-01-01T00:00:00Z",
    )
    .unwrap();
    let catalog = HistoryCatalog::new(
        vec![HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: root.join("projects"),
        }],
        root.join("archives"),
        root.join("stars"),
    );
    let _clock = catalog_scan::tests::FrozenScanClock::new();
    let page = catalog.list("test", Some(id), None, None, 50).unwrap();
    let ids: Vec<_> = page
        .sessions
        .iter()
        .map(|s| s.provider_session_id.as_str())
        .collect();
    assert_eq!(ids, vec![id, mention]);
    assert!(!page.truncated);
    let first = catalog.list("test", Some(id), None, None, 1).unwrap();
    assert_eq!(first.sessions[0].provider_session_id, id);
    let second = catalog
        .list("test", Some(id), None, first.next_cursor.as_deref(), 1)
        .unwrap();
    assert_eq!(second.sessions[0].provider_session_id, mention);
    assert!(second.next_cursor.is_none());
}

#[test]
fn fresh_exact_session_image_matches_refreshed_catalog() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("projects");
    let project = root.join("repo");
    fs::create_dir_all(&project).unwrap();
    let source = HistorySource {
        provider: "claude".into(),
        agent_profile: None,
        root,
    };
    let catalog = HistoryCatalog::new(
        vec![source.clone()],
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    );
    catalog.snapshot();
    let id = "12345678-1234-1234-1234-123456789abc";
    let row = serde_json::json!({"sessionId": id, "cwd": "/work/repo", "type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "![image](https://example.invalid/image.png)"}]}});
    fs::write(project.join(format!("{id}.jsonl")), format!("{row}\n")).unwrap();
    let page = catalog
        .list("test", Some(id), Some("claude"), None, 50)
        .unwrap();
    let history_id = &page.sessions[0].id;
    let messages = catalog
        .messages(history_id, None, 10, HistoryMessageDirection::Forward)
        .unwrap();
    let image_id = &messages.messages[0].images[0].id;
    let refreshed = HistoryCatalog::new(
        vec![source],
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    );
    assert_eq!(
        refreshed.image(history_id, image_id).err(),
        Some(history_images::ImageReadError::RemoteUrlNotFetched(
            Some("https://example.invalid".into()),
            Some("https://example.invalid/image.png".into())
        ))
    );
    assert_eq!(
        catalog.image(history_id, image_id).err(),
        refreshed.image(history_id, image_id).err()
    );
    assert_eq!(
        catalog.image("unknown", image_id).err(),
        Some(history_images::ImageReadError::Unavailable)
    );
    fs::remove_file(project.join(format!("{id}.jsonl"))).unwrap();
    std::os::unix::fs::symlink(
        tmp.path().join("outside.jsonl"),
        project.join(format!("{id}.jsonl")),
    )
    .unwrap();
    assert_eq!(
        catalog.image(history_id, image_id).err(),
        Some(history_images::ImageReadError::Unavailable)
    );
}

#[test]
fn direct_session_keeps_catalog_segment_images_resolvable() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = [tmp.path().join("first"), tmp.path().join("second")];
    for root in &roots {
        fs::create_dir_all(root.join("repo")).unwrap();
    }
    let id = "12345678-1234-1234-1234-123456789abc";
    let row = serde_json::json!({"sessionId": id, "cwd": "/work/repo", "type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "![image](https://example.invalid/image.png)"}]}});
    fs::write(
        roots[0].join("repo").join(format!("{id}.jsonl")),
        format!("{row}\n"),
    )
    .unwrap();
    let sources = roots
        .iter()
        .map(|root| HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: root.clone(),
        })
        .collect();
    let catalog = HistoryCatalog::new(
        sources,
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    );
    let history_id = stable_history_id("claude", None, id);
    let messages = catalog
        .messages(&history_id, None, 10, HistoryMessageDirection::Forward)
        .unwrap();
    let image_id = &messages.messages[0].images[0].id;
    fs::write(
        roots[1].join("repo").join(format!("{id}.jsonl")),
        format!("{row}\n"),
    )
    .unwrap();
    catalog
        .list("test", Some(id), Some("claude"), None, 50)
        .unwrap();
    assert_eq!(
        catalog.direct_session(&history_id).unwrap().transcript_path,
        roots[1].join("repo").join(format!("{id}.jsonl"))
    );
    assert_eq!(
        catalog.image(&history_id, image_id).err(),
        Some(history_images::ImageReadError::RemoteUrlNotFetched(
            Some("https://example.invalid".into()),
            Some("https://example.invalid/image.png".into())
        ))
    );
}

#[test]
fn fresh_managed_claude_session_survives_catalog_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let crowded = tmp.path().join("older/projects/repo");
    let project = tmp.path().join("recent/projects/repo");
    let state = tmp.path().join("state");
    fs::create_dir_all(&crowded).unwrap();
    fs::create_dir_all(&project).unwrap();
    for n in 0..=SCAN_MAX_ENTRIES {
        fs::write(crowded.join(format!("older-{n}.jsonl")), "").unwrap();
    }
    let id = "12345678-1234-1234-1234-123456789abc";
    fs::write(
        project.join(format!("{id}.jsonl")),
        format!("{{\"sessionId\":\"{id}\",\"cwd\":\"/work/repo\",\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"fresh human prompt\"}}}}\n"),
    ).unwrap();
    let record = serde_json::json!({
        "schema_version": crate::SESSION_DOCUMENT_VERSION,
        "id": "managed-fixture", "agent": "claude", "mode": "interactive",
        "title": null, "cwd": "/work/repo", "tmux_session": "fixture",
        "prompt_file": null, "log_file": null,
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        "provider_resume": {
            "provider": "claude", "session_id": id,
            "captured_at": "2026-01-01T00:00:00Z",
            "capture_method": "fixture", "resume_args": ["--resume", id]
        }
    });
    let session_dir = state.join("sessions/managed-fixture");
    fs::create_dir_all(&session_dir).unwrap();
    fs::write(session_dir.join("session.json"), record.to_string()).unwrap();
    let catalog = HistoryCatalog::new(
        vec![
            HistorySource {
                provider: "claude".into(),
                agent_profile: None,
                root: tmp.path().join("older/projects"),
            },
            HistorySource {
                provider: "claude".into(),
                agent_profile: None,
                root: tmp.path().join("recent/projects"),
            },
        ],
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    )
    .with_session_state_dir(state);

    // Ordinary History listing, without the exact-ID query path from #3358.
    let page = catalog
        .list("test", None, Some("claude"), None, 50)
        .unwrap();
    assert!(page.truncated);
    assert!(
        page.sessions
            .iter()
            .any(|session| session.provider_session_id == id),
        "fresh managed session missing from truncated History page"
    );
    let session = page
        .sessions
        .iter()
        .find(|session| session.provider_session_id == id)
        .unwrap();
    assert_eq!(
        session.first_user_prompt_preview.as_deref(),
        Some("fresh human prompt")
    );
    let messages = catalog
        .messages(&session.id, None, 10, HistoryMessageDirection::Forward)
        .unwrap();
    assert_eq!(messages.messages[0].text, "fresh human prompt");
    fs::remove_file(&session.transcript_path).unwrap();
    catalog.invalidate();
    assert!(
        catalog
            .list("test", None, Some("claude"), None, 50)
            .unwrap()
            .sessions
            .is_empty()
    );
}

#[test]
fn exact_codex_id_serves_today_rollout_beyond_catalog_limit() {
    use pretty_assertions::assert_eq;

    let tmp = tempfile::tempdir().unwrap();
    let crowded = tmp.path().join("older/sessions");
    let root = tmp.path().join("current/sessions");
    let older_day = crowded.join("2025/01/01");
    fs::create_dir_all(&older_day).unwrap();
    // Exhaust the first source so filesystem ordering cannot expose the target.
    for n in 0..=SCAN_MAX_ENTRIES {
        fs::write(
            older_day.join(format!("rollout-2025-01-01T00-00-00-{n}.jsonl")),
            "",
        )
        .unwrap();
    }
    let now = jiff::ZonedDateTime::now();
    let id = uuid::Uuid::now_v7().to_string();
    let day = root.join(now.strftime("%Y/%m/%d").to_string());
    fs::create_dir_all(&day).unwrap();
    let path = day.join(format!(
        "rollout-{}-{id}.jsonl",
        now.strftime("%Y-%m-%dT%H-%M-%S")
    ));
    let timestamp = now.timestamp().to_string();
    fs::write(
        &path,
        codex_meta(&id, &timestamp) + &codex_user_row(&timestamp, "turn", "hello"),
    )
    .unwrap();
    let catalog = HistoryCatalog::new(
        [crowded, root]
            .into_iter()
            .map(|root| HistorySource {
                provider: "codex".into(),
                agent_profile: None,
                root,
            })
            .collect(),
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    );
    let listing = catalog.list("test", None, Some("codex"), None, 50).unwrap();
    assert!(listing.truncated && listing.sessions.is_empty());
    for provider in [Some("codex"), None] {
        let page = catalog
            .list_with_titles("test", Some(&id), provider, None, 50, &BTreeMap::new())
            .unwrap();
        assert!(page.truncated);
        assert_eq!(page.sessions.len(), 1);
        let session = &page.sessions[0];
        assert_eq!(session.provider_session_id, id);
        let messages = catalog
            .messages(&session.id, None, 10, HistoryMessageDirection::Latest)
            .unwrap();
        assert_eq!(messages.messages[0].text, "hello");
    }
}

#[test]
fn exact_codex_lookup_rechecks_dated_rollout_identity_and_directory() {
    use pretty_assertions::assert_eq;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("sessions");
    let day = root.join("2025/04/15");
    fs::create_dir_all(&day).unwrap();
    let catalog = HistoryCatalog::new(
        vec![HistorySource {
            provider: "codex".into(),
            agent_profile: Some("work".into()),
            root,
        }],
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    );
    // The direct lookup must work independently of this cached empty listing.
    assert!(catalog.snapshot().sessions.is_empty());
    let at = "2025-04-15T23:30:00Z";
    let seconds = at.parse::<jiff::Timestamp>().unwrap().as_second() as u64;
    let id =
        uuid::Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, seconds, 0)).to_string();
    let path = day.join(format!("rollout-2025-04-15T23-30-00-{id}.jsonl"));
    let lookup = || {
        catalog
            .list("test", Some(&id), Some("codex"), None, 10)
            .unwrap()
            .sessions
    };
    let mismatched = codex_meta("other", at) + &codex_user_row(at, "turn", &id);
    fs::write(&path, &mismatched).unwrap();
    assert!(lookup().is_empty());

    fs::write(&path, codex_meta(&id, at)).unwrap();
    let history_id = stable_history_id("codex", Some("work"), &id);
    assert_eq!(lookup()[0].id, history_id);
    assert_eq!(
        catalog
            .resolve_fresh(&history_id)
            .unwrap()
            .provider_session_id,
        id
    );
    fs::write(&path, mismatched).unwrap();
    assert!(catalog.direct_session(&history_id).is_none());

    fs::write(&path, codex_meta(&id, at)).unwrap();
    let moved = tmp.path().join("moved");
    fs::rename(&day, &moved).unwrap();
    std::os::unix::fs::symlink(moved, day).unwrap();
    assert!(catalog.direct_session(&history_id).is_none());
    assert!(lookup().is_empty());
}

#[test]
fn latest_rejects_replaced_codex_rollout_in_both_caches() {
    use pretty_assertions::assert_eq;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("sessions");
    let now = jiff::ZonedDateTime::now();
    let day = root.join(now.strftime("%Y/%m/%d").to_string());
    fs::create_dir_all(&day).unwrap();
    let id = uuid::Uuid::now_v7().to_string();
    let path = day.join(format!(
        "rollout-{}-{id}.jsonl",
        now.strftime("%Y-%m-%dT%H-%M-%S")
    ));
    let timestamp = now.timestamp().to_string();
    let write = |session, text| {
        fs::write(
            &path,
            codex_meta(session, &timestamp) + &codex_user_row(&timestamp, "turn", text),
        )
        .unwrap();
    };
    write(&id, "original");
    let catalog = HistoryCatalog::new(
        vec![HistorySource {
            provider: "codex".into(),
            agent_profile: None,
            root,
        }],
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    );
    let listing = catalog.list("test", None, Some("codex"), None, 10).unwrap();
    let history_id = &listing.sessions[0].id;
    let exact = catalog
        .list("test", Some(&id), Some("codex"), None, 10)
        .unwrap();
    assert_eq!(&exact.sessions[0].id, history_id);
    assert!(catalog.direct_session(history_id).is_some());
    let latest = || {
        catalog
            .messages(history_id, None, 10, HistoryMessageDirection::Latest)
            .map(|page| page.messages[0].text.clone())
    };
    assert_eq!(latest().unwrap(), "original");
    write("other", "replacement conversation");
    let result = latest();
    assert!(
        matches!(result, Err(HistoryError::NotFound)),
        "expected NotFound, got {result:?}"
    );
}

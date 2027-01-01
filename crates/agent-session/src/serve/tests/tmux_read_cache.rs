use super::*;
use pretty_assertions::assert_eq;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_session_reads_share_tmux_inventory() {
    let temp = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: temp.path().join("state"),
        host: None,
    };
    for id in ["first", "second"] {
        let mut record = test_record(id, &format!("hs-{id}"));
        record.agent = "retired".into();
        fs::create_dir_all(session_dir(&context, id)).unwrap();
        crate::write_session_record(&context, &record).unwrap();
    }
    let calls = temp.path().join("calls");
    let tmux = temp.path().join("tmux");
    fs::write(&tmux, format!("#!/bin/sh\nprintf 'x\\n' >> '{}'\ncase \"$1\" in list-panes) printf 'hs-first|1|99|$1|100|%%1|123|0|0\\nhs-second|1|99|$2|100|%%2|124|0|0\\n';; esac\n", calls.display())).unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let state = state(&context.state_dir, Some(TOKEN), tmux);
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..12 {
        let app = router(state.clone());
        tasks.spawn(async move { call(app, get("/sessions")).await });
    }
    let mut sessions = Vec::new();
    while let Some(result) = tasks.join_next().await {
        let (status, body) = result.unwrap();
        assert_eq!(status, StatusCode::OK);
        sessions.push(body["data"]["sessions"].clone());
    }
    assert!(sessions.iter().all(|item| *item == sessions[0]));
    let count = fs::read_to_string(calls).unwrap().lines().count();
    assert_eq!(
        count, 1,
        "concurrent reads should share one inventory refresh"
    );
}

#[tokio::test]
async fn session_reads_observe_inventory_change_after_refresh_window() {
    let temp = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: temp.path().join("state"),
        host: None,
    };
    let mut record = test_record("first", "hs-first");
    record.agent = "retired".into();
    fs::create_dir_all(session_dir(&context, "first")).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    let inventory = temp.path().join("inventory");
    fs::write(&inventory, "hs-first|1|99|$1|100|%1|123|0|0\n").unwrap();
    let tmux = temp.path().join("tmux");
    fs::write(
        &tmux,
        format!(
            "#!/bin/sh\ncase \"$1\" in list-panes) cat '{}' ;; esac\n",
            inventory.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let state = state(&context.state_dir, Some(TOKEN), tmux);
    let (_, first) = call(router(state.clone()), get("/sessions")).await;
    assert_eq!(first["data"]["sessions"][0]["status"], "running");
    fs::write(inventory, "").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, second) = call(router(state), get("/sessions")).await;
    assert_eq!(second["data"]["sessions"][0]["status"], "stopped");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_glance_reads_share_tmux_pane_state() {
    let (temp, context) = glance_fixture();
    let calls = temp.path().join("calls");
    let tmux = executable(
        &temp.path().join("tmux"),
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$1" >> '{}'
case "$1:$*" in
    display-message:*capture-pane*)
        sleep 0.35
        printf '99|$1|100|%%1|123|1\nsynthetic pane\n'
        ;;
    display-message:*) printf '1\n' ;;
    capture-pane:*) printf 'synthetic pane\n' ;;
esac
"#,
            calls.display(),
        ),
    );
    let expected = serde_json::to_vec(
        &serde_json::to_value(
            crate::glance::glance_session(
                &context,
                cli::GlanceArgs {
                    id: "first".into(),
                    tail: cli::DEFAULT_GLANCE_TAIL,
                    tmux_bin: Some(tmux.clone()),
                    format: nils_common::cli_contract::OutputFormat::Json,
                },
            )
            .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    fs::write(&calls, "").unwrap();
    let state = state(&context.state_dir, Some(TOKEN), tmux);
    let capture_capacity = state.tmux_cache.hold_glance_capture_capacity().await;
    let mut tasks = tokio::task::JoinSet::new();
    let readers = 12;
    for _ in 0..readers {
        let app = router(state.clone());
        tasks.spawn(async move { call(app, get("/sessions/first/glance")).await });
    }
    // Keep capture pending until every request has joined the same batch.
    tokio::time::timeout(Duration::from_secs(5), async {
        while state.tmux_cache.pending_glance_batch_readers() != Some(readers) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("all glance requests should join one pending batch");
    assert_eq!(fs::read_to_string(&calls).unwrap(), "");
    drop(capture_capacity);
    while let Some(result) = tasks.join_next().await {
        let (status, body) = result.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::to_vec(&body["data"]["glance"]).unwrap(),
            expected
        );
    }
    assert_eq!(
        fs::read_to_string(calls).unwrap().lines().count(),
        1,
        "one pending batch should share one exact pane observation",
    );
}

fn glance_fixture() -> (tempfile::TempDir, CliContext) {
    let temp = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: temp.path().join("state"),
        host: None,
    };
    let mut record = test_record("first", "hs-first");
    record.agent = "retired".into();
    fs::create_dir_all(session_dir(&context, "first")).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    (temp, context)
}

#[tokio::test]
async fn glance_does_not_reuse_pane_from_replaced_session() {
    let (temp, context) = glance_fixture();
    let pane = temp.path().join("pane");
    let tmux = executable(
        &temp.path().join("tmux"),
        &format!(
            r#"#!/bin/sh
case "$1:$*" in
    display-message:*capture-pane*)
        if [ ! -f '{}' ]; then printf "can't find session: hs-first\n" >&2; exit 1; fi
        cat '{}'
        ;;
    display-message:*) printf '1\n' ;;
    capture-pane:*) sed -n '2,$p' '{}' ;;
esac
"#,
            pane.display(),
            pane.display(),
            pane.display(),
        ),
    );
    let app = router(state(&context.state_dir, Some(TOKEN), tmux));
    fs::write(&pane, "99|$1|100|%1|123|1\nold pane\n").unwrap();
    let (_, old) = call(app.clone(), get("/sessions/first/glance")).await;
    assert_eq!(old["data"]["glance"]["tail"], "old pane\n");

    // The registry, tmux server PID, and creation timestamp are unchanged.
    fs::write(&pane, "99|$2|100|%2|124|1\nreplacement pane\n").unwrap();
    let (_, replaced) = call(app.clone(), get("/sessions/first/glance")).await;
    assert_eq!(replaced["data"]["glance"]["tail"], "replacement pane\n");

    fs::remove_file(pane).unwrap();
    let (_, missing) = call(app, get("/sessions/first/glance")).await;
    assert_eq!(missing["data"]["glance"]["status"], "stopped");
    assert_eq!(missing["data"]["glance"]["tail"], "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_slow_inventory_reads_share_one_spawn() {
    let temp = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: temp.path().join("state"),
        host: None,
    };
    for id in ["first", "second"] {
        let mut record = test_record(id, &format!("hs-{id}"));
        record.agent = "retired".into();
        fs::create_dir_all(session_dir(&context, id)).unwrap();
        crate::write_session_record(&context, &record).unwrap();
    }
    let calls = temp.path().join("calls");
    let tmux = temp.path().join("tmux");
    fs::write(
        &tmux,
        format!(
            "#!/bin/sh\n[ \"$1\" != warm ] || exit 0\nprintf 'x\\n' >> '{}'\nsleep 0.35\ncase \"$1\" in\nlist-windows) printf 'hs-first|1\\nhs-second|1\\n' ;;\nlist-panes) printf 'hs-first|1|99|$1|100|%%1|123|0|0\\nhs-second|1|99|$2|100|%%2|124|0|0\\n' ;;\nesac\n",
            calls.display()
        ),
    )
    .unwrap();
    nils_test_support::make_executable_and_warm(&tmux);
    let state = state(&context.state_dir, Some(TOKEN), tmux);
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..12 {
        let app = router(state.clone());
        tasks.spawn(async move { call(app, get("/sessions")).await });
    }
    let mut views = Vec::new();
    while let Some(result) = tasks.join_next().await {
        let (status, body) = result.unwrap();
        assert_eq!(status, StatusCode::OK);
        views.push(body["data"]["sessions"].clone());
    }
    assert_eq!(
        fs::read_to_string(&calls).unwrap().lines().count(),
        1,
        "12 concurrent readers must share one slow refresh"
    );
    assert!(views.iter().all(|item| *item == views[0]));
    let expected = crate::session_views::list_sessions(&context, Some(&state.tmux_bin)).unwrap();
    assert_eq!(
        serde_json::to_vec(&views[0]).unwrap(),
        serde_json::to_vec(&serde_json::to_value(expected).unwrap()).unwrap(),
    );
}

#[tokio::test]
async fn retitle_collection_observes_transition_during_warm_inventory() {
    let temp = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: temp.path().join("state"),
        host: None,
    };
    let launch = seed_claude_prompt_session(&context.state_dir, "first");
    let mut record = load_session_record(&context, "first").unwrap();
    record.provider_resume = Some(
        serde_json::from_value(json!({
            "provider":"claude", "session_id":"provider-first", "capture_method":"fixture",
            "captured_at":"2000-01-01T00:00:00Z", "resume_args":[]
        }))
        .unwrap(),
    );
    crate::write_session_record(&context, &record).unwrap();
    crate::activity::activate_runtime(&context, &record).unwrap();
    let mut event = claude_turn_started_event(&launch, "event-first", "turn-first");
    event.provider_session_id = Some("provider-first".into());
    crate::activity::ingest_event(&context, "first", event).unwrap();
    let inventory = temp.path().join("inventory");
    fs::write(&inventory, "").unwrap();
    let tmux = temp.path().join("tmux");
    fs::write(
        &tmux,
        format!(
            "#!/bin/sh\ncase \"$1\" in list-panes) cat '{}' ;; esac\n",
            inventory.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let cache = Arc::new(crate::glance::ReadCache::with_inventory_window(
        Duration::from_secs(600),
    ));
    let collect = crate::session_views::serve_collector(cache);
    let stopped = collect(&context, &tmux).unwrap();
    assert_eq!(stopped[0].status, "stopped");
    assert!(automatic_retitle_candidate(&stopped[0]).is_none());
    fs::write(
        inventory,
        format!("{}|1|99|$1|100|%1|123|0|0\n", record.tmux_session),
    )
    .unwrap();
    let cached = collect(&context, &tmux).unwrap();
    assert_eq!(cached[0].status, "stopped");
    let live = crate::session_views::list_sessions_for_live_retitle(&context, &tmux)
        .unwrap()
        .unwrap();
    assert_eq!(live[0].status, "running");
    let candidate = automatic_retitle_candidate(&live[0]).expect("live session is eligible");
    assert_eq!(candidate.request.expected.session_incarnation, launch);
    // The collectors schedule a background shadow sample; let it finish before
    // the fixture directory is removed so it cannot recreate it.
    let shadow = session_dir(&context, "first").join("activity.shadow.json");
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        while !shadow.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn stalled_glance_does_not_block_another_target() {
    let (temp, context) = glance_fixture();
    let mut record = test_record("second", "hs-second");
    record.agent = "retired".into();
    fs::create_dir_all(session_dir(&context, "second")).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    let started = temp.path().join("started");
    let tmux = executable(
        &temp.path().join("tmux"),
        &format!(
            r#"#!/bin/sh
case "$*" in
    *'=hs-first:'*) printf 'started\n' > '{}'; exec sleep 10 ;;
    *'=hs-second:'*) printf '99|$2|100|%%2|124|1\nsecond pane\n' ;;
esac
"#,
            started.display(),
        ),
    );
    let app = router(state(&context.state_dir, Some(TOKEN), tmux));
    let stalled = tokio::spawn(call(app.clone(), get("/sessions/first/glance")));
    tokio::time::timeout(Duration::from_secs(3), async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let (status, other) = tokio::time::timeout(
        Duration::from_millis(500),
        call(app, get("/sessions/second/glance")),
    )
    .await
    .expect("an independent target should not wait for the stalled capture");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(other["data"]["glance"]["tail"], "second pane\n");
    let (_, failed) = stalled.await.unwrap();
    assert_eq!(failed["error"]["code"], "tmux-capture-failed");
}

#[tokio::test]
async fn list_refresh_failure_projects_unknown_and_retries_immediately() {
    let (temp, context) = glance_fixture();
    let unavailable = temp.path().join("unavailable");
    let tmux = executable(
        &temp.path().join("tmux"),
        &format!(
            r#"#!/bin/sh
[ ! -f '{}' ] || exit 2
case "$1" in
    list-panes) printf 'hs-first|1|99|$1|100|%%1|123|0|0\n' ;;
    list-windows) printf 'hs-first|1\n' ;;
esac
"#,
            unavailable.display(),
        ),
    );
    let state = state(&context.state_dir, Some(TOKEN), tmux);
    let app = router(state.clone());
    let (_, before) = call(app.clone(), get("/sessions")).await;
    assert_eq!(before["data"]["sessions"][0]["status"], "running");
    fs::write(&unavailable, "").unwrap();
    state.tmux_cache.invalidate();
    let (_, degraded) = call(app.clone(), get("/sessions")).await;
    let expected = crate::session_views::list_sessions(&context, Some(&state.tmux_bin)).unwrap();
    assert_eq!(
        degraded["data"]["sessions"],
        serde_json::to_value(expected).unwrap()
    );
    assert_eq!(degraded["data"]["sessions"][0]["status"], "unknown");
    fs::remove_file(unavailable).unwrap();
    let (_, recovered) = call(app, get("/sessions")).await;
    assert_eq!(recovered["data"]["sessions"][0]["status"], "running");
}

#[tokio::test]
async fn list_does_not_record_an_exit_from_inventory_older_than_the_record() {
    let (temp, context) = glance_fixture();
    let mut record = load_session_record(&context, "first").unwrap();
    record.updated_at = jiff::Timestamp::now()
        .checked_add(jiff::SignedDuration::from_secs(60))
        .unwrap()
        .to_string();
    record.runtime = Some(crate::RuntimeInfo {
        kind: "tmux".into(),
        tmux_session: "hs-first".into(),
        generation: 1,
        started_at: record.updated_at.clone(),
        launch_id: "fixture-launch".into(),
        extra: Default::default(),
    });
    record.extra.insert(
        "delete_tmux_identity".into(),
        json!({"launch_id":"fixture-launch","session_id":"$1","pane_id":"%1","pane_pid":123}),
    );
    crate::write_session_record(&context, &record).unwrap();
    let tmux = executable(&temp.path().join("tmux"), "#!/bin/sh\nexit 0\n");
    let (_, response) = call(
        router(state(&context.state_dir, Some(TOKEN), tmux)),
        get("/sessions"),
    )
    .await;
    assert_eq!(response["data"]["sessions"][0]["status"], "unknown");
    assert_eq!(
        crate::lifecycle::read(&context, "first", 20).unwrap()["records"],
        json!([])
    );
}

#[path = "tmux_read_cache/delta.rs"]
mod delta;

#[path = "tmux_read_cache/retitle_loop.rs"]
mod retitle_loop;

#[path = "tmux_read_cache/write_boundaries.rs"]
mod write_boundaries;

#[path = "write_guard_inventory.rs"]
mod write_guard_inventory;

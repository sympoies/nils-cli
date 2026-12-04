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
        record.agent = "dsh".into();
        fs::create_dir_all(session_dir(&context, id)).unwrap();
        crate::write_session_record(&context, &record).unwrap();
    }
    let calls = temp.path().join("calls");
    let tmux = temp.path().join("tmux");
    fs::write(&tmux, format!("#!/bin/sh\nprintf 'x\\n' >> '{}'\ncase \"$1\" in list-windows) printf 'hs-first|1\\nhs-second|1\\n';; esac\n", calls.display())).unwrap();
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
    record.agent = "dsh".into();
    fs::create_dir_all(session_dir(&context, "first")).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    let inventory = temp.path().join("inventory");
    fs::write(&inventory, "hs-first|1\n").unwrap();
    let tmux = temp.path().join("tmux");
    fs::write(
        &tmux,
        format!(
            "#!/bin/sh\ncase \"$1\" in list-windows) cat '{}' ;; esac\n",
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
    let temp = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: temp.path().join("state"),
        host: None,
    };
    let mut record = test_record("first", "hs-first");
    record.agent = "dsh".into();
    fs::create_dir_all(session_dir(&context, "first")).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    let calls = temp.path().join("calls");
    let tmux = temp.path().join("tmux");
    fs::write(&tmux, format!("#!/bin/sh\nprintf '%s\n' \"$1\" >> '{}'\ncase \"$1\" in capture-pane) printf 'synthetic pane\n';; display-message) printf '1\n';; esac\n", calls.display())).unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let expected = serde_json::to_value(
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
    .unwrap();
    fs::write(&calls, "").unwrap();
    let state = state(&context.state_dir, Some(TOKEN), tmux);
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..12 {
        let app = router(state.clone());
        tasks.spawn(async move { call(app, get("/sessions/first/glance")).await });
    }
    let mut views = Vec::new();
    while let Some(result) = tasks.join_next().await {
        let (status, body) = result.unwrap();
        assert_eq!(status, StatusCode::OK);
        views.push(body["data"]["glance"].clone());
    }
    assert!(views.iter().all(|item| serde_json::to_vec(item).unwrap() == serde_json::to_vec(&expected).unwrap()));
    let count = fs::read_to_string(calls).unwrap().lines().count();
    assert_eq!(count, 3, "concurrent reads should share pane state");
}

#[tokio::test]
async fn glance_does_not_reuse_pane_from_replaced_session() {
    let temp = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: temp.path().join("state"),
        host: None,
    };
    let mut record = test_record("first", "hs-first");
    record.agent = "dsh".into();
    record.runtime = Some(crate::RuntimeInfo {
        kind: "tmux".into(),
        tmux_session: "hs-first".into(),
        generation: 1,
        started_at: "2000-01-01T00:00:00Z".into(),
        launch_id: "old".into(),
        extra: Default::default(),
    });
    fs::create_dir_all(session_dir(&context, "first")).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    let pane = temp.path().join("pane");
    fs::write(&pane, "old pane\n").unwrap();
    let tmux = temp.path().join("tmux");
    fs::write(&tmux, format!("#!/bin/sh\ncase \"$1\" in capture-pane) cat '{}' ;; display-message) printf '1\n' ;; esac\n", pane.display())).unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let state = state(&context.state_dir, Some(TOKEN), tmux);
    let (_, old) = call(router(state.clone()), get("/sessions/first/glance")).await;
    assert_eq!(old["data"]["glance"]["tail"], "old pane\n");
    record.runtime.as_mut().unwrap().generation = 2;
    record.runtime.as_mut().unwrap().launch_id = "new".into();
    crate::write_session_record(&context, &record).unwrap();
    fs::write(&pane, "new pane\n").unwrap();
    let (_, new) = call(router(state), get("/sessions/first/glance")).await;
    assert_eq!(new["data"]["glance"]["tail"], "new pane\n");
}

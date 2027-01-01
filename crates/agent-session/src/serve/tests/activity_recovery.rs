use super::*;
use pretty_assertions::assert_eq;
use tokio::time::{Instant, advance};

struct Recovery {
    _tmp: tempfile::TempDir,
    state: Arc<ServeState>,
    tx: mpsc::Sender<ActivityChange>,
    starts: mpsc::UnboundedReceiver<Instant>,
    lifecycle: watch::Receiver<ActivityBrokerLifecycle>,
    changes: tokio::task::JoinHandle<()>,
    heartbeats: tokio::task::JoinHandle<()>,
}

impl Recovery {
    fn new(collector: SessionCollector) -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        let state = state(tmp.path(), Some(TOKEN), PathBuf::from("tmux"));
        let broker = &state.activity_broker;
        let lifecycle = broker.lifecycle.subscribe();
        let (tx, rx) = mpsc::channel(1);
        let (started, starts) = mpsc::unbounded_channel();
        let changes = tokio::spawn(activity_change_loop_inner(
            broker.log.clone(),
            broker.lifecycle.clone(),
            collector,
            state.context.clone(),
            state.tmux_bin.clone(),
            rx,
            ActivityChangeLoopControls {
                refresh_started: Some(started),
                watch_rearm: Some(Arc::new(|| false)),
            },
        ));
        let heartbeats = tokio::spawn(activity_heartbeat_loop(
            broker.log.clone(),
            broker.lifecycle.clone(),
        ));
        Self {
            _tmp: tmp,
            state,
            tx,
            starts,
            lifecycle,
            changes,
            heartbeats,
        }
    }

    async fn fail_refresh(&mut self) -> Instant {
        self.tx.send(ActivityChange::Refresh).await.unwrap();
        let first = self.starts.recv().await.unwrap();
        self.lifecycle.changed().await.unwrap();
        self.assert_unavailable().await;
        first
    }

    async fn assert_unavailable(&self) {
        let response = router(self.state.clone())
            .oneshot(get_activity_events(None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let data: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(data["error"]["code"], "activity-stream-unavailable");
    }

    async fn close(self) {
        drop(self.tx);
        self.changes.await.unwrap();
        self.heartbeats.await.unwrap();
        assert_eq!(*self.lifecycle.borrow(), ActivityBrokerLifecycle::Degraded);
    }
}

fn synthetic_failure() -> CliError {
    CliError::runtime(
        "session-list-failed",
        "private-message",
        Some(json!({"path":"private/path", "content":"private-content"})),
    )
}

#[tokio::test(start_paused = true)]
async fn activity_broker_recovers_without_another_notification() {
    for changed in [false, true] {
        let calls = AtomicUsize::new(0);
        let mut run = Recovery::new(Arc::new(move |_, _| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(synthetic_failure())
            } else {
                Ok(Vec::new())
            }
        }));
        let broker = run.state.activity_broker.clone();
        if changed {
            broker.log.publish_snapshot(vec![ActivityStreamSession {
                id: "removed".into(),
                turn_state: None,
            }]);
        }
        let mut subscription = broker.subscribe(None).unwrap();
        let initial = subscription.next_event().await.unwrap();
        let mut slow = broker.subscribe(None).unwrap();
        let first = run.fail_refresh().await;
        let reset = subscription
            .next_event()
            .await
            .expect("collector failure reset");
        assert_degraded_reset_survives_consumer_dedupe(&initial, &reset);
        assert_eq!(reset.observed_at, initial.observed_at);
        assert!(subscription.next_event().await.is_none());
        assert!(matches!(
            broker.subscribe(None),
            Err(ActivitySubscribeError::Unavailable)
        ));

        advance(Duration::from_millis(250)).await;
        let retry = run.starts.recv().await;
        if retry.is_some() {
            run.lifecycle.changed().await.unwrap();
        }
        let (_, event, data) =
            parse_activity_sse_frame(&first_activity_sse_frame(run.state.clone(), None).await);
        assert_eq!(retry, Some(first + Duration::from_millis(250)));
        assert_eq!(event, "snapshot");
        assert_eq!(data["sessions"], json!([]));
        assert_eq!(data["stream_id"], initial.stream_id);
        assert!(data["sequence"].as_u64().unwrap() > reset.sequence);
        assert_eq!(slow.next_event().await.unwrap().kind, "reset");
        assert!(slow.next_event().await.is_none());
        let mut recovered = broker.subscribe(None).unwrap();
        assert_eq!(recovered.next_event().await.unwrap().kind, "snapshot");
        advance(ACTIVITY_STREAM_HEARTBEAT_INTERVAL).await;
        assert_eq!(recovered.next_event().await.unwrap().kind, "heartbeat");
        run.close().await;
    }
}

#[tokio::test(start_paused = true)]
async fn activity_retries_respect_backoff_through_storms_and_reset_after_success() {
    let delays = [250, 500, 1000, 2000, 4000, 8000, 15000, 15000, 15000];
    let calls = AtomicUsize::new(0);
    let mut run = Recovery::new(Arc::new(move |_, _| {
        if calls.fetch_add(1, Ordering::SeqCst) == delays.len() {
            Ok(Vec::new())
        } else {
            Err(synthetic_failure())
        }
    }));
    let mut previous = run.fail_refresh().await;
    let sequence = run
        .state
        .activity_broker
        .log
        .sequence
        .load(Ordering::SeqCst);
    for ms in delays {
        let deadline = previous + Duration::from_millis(ms);
        for change in [ActivityChange::Refresh, ActivityChange::Rescan]
            .into_iter()
            .cycle()
            .take(16)
        {
            let _ = run.tx.try_send(change);
            advance(Duration::from_millis(ms / 20)).await;
        }
        advance(deadline - Instant::now() - Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        assert!(run.starts.is_empty());
        run.assert_unavailable().await;
        assert_eq!(
            run.state
                .activity_broker
                .log
                .sequence
                .load(Ordering::SeqCst),
            sequence
        );
        advance(Duration::from_millis(1)).await;
        previous = run.starts.recv().await.unwrap();
        assert_eq!(previous, deadline);
        run.lifecycle.changed().await.unwrap();
    }
    assert_eq!(*run.lifecycle.borrow(), ActivityBrokerLifecycle::Ready);
    let next = run.fail_refresh().await;
    assert_eq!(
        run.starts.recv().await.unwrap() - next,
        Duration::from_millis(250)
    );
    run.close().await;
}

#[tokio::test(start_paused = true)]
async fn activity_terminal_failures_win_over_a_blocked_successful_retry() {
    for watcher_error in [true, false] {
        let (release, blocked) = std::sync::mpsc::channel();
        let blocked = StdMutex::new(blocked);
        let calls = AtomicUsize::new(0);
        let mut run = Recovery::new(Arc::new(move |_, _| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(synthetic_failure());
            }
            blocked.lock().unwrap().recv().unwrap();
            Ok(Vec::new())
        }));
        run.fail_refresh().await;
        run.starts.recv().await.unwrap();
        let broker = &run.state.activity_broker;
        let sequence = broker.log.sequence.load(Ordering::SeqCst);
        if watcher_error {
            activity_watch_callback(
                Err(notify::Error::generic("synthetic")),
                &run.tx,
                &broker.lifecycle,
                &run.state.context.state_dir,
            );
        } else {
            run.tx.send(ActivityChange::RootLost).await.unwrap();
        }
        advance(Duration::from_secs(30)).await;
        assert!(run.starts.is_empty());
        release.send(()).unwrap();
        run.changes.await.unwrap();
        run.heartbeats.await.unwrap();
        assert_eq!(
            *broker.lifecycle.borrow(),
            ActivityBrokerLifecycle::Degraded
        );
        assert_eq!(broker.log.sequence.load(Ordering::SeqCst), sequence);
        let (status, _) = call(router(run.state), get_activity_events(None)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }
}

fn root_lost_event(sessions_root: &std::path::Path) -> notify::Result<NotifyEvent> {
    Ok(
        NotifyEvent::new(EventKind::Remove(notify::event::RemoveKind::Folder))
            .add_path(sessions_root.to_path_buf()),
    )
}

// Both removals arrive with the root present and the capacity-one queue full,
// so only the generation separates the ignored one from the fail-safe degrade
// (sympoies/nils-cli#5429).
#[test]
fn full_queue_root_removal_degrades_only_for_the_current_watch_generation() {
    let tmp = tempfile::TempDir::new().unwrap();
    let sessions_root = tmp.path().join("sessions");
    std::fs::create_dir_all(&sessions_root).unwrap();
    let (lifecycle, _lifecycle_rx) = watch::channel(ActivityBrokerLifecycle::Ready);
    let (tx, mut rx) = mpsc::channel(1);
    let generation = Arc::default();
    let handler = || {
        activity_stream::activity_watch_handler(
            &generation,
            tx.clone(),
            lifecycle.clone(),
            sessions_root.clone(),
        )
    };
    let mut superseded = handler();
    let mut current = handler();

    tx.try_send(ActivityChange::Refresh).expect("occupy queue");
    superseded(root_lost_event(&sessions_root));
    assert_eq!(*lifecycle.borrow(), ActivityBrokerLifecycle::Ready);
    assert_eq!(rx.try_recv(), Ok(ActivityChange::Refresh));
    superseded(root_lost_event(&sessions_root));
    assert_eq!(rx.try_recv(), Err(mpsc::error::TryRecvError::Empty));

    tx.try_send(ActivityChange::Refresh).expect("occupy queue");
    current(root_lost_event(&sessions_root));
    assert_eq!(*lifecycle.borrow(), ActivityBrokerLifecycle::Degraded);
}

// The directory existing again says nothing about the watch: the current
// watcher is still attached to the deleted one and hears nothing more until a
// rearm, so its removal must not turn into a plain refresh.
#[tokio::test(start_paused = true)]
async fn current_root_removal_rearms_even_when_the_root_exists_again() {
    let tmp = tempfile::TempDir::new().unwrap();
    let sessions_root = tmp.path().join("sessions");
    std::fs::create_dir_all(&sessions_root).unwrap();
    let broker = ActivityBroker::for_test(MACHINE);
    let (tx, rx) = mpsc::channel(1);
    let (started, mut starts) = mpsc::unbounded_channel();
    let rearms = Arc::new(AtomicUsize::new(0));
    let observed_rearms = rearms.clone();
    let changes = tokio::spawn(activity_change_loop_inner(
        broker.log.clone(),
        broker.lifecycle.clone(),
        Arc::new(|_, _| Ok(Vec::new())),
        CliContext {
            state_dir: tmp.path().to_path_buf(),
            host: None,
        },
        PathBuf::from("tmux"),
        rx,
        ActivityChangeLoopControls {
            refresh_started: Some(started),
            watch_rearm: Some(Arc::new(move || {
                observed_rearms.fetch_add(1, Ordering::SeqCst);
                true
            })),
        },
    ));

    activity_watch_callback(
        root_lost_event(&sessions_root),
        &tx,
        &broker.lifecycle,
        &sessions_root,
    );
    starts.recv().await.expect("refresh after the removal");
    assert_eq!(rearms.load(Ordering::SeqCst), 1);
    assert_eq!(*broker.lifecycle.borrow(), ActivityBrokerLifecycle::Ready);

    changes.abort();
    let _ = changes.await;
}

#[tokio::test(start_paused = true)]
async fn activity_channel_close_during_backoff_prevents_recovery() {
    let mut run = Recovery::new(Arc::new(|_, _| Err(synthetic_failure())));
    run.fail_refresh().await;
    drop(run.tx);
    run.changes.await.unwrap();
    run.heartbeats.await.unwrap();
    assert_eq!(*run.lifecycle.borrow(), ActivityBrokerLifecycle::Degraded);
    assert!(run.starts.is_empty());
}

#[tokio::test(start_paused = true)]
async fn activity_refresh_warning_is_redacted_and_emitted_once_per_episode() {
    use super::super::activity_recovery::schedule_retry;

    let tmp = tempfile::TempDir::new().unwrap();
    let context = CliContext {
        state_dir: tmp.path().to_path_buf(),
        host: None,
    };
    let collect = |collector| {
        claude_completion::activity_refresh_snapshot(
            collector,
            context.clone(),
            PathBuf::from("tmux"),
        )
    };
    let code = collect(Arc::new(|_, _| Err(synthetic_failure())))
        .await
        .unwrap_err();
    let (lifecycle, _) = watch::channel(ActivityBrokerLifecycle::Ready);
    let warning = schedule_retry(&lifecycle, Duration::from_millis(250), &code).unwrap();
    let (timestamp, text) = warning
        .strip_prefix("warning: ")
        .unwrap()
        .split_once(' ')
        .unwrap();
    timestamp.parse::<jiff::Timestamp>().unwrap();
    assert_eq!(
        text,
        "activity stream snapshot refresh failed code=session-list-failed; retrying"
    );
    assert!(schedule_retry(&lifecycle, Duration::from_millis(500), &code).is_none());
    lifecycle.send_replace(ActivityBrokerLifecycle::Ready);
    let join_code = collect(Arc::new(|_, _| panic!("synthetic task failure")))
        .await
        .unwrap_err();
    assert_eq!(join_code, "serve-task-failed");
    assert!(schedule_retry(&lifecycle, Duration::from_millis(250), &join_code).is_some());
    for unsafe_code in ["private/path".to_owned(), "x".repeat(65)] {
        let code = collect(Arc::new(move |_, _| {
            Err(CliError::runtime(
                unsafe_code.clone(),
                "private-message",
                None,
            ))
        }))
        .await
        .unwrap_err();
        assert_eq!(code, "activity-snapshot-failed");
    }
}

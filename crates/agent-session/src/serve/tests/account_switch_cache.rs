use super::*;
use pretty_assertions::assert_eq;

fn compatible_broker(lock: &GlobalStateLock, root: &Path) -> EnvGuard {
    // The underlying broker, not the publication-advertising wrapper.
    let argv = json!([root.join("claude-broker")]).to_string();
    EnvGuard::set(lock, "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER", &argv)
}

async fn warm_snapshot(state: &ServeState) -> Arc<crate::tmux_inventory::serve::Snapshot> {
    let cache = state.tmux_cache.clone();
    let tmux = state.tmux_bin.clone();
    tokio::task::spawn_blocking(move || cache.snapshot(&tmux).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn claude_account_switch_invalidates_the_read_cache() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    let _compatible = compatible_broker(&lock, tmp.path());
    crate::activity::ingest_event(
        &st.context,
        &record.id,
        idle_account_event(&record, "start", "turn_started"),
    )
    .unwrap();
    crate::activity::ingest_event(
        &st.context,
        &record.id,
        idle_account_event(&record, "done", "turn_completed"),
    )
    .unwrap();
    let warm = warm_snapshot(&st).await;
    let generation = st.tmux_cache.generation();
    let request = json!({
        "account": "beta",
        "expected_session_incarnation": record.runtime.as_ref().unwrap().launch_id,
    });
    // The stop is a write boundary whether or not the resume succeeds.
    let _ = call(
        router(st.clone()),
        put_json("/sessions/idle-switch/account", Some(TOKEN), request),
    )
    .await;
    assert!(st.tmux_cache.generation() > generation);
    assert!(!Arc::ptr_eq(&warm, &warm_snapshot(&st).await));
}

#[tokio::test]
async fn queued_claude_switch_drain_invalidates_the_read_cache() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    let _compatible = compatible_broker(&lock, tmp.path());
    crate::activity::ingest_event(
        &st.context,
        &record.id,
        idle_account_event(&record, "start", "turn_started"),
    )
    .unwrap();
    let queued =
        crate::session_account::switch(&st.context, &record.id, "beta", None, &st.tmux_bin)
            .unwrap();
    assert_eq!(
        serde_json::to_value(queued).unwrap()["claude_account"]["next"]["state"],
        "queued"
    );
    crate::activity::ingest_event(
        &st.context,
        &record.id,
        idle_account_event(&record, "done", "turn_completed"),
    )
    .unwrap();
    let warm = warm_snapshot(&st).await;
    let generation = st.tmux_cache.generation();
    let task = tokio::spawn(account_drain::run(st.clone()));
    let invalidated = tokio::time::timeout(Duration::from_secs(6), async {
        while st.tmux_cache.generation() == generation {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    task.abort();
    let _ = task.await;
    invalidated.expect("the queued switch must invalidate the read cache");
    let current = load_session_record(&st.context, &record.id).unwrap();
    let view = serde_json::to_value(crate::claude_account::view_for_record(&current)).unwrap();
    assert_eq!(view["selected_account"], "beta");
    assert!(!Arc::ptr_eq(&warm, &warm_snapshot(&st).await));
}

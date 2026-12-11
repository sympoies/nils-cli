use super::*;
use pretty_assertions::assert_eq;

/// The automatic retitle loop admits from the live inventory, so a warm shared
/// snapshot that predates a transition must not be reused by it.
#[tokio::test]
async fn auto_retitle_loop_refreshes_inventory_instead_of_reusing_the_warm_snapshot() {
    let lock = nils_test_support::GlobalStateLock::new();
    let temp = tempfile::tempdir().unwrap();
    let codex_bin = temp.path().join("codex");
    fs::write(&codex_bin, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&codex_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let config = json!({
        "provider": "codex_subscription",
        "account_selection": "default_with_capacity",
        "codex_bin": codex_bin,
        "model": "fixture-model",
    })
    .to_string();
    let _config = nils_test_support::EnvGuard::set(&lock, crate::retitle::CONFIG_ENV, &config);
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
    // The live-inventory view the loop polls schedules a detached shadow-sampler
    // thread, which outlives this test's task abort and can recreate the fixture
    // while its tempdir drops (class 3 in docs/specs/test-temp-directory-policy.md).
    // Sampling is incidental here, so do not start it: seed a recent cached
    // observation so the production cooldown gate in annotate_for_view returns
    // before it schedules a sampler.
    fs::write(
        crate::session_dir(&context, "first").join("activity.shadow.json"),
        serde_json::to_vec(&json!({
            "schema_version": "agent-session.activity-shadow.v1",
            "runtime_id": launch.as_str(),
            "runtime_generation": 1,
            "observation": {
                "observer_version": "claude-agents.v1",
                "rule_id": "claude_agents_idle",
                "projection": "waiting",
                "observed_at": jiff::Timestamp::now().to_string(),
                "disagrees": false,
            },
        }))
        .unwrap(),
    )
    .unwrap();
    let inventory = temp.path().join("inventory");
    let calls = temp.path().join("calls");
    fs::write(&inventory, "").unwrap();
    let tmux = executable(
        &temp.path().join("tmux"),
        &format!(
            "#!/bin/sh\ncase \"$1\" in list-panes) printf 'x\\n' >> '{}'; cat '{}' ;; esac\n",
            calls.display(),
            inventory.display()
        ),
    );
    let state = state(&context.state_dir, Some(TOKEN), tmux.clone());
    assert!(state.retitle.configured_provider_kind().is_some());
    let cache = state.tmux_cache.clone();
    let warm_tmux = tmux.clone();
    tokio::task::spawn_blocking(move || cache.snapshot(&warm_tmux).unwrap())
        .await
        .unwrap();
    fs::write(
        &inventory,
        format!("{}|1|99|$1|100|%1|123|0|0\n", record.tmux_session),
    )
    .unwrap();
    let task = tokio::spawn(auto_retitle_loop(state));
    let refreshed = tokio::time::timeout(Duration::from_secs(5), async {
        while fs::read_to_string(&calls)
            .unwrap_or_default()
            .lines()
            .count()
            < 2
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    task.abort();
    let _ = task.await;
    assert!(
        refreshed.is_ok(),
        "the retitle loop must probe tmux itself while the shared snapshot is warm"
    );
    // The live-inventory view the loop polls schedules a detached shadow-sampler
    // thread, which outlives this test's task abort and can recreate the fixture
    // while its tempdir drops (class 3 in docs/specs/test-temp-directory-policy.md).
    // A spawned sampler creates its lock within milliseconds and never removes it,
    // so poll briefly for that lock instead of checking once: the seeded cooldown
    // keeps the sampler from ever being scheduled, and the wait keeps a regressed
    // schedule from slipping past the check by losing a race.
    let shadow_lock = crate::session_dir(&context, "first").join(".activity.shadow.lock");
    let sampled_lock = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if shadow_lock.exists() {
                return Some(shadow_lock);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .ok()
    .flatten();
    assert_eq!(
        sampled_lock, None,
        "the live-inventory view scheduled a detached shadow sampler; it outlives the test and leaks the tempdir"
    );
}

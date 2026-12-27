//! A prompt submitted while Claude compacts its context is never pasted into
//! the pane, where Claude would drop it. It waits, unlocked, until compaction
//! ends and is then delivered once.
use super::*;
use pretty_assertions::assert_eq;

const PROMPT: &str = "Continue with the next task.";

const COMPACTING_PANE: &str = "● Earlier answer.
✻ Compacting conversation… (12s · esc to interrupt)
────────────────────────────────────────
❯\u{a0}
────────────────────────────────────────
  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← for agents
";

const IDLE_PANE: &str = "● Earlier answer.
────────────────────────────────────────
❯\u{a0}
────────────────────────────────────────
  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← for agents
";

/// A tmux stub whose pane shows compaction while the `compacting` marker file
/// exists and ignores input sent in that window, as Claude does. Afterwards
/// the pane is idle until Enter, then lists the prompt as queued.
pub(super) fn compaction_tmux(dir: &Path, compacting: bool) -> PathBuf {
    let bin = minimal_tmux(dir);
    let queued = QUEUED_CLAUDE_PANE.replace("Second queued message.", PROMPT);
    for (name, pane) in [
        ("compacting-pane", COMPACTING_PANE),
        ("idle-pane", IDLE_PANE),
        ("queued-pane", queued.as_str()),
    ] {
        fs::write(dir.join(name), pane).unwrap();
        fs::write(dir.join(format!("{name}.styled")), pane).unwrap();
    }
    if compacting {
        fs::write(dir.join("compacting"), "").unwrap();
    }
    let script = fs::read_to_string(&bin).unwrap().replace(
        "  capture-pane) printf 'pane\\n'; exit 0 ;;",
        &format!(
            "  load-buffer|paste-buffer|send-keys) if [ -f '{d}/compacting' ]; then echo \"$1\" >> '{d}/input-while-compacting'; exit 0; fi; echo \"$1\" >> '{d}/input-calls'; case \"$*\" in *Enter*) touch '{d}/entered' ;; esac; exit 0 ;;\n  capture-pane) if [ -f '{d}/compacting' ]; then pane='{d}/compacting-pane'; elif [ -f '{d}/entered' ]; then pane='{d}/queued-pane'; else pane='{d}/idle-pane'; fi; case \"$*\" in *' -e '*) cat \"$pane.styled\" ;; *) cat \"$pane\" ;; esac; exit 0 ;;",
            d = dir.display(),
        ),
    );
    fs::write(&bin, script).unwrap();
    nils_test_support::make_executable_and_warm(&bin);
    bin
}

async fn submit(st: &Arc<ServeState>, id: &str, launch: &str) -> (StatusCode, Value) {
    call(
        router(st.clone()),
        post_json(
            &format!("/sessions/{id}/prompt/v2"),
            Some(TOKEN),
            json!({"text": PROMPT, "expected_session_incarnation": launch, "request_id": "compact-attempt"}),
        ),
    )
    .await
}

#[tokio::test]
async fn prompt_submitted_during_compaction_is_delivered_once_after_it_ends() {
    let tmp = tempfile::TempDir::new().unwrap();
    let id = "claude-compacting";
    let launch = seed_claude_prompt_session(tmp.path(), id);
    let st = state(tmp.path(), Some(TOKEN), compaction_tmux(tmp.path(), true));
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();
    let marker = tmp.path().join("compacting");
    let finish = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        fs::remove_file(marker).unwrap();
    });

    let (status, body) = call(
        router(st.clone()),
        post_json(
            &format!("/sessions/{id}/prompt/v2"),
            Some(TOKEN),
            json!({"text": PROMPT, "expected_session_incarnation": launch,
                "request_id": "compact-attempt", "telegram_message_id": "789"}),
        ),
    )
    .await;
    finish.await.unwrap();
    assert_telegram_origin(tmp.path(), id, "789");

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted", "{body}");
    assert!(
        !tmp.path().join("input-while-compacting").exists(),
        "the prompt was pasted while compaction was running"
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("input-calls"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["load-buffer", "paste-buffer", "send-keys"]
    );
}

#[tokio::test]
async fn idle_session_prompt_is_delivered_immediately() {
    let tmp = tempfile::TempDir::new().unwrap();
    let id = "claude-idle-after-compaction";
    let launch = seed_claude_prompt_session(tmp.path(), id);
    let st = state(tmp.path(), Some(TOKEN), compaction_tmux(tmp.path(), false));
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();

    let (status, body) = submit(&st, id, &launch).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted", "{body}");
    assert_eq!(
        fs::read_to_string(tmp.path().join("input-calls"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["load-buffer", "paste-buffer", "send-keys"]
    );
}

#[tokio::test]
async fn prompt_outlasting_the_compaction_wait_is_a_retryable_refusal_that_is_never_pasted() {
    crate::prompt_delivery::compaction::set_queue_wait_for_test(Duration::from_millis(500));
    let tmp = tempfile::TempDir::new().unwrap();
    let id = "claude-compaction-timeout";
    let launch = seed_claude_prompt_session(tmp.path(), id);
    let st = state(tmp.path(), Some(TOKEN), compaction_tmux(tmp.path(), true));
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();

    let (status, body) = submit(&st, id, &launch).await;

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let receipt = &body["error"]["details"]["receipt"];
    assert_eq!(receipt["outcome"], "refused", "{body}");
    assert_eq!(receipt["code"], "claude-compaction-in-progress", "{body}");
    assert!(!tmp.path().join("input-while-compacting").exists());
    assert!(!tmp.path().join("input-calls").exists());
}

async fn lookup(st: &Arc<ServeState>, id: &str, launch: &str) -> (StatusCode, Value) {
    call(
        router(st.clone()),
        get_auth(
            &format!(
                "/sessions/{id}/prompt/v2/receipts/compact-attempt?expected_session_incarnation={launch}"
            ),
            Some(TOKEN),
        ),
    )
    .await
}

/// The client gives up after one second; the daemon must still finish the attempt.
async fn submit_then_disconnect(st: &Arc<ServeState>, id: &str, launch: &str) {
    let abandoned = tokio::time::timeout(Duration::from_secs(1), submit(st, id, launch)).await;
    assert!(abandoned.is_err(), "the request must still be waiting");
}

async fn terminal_receipt(st: &Arc<ServeState>, id: &str, launch: &str) -> Value {
    for _ in 0..80 {
        let (_, body) = lookup(st, id, launch).await;
        let receipt = body["data"]["receipt"].clone();
        if receipt["outcome"] != "pending" && receipt["outcome"] != "unknown" {
            return receipt;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the attempt never reached a terminal receipt");
}

#[tokio::test]
async fn disconnected_client_still_gets_one_paste_when_compaction_ends() {
    let tmp = tempfile::TempDir::new().unwrap();
    let id = "claude-disconnect-submitted";
    let launch = seed_claude_prompt_session(tmp.path(), id);
    let st = state(tmp.path(), Some(TOKEN), compaction_tmux(tmp.path(), true));
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();

    submit_then_disconnect(&st, id, &launch).await;
    fs::remove_file(tmp.path().join("compacting")).unwrap();
    let receipt = terminal_receipt(&st, id, &launch).await;

    assert_eq!(receipt["outcome"], "submitted", "{receipt}");
    assert_eq!(
        waiting_markers(&st.context.state_dir, id),
        0,
        "marker gone after the paste"
    );
    assert!(!tmp.path().join("input-while-compacting").exists());
    assert_eq!(
        fs::read_to_string(tmp.path().join("input-calls"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["load-buffer", "paste-buffer", "send-keys"]
    );
}

#[tokio::test]
async fn disconnected_client_gets_a_refusal_when_compaction_outlasts_the_bound() {
    crate::prompt_delivery::compaction::set_queue_wait_for_test(Duration::from_millis(1500));
    let tmp = tempfile::TempDir::new().unwrap();
    let id = "claude-disconnect-refused";
    let launch = seed_claude_prompt_session(tmp.path(), id);
    let st = state(tmp.path(), Some(TOKEN), compaction_tmux(tmp.path(), true));
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();

    submit_then_disconnect(&st, id, &launch).await;
    let receipt = terminal_receipt(&st, id, &launch).await;

    assert_eq!(receipt["outcome"], "refused", "{receipt}");
    assert_eq!(
        receipt["code"], "claude-compaction-in-progress",
        "{receipt}"
    );
    assert!(!tmp.path().join("input-while-compacting").exists());
    assert!(!tmp.path().join("input-calls").exists());
}

#[tokio::test]
async fn same_key_retry_during_the_wait_is_pending_and_never_pastes_twice() {
    let tmp = tempfile::TempDir::new().unwrap();
    let id = "claude-disconnect-pending";
    let launch = seed_claude_prompt_session(tmp.path(), id);
    let st = state(tmp.path(), Some(TOKEN), compaction_tmux(tmp.path(), true));
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();

    submit_then_disconnect(&st, id, &launch).await;
    let (status, body) = submit(&st, id, &launch).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "pending", "{body}");
    fs::remove_file(tmp.path().join("compacting")).unwrap();
    let receipt = terminal_receipt(&st, id, &launch).await;

    assert_eq!(receipt["outcome"], "submitted", "{receipt}");
    assert_eq!(
        fs::read_to_string(tmp.path().join("input-calls"))
            .unwrap()
            .lines()
            .count(),
        3,
        "exactly one paste"
    );
}

fn waiting_markers(state_dir: &Path, id: &str) -> usize {
    let dir = state_dir.join("sessions").join(id);
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "waiting"))
                .count()
        })
        .unwrap_or(0)
}

#[tokio::test]
async fn restart_during_the_wait_ends_in_a_terminal_refusal_without_a_paste() {
    let tmp = tempfile::TempDir::new().unwrap();
    let id = "claude-restart-abandoned";
    let launch = seed_claude_prompt_session(tmp.path(), id);
    let st = state(tmp.path(), Some(TOKEN), compaction_tmux(tmp.path(), true));
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();

    // The first daemon dies mid-wait: its runtime is dropped with the attempt.
    let (st_first, id_first, launch_first) = (st.clone(), id.to_string(), launch.clone());
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let abandoned = runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(1),
                submit(&st_first, &id_first, &launch_first),
            )
            .await
        });
        assert!(abandoned.is_err());
        // The forgotten runtime owns no temp directory; the test's own TempDir still drops.
        // tempdir-leak-audit: allow — a killed daemon runs no destructors.
        std::mem::forget(runtime);
    })
    .join()
    .unwrap();
    assert_eq!(
        waiting_markers(&st.context.state_dir, id),
        1,
        "the wait is recorded"
    );
    // The first daemon wrote the marker under another boot's identity.
    let marker = fs::read_dir(st.context.state_dir.join("sessions").join(id))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "waiting"))
        .unwrap();
    fs::write(marker, "previous-boot").unwrap();
    let (_, body) = lookup(&st, id, &launch).await;
    assert_eq!(body["data"]["receipt"]["outcome"], "pending", "{body}");

    // The restarted daemon's startup recovery settles the claim.
    let _listener = super::super::cleanup::bind_listener_and_start_delete_tombstone_cleanup(
        &st.context,
        "127.0.0.1:0".parse().unwrap(),
        &st.tmux_bin,
        st.tmux_cache.clone(),
    )
    .await
    .unwrap();
    let receipt = terminal_receipt(&st, id, &launch).await;

    assert_eq!(receipt["outcome"], "refused", "{receipt}");
    assert_eq!(receipt["code"], "prompt-attempt-abandoned", "{receipt}");
    assert!(!tmp.path().join("input-while-compacting").exists());
    assert!(!tmp.path().join("input-calls").exists());
    assert_eq!(waiting_markers(&st.context.state_dir, id), 0);
}

#[tokio::test]
async fn a_saturated_session_refuses_a_keyed_attempt_terminally() {
    let tmp = tempfile::TempDir::new().unwrap();
    let id = "claude-saturated";
    let launch = seed_claude_prompt_session(tmp.path(), id);
    let st = state(tmp.path(), Some(TOKEN), compaction_tmux(tmp.path(), false));
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();
    let _held: Vec<_> = (0..8)
        .map(|_| super::super::prompt_receipts::waiting::acquire(id).expect("free slot"))
        .collect();

    let (status, body) = submit(&st, id, &launch).await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(
        body["error"]["details"]["receipt"]["code"], "prompt-attempts-saturated",
        "{body}"
    );
    let receipt = terminal_receipt(&st, id, &launch).await;
    assert_eq!(receipt["outcome"], "refused", "{receipt}");
    assert!(!tmp.path().join("input-calls").exists());
}

#[test]
fn the_before_paste_hook_runs_before_input_and_a_failure_blocks_the_paste() {
    let tmp = tempfile::TempDir::new().unwrap();
    let id = "claude-before-paste";
    let launch = seed_claude_prompt_session(tmp.path(), id);
    let st = state(tmp.path(), Some(TOKEN), compaction_tmux(tmp.path(), false));
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();
    let input = tmp.path().join("input-calls");

    let refused = crate::prompt_delivery::deliver_claude_structured_prompt_locked(
        &st.context,
        id,
        &launch,
        PROMPT,
        &st.tmux_bin,
        &|| {
            Err(CliError::runtime(
                "prompt-receipt-storage-unavailable",
                "marker could not be cleared",
                None,
            ))
        },
        None,
    );
    assert_eq!(
        refused.err().map(|error| error.code().to_string()),
        Some("prompt-receipt-storage-unavailable".to_string())
    );
    assert!(!input.exists(), "a failed hook must block the paste");

    let delivered = crate::prompt_delivery::deliver_claude_structured_prompt_locked(
        &st.context,
        id,
        &launch,
        PROMPT,
        &st.tmux_bin,
        &|| {
            assert!(!input.exists(), "the hook runs before any input");
            Ok(())
        },
        None,
    );
    assert!(delivered.is_ok());
    assert!(input.exists());
}

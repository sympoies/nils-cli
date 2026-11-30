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
fn compaction_tmux(dir: &Path, compacting: bool) -> PathBuf {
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

    let (status, body) = submit(&st, id, &launch).await;
    finish.await.unwrap();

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

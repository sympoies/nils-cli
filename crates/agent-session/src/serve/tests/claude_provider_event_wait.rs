//! A provider event that holds the ingress lock refuses a Claude prompt before
//! its paste. The prompt waits, unlocked, and ends either delivered once or
//! proven unsent; after the paste it is never reported as unsent.
use super::claude_compaction_queue::compaction_tmux;
use super::*;
use pretty_assertions::assert_eq;

const PROMPT: &str = "Continue with the next task.";
const PASTED_ONCE: [&str; 3] = ["load-buffer", "paste-buffer", "send-keys"];

struct Claude {
    tmp: tempfile::TempDir,
    st: Arc<ServeState>,
    id: &'static str,
    launch: String,
}

impl Claude {
    fn idle(id: &'static str) -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        let launch = seed_claude_prompt_session(tmp.path(), id);
        let st = state(tmp.path(), Some(TOKEN), compaction_tmux(tmp.path(), false));
        let record = load_session_record(&st.context, id).unwrap();
        crate::activity::activate_runtime(&st.context, &record).unwrap();
        Self {
            tmp,
            st,
            id,
            launch,
        }
    }

    /// Hold the lock a provider event writer holds until the guard drops.
    fn pending_event(&self) -> std::fs::File {
        crate::activity::pending::probe_lock(&self.st.context, self.id)
            .unwrap()
            .expect("free ingress lock")
    }

    async fn submit(&self, request_id: &str) -> (StatusCode, Value) {
        call(
            router(self.st.clone()),
            post_json(
                &format!("/sessions/{}/prompt/v2", self.id),
                Some(TOKEN),
                json!({"text": PROMPT, "expected_session_incarnation": self.launch,
                    "request_id": request_id}),
            ),
        )
        .await
    }

    fn input_calls(&self) -> Vec<String> {
        fs::read_to_string(self.tmp.path().join("input-calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// An attempt has met the pending event and will try again.
    async fn wait_recorded(&self) {
        let dir = self.st.context.state_dir.join("sessions").join(self.id);
        wait_until(|| {
            fs::read_dir(&dir).is_ok_and(|entries| {
                entries
                    .flatten()
                    .any(|entry| entry.path().extension().is_some_and(|ext| ext == "waiting"))
            })
        })
        .await;
    }

    /// Replace one line of the tmux stub's input branch.
    fn after_input_is_logged(&self, shell: &str) {
        let bin = &self.st.tmux_bin;
        let logged = format!(
            "echo \"$1\" >> '{}/input-calls';",
            self.tmp.path().display()
        );
        let script = fs::read_to_string(bin).unwrap();
        assert!(script.contains(&logged));
        fs::write(bin, script.replace(&logged, &format!("{logged} {shell}"))).unwrap();
    }
}

async fn wait_until(mut ready: impl FnMut() -> bool) {
    for _ in 0..500 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the awaited state never appeared");
}

#[tokio::test]
async fn an_event_that_ends_within_the_wait_leaves_one_paste_and_one_enter() {
    let claude = Claude::idle("claude-event-released");
    let ingress = claude.pending_event();
    let release = async {
        claude.wait_recorded().await;
        // The event writer needs the record lock, so the wait must not hold it.
        let context = claude.st.context.clone();
        let id = claude.id;
        let unlocked = tokio::task::spawn_blocking(move || {
            crate::acquire_session_record_lock_timed(&context, id, Duration::from_secs(2)).is_ok()
        })
        .await
        .unwrap();
        drop(ingress);
        unlocked
    };

    let ((status, body), unlocked) = tokio::join!(claude.submit("attempt-1"), release);

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted", "{body}");
    assert!(unlocked, "the record lock was held across the wait");
    assert_eq!(claude.input_calls(), PASTED_ONCE);
}

#[tokio::test]
async fn an_event_that_outlasts_the_wait_is_refused_and_a_new_request_id_resends() {
    let claude = Claude::idle("claude-event-held");
    let ingress = claude.pending_event();

    let (_, body) = claude.submit("attempt-1").await;

    let receipt = &body["error"]["details"]["receipt"];
    assert_eq!(receipt["outcome"], "refused", "{body}");
    assert_eq!(receipt["code"], "send-provider-event-pending", "{body}");
    assert_eq!(claude.input_calls(), Vec::<String>::new());
    let session = claude.st.context.state_dir.join("sessions").join(claude.id);
    assert!(!session.join("stranded-input.json").exists());
    drop(ingress);
    let (status, settled) = call(
        router(claude.st.clone()),
        post_json(
            &format!(
                "/sessions/{}/prompt/v2/attempt-1/settle?expected_session_incarnation={}",
                claude.id, claude.launch
            ),
            Some(TOKEN),
            json!({}),
        ),
    )
    .await;
    assert_eq!(
        settled["error"]["details"]["receipt"]["outcome"], "refused",
        "{status} {settled}"
    );
    assert_eq!(claude.input_calls(), Vec::<String>::new());

    let (status, body) = claude.submit("attempt-2").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted", "{body}");
    assert_eq!(claude.input_calls(), PASTED_ONCE);
}

#[tokio::test]
async fn a_failure_before_the_paste_is_refused_as_not_sent() {
    let claude = Claude::idle("claude-evidence-unwritable");
    let session = claude.st.context.state_dir.join("sessions").join(claude.id);
    fs::create_dir(session.join("stranded-input.json")).unwrap();

    let (_, body) = claude.submit("attempt-1").await;

    assert_eq!(
        body["error"]["details"]["receipt"]["outcome"], "refused",
        "{body}"
    );
    assert_eq!(claude.input_calls(), Vec::<String>::new());
}

#[tokio::test]
async fn a_failed_enter_after_the_paste_stays_unknown_and_is_not_repeated() {
    let claude = Claude::idle("claude-enter-failed");
    claude.after_input_is_logged("if [ \"$1\" = send-keys ]; then exit 1; fi;");

    let (_, body) = claude.submit("attempt-1").await;

    assert_eq!(
        body["error"]["details"]["receipt"]["outcome"], "unknown",
        "{body}"
    );
    assert_eq!(claude.input_calls(), PASTED_ONCE);
}

#[tokio::test]
async fn a_provider_event_cannot_take_the_ingress_lock_between_paste_and_enter() {
    let claude = Claude::idle("claude-event-after-paste");
    let hold = claude.tmp.path().join("hold-paste");
    fs::write(&hold, "").unwrap();
    claude.after_input_is_logged(&format!(
        "if [ \"$1\" = paste-buffer ]; then n=0; while [ -f '{}' ] && [ $n -lt 100 ]; do n=$((n+1)); sleep 0.05; done; fi;",
        hold.display()
    ));
    let probe = async {
        wait_until(|| claude.input_calls().contains(&"paste-buffer".to_string())).await;
        let pending =
            crate::activity::pending::event_pending(&claude.st.context, claude.id).unwrap();
        fs::remove_file(&hold).unwrap();
        pending
    };

    let ((status, body), fenced) = tokio::join!(claude.submit("attempt-1"), probe);

    assert!(fenced, "the ingress lock was free between paste and Enter");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(claude.input_calls(), PASTED_ONCE);
}

#[tokio::test]
async fn a_draft_typed_during_the_wait_refuses_the_next_attempt() {
    let claude = Claude::idle("claude-draft-while-waiting");
    // Held until the request returns: an attempt that read the composer before
    // the draft appeared still cannot paste.
    let _ingress = claude.pending_event();
    let type_draft = async {
        claude.wait_recorded().await;
        let draft = "● Earlier answer.\n────────────────────────────────────────\n❯\u{a0}half typed\n────────────────────────────────────────\n  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← for agents\n";
        for name in ["idle-pane", "idle-pane.styled"] {
            // Replace whole, so no capture reads a half-written pane.
            let staged = claude.tmp.path().join("draft-pane");
            fs::write(&staged, draft).unwrap();
            fs::rename(&staged, claude.tmp.path().join(name)).unwrap();
        }
    };

    let ((_, body), ()) = tokio::join!(claude.submit("attempt-1"), type_draft);

    let receipt = &body["error"]["details"]["receipt"];
    assert_eq!(receipt["outcome"], "refused", "{body}");
    assert_eq!(receipt["code"], "composer-not-empty", "{body}");
    assert_eq!(claude.input_calls(), Vec::<String>::new());
}

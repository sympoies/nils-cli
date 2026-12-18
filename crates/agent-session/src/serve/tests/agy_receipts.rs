//! agy sessions on the keyed prompt receipt route, against a scripted bridge.
use super::*;
use crate::agy::send_tests::PROVIDER;
use crate::agy::turn_tests::{Harness, harness_with};
use pretty_assertions::assert_eq;

const ID: &str = "agy-keyed";
const REQUEST: &str = "attempt-1";
const TEXT: &str = "synthetic keyed body";

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

struct Keyed {
    harness: Harness,
    state: Arc<ServeState>,
    launch: String,
    transcript: PathBuf,
}

impl Keyed {
    fn new() -> Self {
        let harness = harness_with(PROVIDER);
        harness.start_idle(ID);
        // Count every tmux invocation so a pane write is observable.
        let wrapper = harness.root.join("recording-tmux");
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
                harness.root.join("tmux.log").display(),
                harness.tmux.0.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        let state = state(&harness.context.state_dir, Some(TOKEN), wrapper);
        let record = load_session_record(&state.context, ID).unwrap();
        let launch = record.runtime.as_ref().unwrap().launch_id.clone();
        let provider = record.provider_resume.as_ref().unwrap().session_id.clone();
        let home = crate::runtime_extra_string(&record, "agy_acp_home").unwrap();
        let transcript = Path::new(home)
            .join(".gemini/antigravity-cli/brain")
            .join(provider)
            .join(".system_generated/logs/transcript_full.jsonl");
        Self {
            harness,
            state,
            launch,
            transcript,
        }
    }

    fn tmux_writes(&self) -> usize {
        fs::read_to_string(self.harness.root.join("tmux.log"))
            .unwrap_or_default()
            .lines()
            .filter(|line| {
                ["send-keys", "paste-buffer", "load-buffer", "set-buffer"]
                    .iter()
                    .any(|verb| line.contains(verb))
            })
            .count()
    }

    fn prompts(&self) -> usize {
        fs::read_to_string(self.harness.root.join("prompts")).map_or(0, |text| text.lines().count())
    }

    async fn submit(&self, text: &str, incarnation: &str) -> (StatusCode, Value) {
        let body = json!({"text":text, "expected_session_incarnation":incarnation,
            "request_id":REQUEST});
        call(
            router(self.state.clone()),
            post_json(&format!("/sessions/{ID}/prompt/v2"), Some(TOKEN), body),
        )
        .await
    }

    async fn lookup(&self) -> Value {
        let (_, body) = call(
            router(self.state.clone()),
            get_auth(
                &format!(
                    "/sessions/{ID}/prompt/v2/receipts/{REQUEST}?expected_session_incarnation={}",
                    self.launch
                ),
                Some(TOKEN),
            ),
        )
        .await;
        body["data"]["receipt"].clone()
    }

    /// Append one completed user row, as agy writes it to its transcript.
    fn user_turn(&self, text: &str) {
        let row = json!({"status":"DONE", "step_index":0, "type":"USER_INPUT",
            "source":"USER_EXPLICIT", "created_at":"2026-01-02T03:04:05Z",
            "content":format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>")});
        fs::create_dir_all(self.transcript.parent().unwrap()).unwrap();
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.transcript)
            .unwrap();
        std::io::Write::write_all(&mut file, format!("{row}\n").as_bytes()).unwrap();
    }
}

#[test]
fn bridge_ack_is_submitted_without_touching_the_pane() {
    let keyed = Keyed::new();
    block_on(async {
        let (status, body) = keyed.submit(TEXT, &keyed.launch).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["receipt"]["outcome"], "submitted", "{body}");
        assert_eq!(body["data"]["receipt"]["delivery_proof"], "bridge_ack");
        assert_eq!(keyed.prompts(), 1);
        assert_eq!(keyed.tmux_writes(), 0);
    });
}

#[test]
fn busy_bridge_is_refused() {
    let keyed = Keyed::new();
    block_on(async {
        assert_eq!(keyed.submit(TEXT, &keyed.launch).await.0, StatusCode::OK);
        let body = {
            let body = json!({"text":"second body", "expected_session_incarnation":keyed.launch,
            "request_id":"attempt-2"});
            call(
                router(keyed.state.clone()),
                post_json(&format!("/sessions/{ID}/prompt/v2"), Some(TOKEN), body),
            )
            .await
            .1
        };
        assert_eq!(
            body["error"]["details"]["receipt"]["outcome"], "refused",
            "{body}"
        );
        assert_eq!(keyed.prompts(), 1);
    });
}

#[test]
fn oversized_text_and_stale_incarnation_are_refused_before_dispatch() {
    let keyed = Keyed::new();
    block_on(async {
        let (_, body) = keyed.submit(&"\"".repeat(16 * 1024), &keyed.launch).await;
        assert_eq!(body["error"]["code"], "prompt-too-large", "{body}");
        let (_, body) = keyed.submit(TEXT, "stale-launch").await;
        assert_eq!(
            body["error"]["code"], "session-incarnation-conflict",
            "{body}"
        );
        assert_eq!(keyed.prompts(), 0);
        assert_eq!(keyed.tmux_writes(), 0);
    });
}

#[test]
fn unknown_receipt_upgrades_only_on_the_whole_new_user_turn() {
    let keyed = Keyed::new();
    block_on(async {
        // An identical turn that predates the dispatch is baseline, not proof.
        keyed.user_turn(TEXT);
        keyed.harness.touch("silent");
        let (_, body) = keyed.submit(TEXT, &keyed.launch).await;
        assert_eq!(
            body["error"]["details"]["receipt"]["outcome"], "unknown",
            "{body}"
        );
        assert_eq!(keyed.lookup().await["outcome"], "unknown");
        // A partial or different turn does not match.
        keyed.user_turn("synthetic keyed");
        keyed.user_turn(&format!("{TEXT} and more"));
        assert_eq!(keyed.lookup().await["outcome"], "unknown");
        keyed.user_turn(TEXT);
        let receipt = keyed.lookup().await;
        assert_eq!(receipt["outcome"], "submitted", "{receipt}");
        assert_eq!(receipt["delivery_proof"], "transcript_match");
    });
}

#[test]
fn two_new_identical_turns_stay_unknown() {
    let keyed = Keyed::new();
    block_on(async {
        keyed.harness.touch("silent");
        keyed.submit(TEXT, &keyed.launch).await;
        keyed.user_turn(TEXT);
        keyed.user_turn(TEXT);
        assert_eq!(keyed.lookup().await["outcome"], "unknown");
    });
}

#[test]
fn unkeyed_and_unsupported_requests_are_refused_before_the_bridge() {
    let keyed = Keyed::new();
    block_on(async {
        let uri = format!("/sessions/{ID}/prompt/v2");
        let cases = [
            // No request_id: agy has no unkeyed route.
            json!({"text":TEXT, "expected_session_incarnation":keyed.launch}),
            json!({"text":"/compact", "expected_session_incarnation":keyed.launch,
                "request_id":"command"}),
            json!({"text":"/foo", "expected_session_incarnation":keyed.launch,
                "request_id":"slash"}),
        ];
        for body in cases {
            let (status, response) = call(
                router(keyed.state.clone()),
                post_json(&uri, Some(TOKEN), body.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}: {response}");
            let code = response["error"]["code"].as_str().unwrap_or_default();
            assert!(
                code == "structured-prompt-unsupported",
                "{body}: {response}"
            );
        }
    });
    assert_eq!(keyed.prompts(), 0);
    assert_eq!(keyed.tmux_writes(), 0);
}

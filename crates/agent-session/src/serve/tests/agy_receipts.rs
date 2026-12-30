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
                "#!/bin/sh\n[ \"$1\" != warm ] || exit 0\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
                harness.root.join("tmux.log").display(),
                harness.tmux.0.display()
            ),
        )
        .unwrap();
        nils_test_support::make_executable_and_warm(&wrapper);
        let mut state = state(&harness.context.state_dir, Some(TOKEN), wrapper);
        let dir = state.context.state_dir.clone();
        Arc::get_mut(&mut state).unwrap().history_catalog = Arc::new(
            provider_history::HistoryCatalog::new(
                Vec::new(),
                provider_history::archive_root(&dir),
                provider_history::star_root(&dir),
            )
            .with_session_state_dir(dir),
        );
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

impl Keyed {
    async fn shell(&self, text: &str) -> (StatusCode, Value) {
        self.shell_key(text, REQUEST).await
    }

    async fn shell_key(&self, text: &str, key: &str) -> (StatusCode, Value) {
        call(
            router(self.state.clone()),
            post_json(
                &format!("/sessions/{ID}/shell/v1"),
                Some(TOKEN),
                json!({"text": text, "expected_session_incarnation": self.launch,
                "request_id": key}),
            ),
        )
        .await
    }

    async fn history(&self, query: &str) -> Value {
        let record = load_session_record(&self.state.context, ID).unwrap();
        let history = provider_history::stable_history_id(
            "agy",
            None,
            &record.provider_resume.unwrap().session_id,
        );
        let (status, body) = call(
            router(self.state.clone()),
            get_auth(
                &format!("/history/sessions/{history}/messages?{query}"),
                Some(TOKEN),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["data"].clone()
    }
}

#[test]
fn agy_shell_idle_has_one_receipt_and_distinct_history_without_transcript() {
    let keyed = Keyed::new();
    block_on(async {
        let text = "! echo hello";
        let (status, body) = keyed.shell(text).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["submitted"], false);
        let receipt = &body["data"]["receipt"];
        assert_eq!(receipt["outcome"], "command_dispatched");
        assert_eq!(&keyed.lookup().await, receipt);
        assert_eq!(&keyed.shell(text).await.1["data"]["receipt"], receipt);
        for result in [
            keyed.shell("! echo changed").await,
            keyed.submit(text, &keyed.launch).await,
        ] {
            assert_eq!(result.0, StatusCode::CONFLICT);
            assert_eq!(result.1["error"]["code"], "request-id-conflict");
        }
        let page = keyed.history("direction=latest").await;
        let rows = page["messages"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0]["shell_command"],
            json!({"phase":"input","command":"echo hello"})
        );
        assert_eq!(
            rows[1]["shell_command"],
            json!({"phase":"output","stdout":"hello\n","stderr":"","truncated":false})
        );
        assert_eq!(keyed.prompts(), 0);
        assert_eq!(keyed.tmux_writes(), 0);
    });
}

#[test]
fn agy_shell_waits_for_active_turn_then_executes_once_across_retries() {
    let keyed = Keyed::new();
    block_on(async {
        let body = json!({"text": TEXT, "expected_session_incarnation":keyed.launch,
            "request_id":"turn"});
        assert_eq!(
            call(
                router(keyed.state.clone()),
                post_json(&format!("/sessions/{ID}/prompt/v2"), Some(TOKEN), body)
            )
            .await
            .0,
            StatusCode::OK
        );
        keyed.user_turn(TEXT);
        let text = "! echo hello | tee -a counter";
        let path = keyed.harness.root.join("counter");
        let (status, body) = keyed.shell(text).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["data"]["receipt"]["outcome"], "pending");
        assert_eq!(keyed.shell(text).await.0, StatusCode::ACCEPTED);
        let page = keyed.history("parts=v1").await;
        assert_eq!(page["messages"].as_array().unwrap().len(), 2);
        assert_eq!(page["messages"][1]["shell_command"]["phase"], "input");
        assert_eq!(page["messages"][1]["parts"], json!([]));
        assert!(!path.exists());
        keyed.harness.touch("finish");
        let receipt = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let receipt = keyed.lookup().await;
                if receipt["outcome"] == "command_dispatched" {
                    break receipt;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(keyed.shell(text).await.1["data"]["receipt"], receipt);
        assert_eq!(fs::read_to_string(path).unwrap(), "hello\n");
        let latest = keyed.history("direction=latest&limit=1").await;
        assert_eq!(latest["messages"][0]["shell_command"]["stdout"], "hello\n");
        let older = keyed
            .history(&format!(
                "direction=older&limit=1&cursor={}",
                latest["older_cursor"].as_str().unwrap()
            ))
            .await;
        assert_eq!(older["messages"][0]["id"], page["messages"][1]["id"]);
        assert_eq!(keyed.prompts(), 1);
        assert_eq!(keyed.tmux_writes(), 0);
    });
}

#[test]
fn agy_shell_refuses_unauthorized_malformed_and_stale_requests_without_fallback() {
    let keyed = Keyed::new();
    block_on(async {
        let uri = format!("/sessions/{ID}/shell/v1");
        let text = "! touch unexpected";
        let body =
            json!({"text":text, "expected_session_incarnation":keyed.launch, "request_id":REQUEST});
        assert_eq!(
            call(
                router(keyed.state.clone()),
                post_json(&uri, None, body.clone())
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
        let mut missing = body.clone();
        missing.as_object_mut().unwrap().remove("request_id");
        let mut extra = body;
        extra["cwd"] = json!(".");
        for body in [missing, extra] {
            assert_eq!(
                call(
                    router(keyed.state.clone()),
                    post_json(&uri, Some(TOKEN), body)
                )
                .await
                .0,
                StatusCode::BAD_REQUEST
            );
        }
        let stale =
            json!({"text":text, "expected_session_incarnation":"other", "request_id":REQUEST});
        let (_, response) = call(
            router(keyed.state.clone()),
            post_json(&uri, Some(TOKEN), stale),
        )
        .await;
        assert_eq!(response["error"]["code"], "session-incarnation-conflict");
        assert_eq!(
            response["error"]["details"]["receipt"]["outcome"],
            "refused"
        );
        let (status, response) = keyed.shell("touch unexpected").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(response["error"]["code"], "invalid-shell-command");
        assert!(!keyed.harness.root.join("unexpected").exists());
        assert_eq!(keyed.prompts(), 0);
        assert_eq!(keyed.tmux_writes(), 0);
    });
}

#[test]
fn agy_shell_capability_requires_running_managed_session() {
    let keyed = Keyed::new();
    let context = &keyed.state.context;
    let record = load_session_record(context, ID).unwrap();
    let capabilities = |status: &str| {
        crate::session_view(
            context,
            &record,
            Some(status.into()),
            Some(&keyed.state.tmux_bin),
        )
        .capabilities
    };
    assert!(capabilities("running").contains(&"agy_shell_v1"));
    assert!(!capabilities("stopped").contains(&"agy_shell_v1"));
    let mut unpublished = record;
    unpublished
        .runtime
        .as_mut()
        .unwrap()
        .extra
        .remove("agy_shell_v1");
    assert!(
        !crate::session_view(
            context,
            &unpublished,
            Some("running".into()),
            Some(&keyed.state.tmux_bin)
        )
        .capabilities
        .contains(&"agy_shell_v1")
    );
}

#[test]
fn agy_shell_raced_posts_and_lost_result_never_replay_or_match_user_text() {
    let keyed = Keyed::new();
    block_on(async {
        let text = "! echo once >> counter; echo error >&2; exit 7";
        let (left, right) = tokio::join!(keyed.shell(text), keyed.shell(text));
        assert!(left.0 == StatusCode::OK || right.0 == StatusCode::OK);
        let path = keyed.harness.root.join("counter");
        assert_eq!(fs::read_to_string(&path).unwrap(), "once\n");
        let page = keyed.history("").await;
        assert_eq!(page["messages"][1]["shell_command"]["stderr"], "error\n");
        let dir = crate::session_dir(&keyed.state.context, ID);
        let result = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "result"))
            .unwrap();
        fs::remove_file(result).unwrap();
        keyed.user_turn(text);
        assert_eq!(keyed.lookup().await["outcome"], "unknown");
        assert_eq!(
            keyed.shell(text).await.1["error"]["details"]["receipt"]["outcome"],
            "unknown"
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "once\n");
        assert_eq!(keyed.prompts(), 0);
    });
}

#[test]
fn agy_shell_queued_replacement_refuses_even_with_missing_generation_evidence() {
    let keyed = Keyed::new();
    block_on(async {
        let body =
            json!({"text":TEXT,"expected_session_incarnation":keyed.launch,"request_id":"turn"});
        assert_eq!(
            call(
                router(keyed.state.clone()),
                post_json(&format!("/sessions/{ID}/prompt/v2"), Some(TOKEN), body)
            )
            .await
            .0,
            StatusCode::OK
        );
        let text = "! touch unexpected";
        assert_eq!(keyed.shell(text).await.0, StatusCode::ACCEPTED);
        let context = &keyed.state.context;
        let original = load_session_record(context, ID).unwrap();
        let mut replacement = original.clone();
        let runtime = replacement.runtime.as_mut().unwrap();
        runtime.launch_id = "replacement".into();
        runtime.generation = 0;
        crate::write_session_record(context, &replacement).unwrap();
        keyed.harness.touch("finish");
        let receipt = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let receipt = keyed.lookup().await;
                if receipt["outcome"] == "refused" {
                    break receipt;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
        crate::write_session_record(context, &original).unwrap();
        assert_eq!(receipt.unwrap()["code"], "session-incarnation-conflict");
        assert!(!keyed.harness.root.join("unexpected").exists());
        assert_eq!(keyed.prompts(), 1);
    });
}

#[test]
fn agy_shell_reservation_excludes_prompts_and_clears_inherited_environment() {
    let keyed = Keyed::new();
    block_on(async {
        let command = r#"! printf '%s' "${AGENT_HOME-unset}"; touch started; while [ ! -f release ]; do sleep 0.05; done"#;
        let check = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !keyed.harness.root.join("started").exists() {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .unwrap();
            let body = json!({"text":TEXT,"expected_session_incarnation":keyed.launch,"request_id":"competing"});
            let (_, reply) = call(
                router(keyed.state.clone()),
                post_json(&format!("/sessions/{ID}/prompt/v2"), Some(TOKEN), body),
            )
            .await;
            keyed.harness.touch("release");
            assert_eq!(reply["error"]["details"]["receipt"]["outcome"], "refused");
        };
        let ((status, _), ()) = tokio::join!(keyed.shell(command), check);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            keyed.history("").await["messages"][1]["shell_command"]["stdout"],
            "unset"
        );
        assert_eq!(keyed.prompts(), 0);
        assert_eq!(keyed.tmux_writes(), 0);
    });
}

#[test]
fn agy_shell_bridge_loss_is_a_durable_refusal() {
    let keyed = Keyed::new();
    block_on(async {
        let context = &keyed.state.context;
        let original = load_session_record(context, ID).unwrap();
        let mut unavailable = original.clone();
        unavailable.runtime.as_mut().unwrap().extra.insert(
            "agy_acp_socket".into(),
            json!(keyed.harness.root.join("absent")),
        );
        crate::write_session_record(context, &unavailable).unwrap();
        let text = "! touch unexpected";
        let (status, body) = keyed.shell(text).await;
        crate::write_session_record(context, &original).unwrap();
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "agy-shell-unavailable");
        assert_eq!(keyed.lookup().await["outcome"], "refused");
        assert_eq!(keyed.shell(text).await.1, body);
        assert!(!keyed.harness.root.join("unexpected").exists());
        assert_eq!(keyed.prompts(), 0);
    });
}

#[test]
fn agy_shell_rejects_stopped_wrong_provider_and_replaced_directory() {
    let keyed = Keyed::new();
    block_on(async {
        let context = &keyed.state.context;
        let original = load_session_record(context, ID).unwrap();
        let mut wrong = original.clone();
        wrong.agent = "claude".into();
        crate::write_session_record(context, &wrong).unwrap();
        let text = "! touch unexpected";
        let wrong_response = keyed.shell_key(text, "provider").await.1;
        crate::write_session_record(context, &original).unwrap();
        assert_eq!(wrong_response["error"]["code"], "agy-shell-unsupported");
        let dir = &keyed.harness.root;
        let previous = dir.with_extension("previous");
        fs::rename(dir, &previous).unwrap();
        fs::create_dir(dir).unwrap();
        fs::create_dir(dir.join(".git")).unwrap();
        let replacement = keyed.shell_key(text, "directory").await.1;
        assert!(!dir.join("unexpected").exists());
        fs::rename(dir, dir.with_extension("replacement")).unwrap();
        fs::rename(previous, dir).unwrap();
        assert_eq!(
            replacement["error"]["details"]["receipt"]["outcome"],
            "refused"
        );
        assert_eq!(keyed.prompts(), 0);
        assert_eq!(keyed.tmux_writes(), 0);
        let tmux = dir.join("stopped-tmux");
        fs::write(
            &tmux,
            "#!/bin/sh\necho 'no server running on fixture socket' >&2\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();
        let stopped = state(&context.state_dir, Some(TOKEN), tmux);
        let body =
            json!({"text":text,"expected_session_incarnation":keyed.launch,"request_id":"stopped"});
        let (_, response) = call(
            router(stopped),
            post_json(&format!("/sessions/{ID}/shell/v1"), Some(TOKEN), body),
        )
        .await;
        assert_eq!(response["error"]["code"], "session-not-running");
        assert!(!dir.join("unexpected").exists());
    });
}

#[test]
fn settle_agy_unknown_and_confirmed_never_dispatch_again() {
    let keyed = Keyed::new();
    block_on(async {
        keyed.user_turn("earlier synthetic turn");
        keyed.harness.touch("silent");
        let (_, first) = keyed.submit(TEXT, &keyed.launch).await;
        assert_eq!(
            first["error"]["details"]["receipt"]["outcome"], "unknown",
            "{first}"
        );
        let uri = format!(
            "/sessions/{ID}/prompt/v2/{REQUEST}/settle?expected_session_incarnation={}",
            keyed.launch
        );
        let (_, unknown) = call(
            router(keyed.state.clone()),
            post_json(&uri, Some(TOKEN), json!({})),
        )
        .await;
        assert_eq!(unknown["error"]["details"]["receipt"]["outcome"], "unknown");
        assert_eq!(keyed.prompts(), 1);

        keyed.user_turn(TEXT);
        let (status, confirmed) = call(
            router(keyed.state.clone()),
            post_json(&uri, Some(TOKEN), json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{confirmed}");
        assert_eq!(confirmed["data"]["receipt"]["outcome"], "submitted");
        assert_eq!(keyed.prompts(), 1);
        assert_eq!(keyed.tmux_writes(), 0);
    });
}

#[test]
fn settle_agy_idle_refusal_requires_continuous_transcript() {
    // Delay all provider evidence until the request has returned unknown.
    for observed in [false, true] {
        let keyed = Keyed::new();
        block_on(async {
            if observed {
                keyed.user_turn("earlier synthetic turn");
            }
            keyed.harness.touch("silent-until-finish");
            let (_, first) = keyed.submit(TEXT, &keyed.launch).await;
            assert_eq!(
                first["error"]["details"]["receipt"]["outcome"], "unknown",
                "{first}"
            );
            keyed.harness.touch("finish");
            let finished = keyed.harness.wait_next_result(ID, &Value::Null);
            assert_eq!(finished["phase"], "waiting");
            // The snapshot can show waiting while its event still owns the
            // ingress lock. Age the snapshot after the event has committed.
            tokio::time::timeout(Duration::from_secs(2), async {
                while activity::pending::event_pending(&keyed.state.context, ID).unwrap() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("completion event released the ingress lock");
            age_idle_dispatch(&keyed.state, ID, "native-dispatch");
            let uri = format!(
                "/sessions/{ID}/prompt/v2/{REQUEST}/settle?expected_session_incarnation={}",
                keyed.launch
            );
            let post = || post_json(&uri, Some(TOKEN), json!({}));
            let (status, settled) = call(router(keyed.state.clone()), post()).await;
            if observed {
                assert_eq!(status, StatusCode::CONFLICT, "{settled}");
                assert_eq!(settled["error"]["code"], "prompt-not-delivered");
                assert_eq!(keyed.lookup().await["outcome"], "refused");
            } else {
                assert_eq!(settled["error"]["details"]["receipt"]["outcome"], "unknown");
            }
            assert_eq!(keyed.prompts(), 1);
            assert_eq!(keyed.tmux_writes(), 0);
        });
    }
}

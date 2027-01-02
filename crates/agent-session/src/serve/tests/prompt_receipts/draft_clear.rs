use super::*;
use pretty_assertions::assert_eq;

const ID: &str = "native-receipt";
const CLEAR: &str = "/sessions/native-receipt/draft-clear/v1";
const PROMPT: &str = "/sessions/native-receipt/prompt/v2";
const TEXT: &str = "draft abc";

fn request(launch: &str) -> Value {
    json!({"expected_session_incarnation":launch,"request_id":"attempt-1",
        "keys":["backspace"], "expected_draft_sha256":crate::send::input_origin::digest(TEXT.as_bytes())})
}

fn claude(root: &Path) -> (Arc<ServeState>, String) {
    let launch = seed_claude_prompt_session(root, ID);
    let st = state(root, Some(TOKEN), guard_tmux(root, ID));
    make_idle(&st.context, ID, &launch);
    fs::write(root.join("live-draft"), "").unwrap();
    fs::write(root.join("composer"), TEXT).unwrap();
    (st, launch)
}

fn calls(root: &Path) -> String {
    fs::read_to_string(root.join("transport-calls")).unwrap_or_default()
}

async fn clear(st: &Arc<ServeState>, body: Value) -> (StatusCode, Value) {
    call(router(st.clone()), post_json(CLEAR, Some(TOKEN), body)).await
}

#[tokio::test]
async fn verified_clear_then_prompt_once() {
    for codex in [false, true] {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path();
        let native = codex.then(|| native_fixture(root));
        let (st, launch) = if let Some((st, launch, _, provider)) = &native {
            provider.busy.store(false, Ordering::SeqCst);
            provider.history_kind.store(5, Ordering::SeqCst);
            provider
                .queue
                .confirm_idle_boundary_input
                .store(true, Ordering::SeqCst);
            fs::write(root.join("live-draft"), "").unwrap();
            fs::write(root.join("composer"), TEXT).unwrap();
            (st.clone(), launch.clone())
        } else {
            claude(root)
        };
        fs::write(root.join("cursor-x"), "4").unwrap();
        let body = request(&launch);
        let (first, second) = tokio::join!(clear(&st, body.clone()), clear(&st, body.clone()));
        assert_eq!(first.0, StatusCode::OK);
        assert_eq!(first, second);
        assert_eq!(first.1["data"]["receipt"]["composer_empty"], true);
        assert_eq!(first.1["data"]["receipt"]["outcome"], "cleared");
        assert!(!first.1.to_string().contains(TEXT));
        assert!(
            !first
                .1
                .to_string()
                .contains(body["expected_draft_sha256"].as_str().unwrap())
        );
        assert_eq!(fs::read_to_string(root.join("composer")).unwrap(), "");
        let log = calls(root);
        assert_eq!(log.matches("BSpace").count(), 1);
        assert!(log.split_once("BSpace").unwrap().1.contains("capture-pane"));
        assert!(!log.contains("Enter") && !log.contains("paste-buffer"));
        let restarted = state(root, Some(TOKEN), root.join("guard-tmux"));
        assert_eq!(
            call(
                router(restarted),
                post_json("/sessions/native/draft-clear/v1", Some(TOKEN), body.clone())
            )
            .await,
            first
        );
        let mut changed = body.clone();
        changed["expected_draft_sha256"] = json!("0".repeat(64));
        assert_eq!(
            clear(&st, changed).await.1["error"]["code"],
            "request-id-conflict"
        );
        assert_eq!(calls(root), log);
        let hook = (!codex).then(|| acknowledge_guarded_claude(&st, root, ID, &launch));
        let mut prompt = keyed_body(&launch);
        prompt["require_idle"] = json!(true);
        let send = || {
            call(
                router(st.clone()),
                post_json(PROMPT, Some(TOKEN), prompt.clone()),
            )
        };
        let submitted = send().await;
        assert_eq!(submitted.0, StatusCode::OK, "{}", submitted.1);
        assert_eq!(send().await, submitted);
        if let Some(hook) = hook {
            hook.await.unwrap();
            assert_eq!(
                fs::read_to_string(root.join("submitted")).unwrap(),
                "inspect the workspace"
            );
            assert_eq!(fs::read_to_string(root.join("enter-count")).unwrap(), "1");
        } else {
            assert_eq!(native.unwrap().3.mutations.load(Ordering::SeqCst), 1);
        }
    }
}

#[tokio::test]
async fn admission_refuses_before_any_input() {
    for (case, code) in [
        ("attention", "agent-blocked"),
        ("working", "send-session-not-idle"),
        ("stale", "session-incarnation-conflict"),
        ("capture-fails", "composer-unobservable"),
        ("missing", "send-idle-unobservable"),
        ("pending", "send-provider-event-pending"),
        ("identity", "send-identity-mismatch"),
        ("stopped", "session-not-running"),
        ("wrapped", "composer-unobservable"),
        ("placeholder", "composer-unobservable"),
        ("long", "draft-too-long"),
        ("changed", "draft-changed"),
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path();
        let (st, launch) = claude(root);
        let mut body = request(&launch);
        let mut ingress = None;
        match case {
            "attention" => block_on_provider_attention(&st, ID, "claude"),
            "working" => {
                activity::ingest_event(
                    &st.context,
                    ID,
                    claude_turn_started_event(&launch, "new-start", "new-turn"),
                )
                .unwrap();
            }
            "missing" => {
                fs::remove_file(session_dir(&st.context, ID).join("activity.json")).unwrap()
            }
            "pending" => ingress = activity::pending::probe_lock(&st.context, ID).unwrap(),
            "stale" => {
                body["expected_session_incarnation"] = json!("older");
                fs::write(root.join("capture-fails"), "").unwrap();
            }
            "changed" => fs::write(root.join("composer"), " draft abc").unwrap(),
            "wrapped" => fs::write(root.join("composer"), "first\n  second").unwrap(),
            "placeholder" => fs::write(root.join("composer"), "[Pasted text #1 +3 lines]").unwrap(),
            "long" => {
                let oversized = "x".repeat(MAX_SEND_KEYS + 1);
                body["expected_draft_sha256"] =
                    json!(crate::send::input_origin::digest(oversized.as_bytes()));
                fs::write(root.join("composer"), oversized).unwrap();
            }
            _ => fs::write(root.join(case), "").unwrap(),
        }
        let before = fs::read(root.join("composer")).unwrap();
        let result = clear(&st, body.clone()).await;
        assert_eq!(result.0, StatusCode::CONFLICT, "{case} {}", result.1);
        assert_eq!(result.1["error"]["code"], code, "{case} {}", result.1);
        assert_eq!(
            result.1["error"]["details"]["receipt"]["outcome"],
            "refused"
        );
        if case == "changed" {
            assert_eq!(
                result.1["error"]["details"]["receipt"]["composer_empty"],
                false
            );
        }
        drop(ingress);
        assert_eq!(clear(&st, body).await, result);
        assert_eq!(fs::read(root.join("composer")).unwrap(), before);
        assert!(!calls(root).contains("send-keys"));
    }
}

#[tokio::test]
async fn strict_request_and_empty_noop() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();
    let (st, launch) = claude(root);
    let body = request(&launch);
    assert_eq!(
        call(router(st.clone()), post_json(CLEAR, None, body.clone()))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    for patch in [
        json!({"text":"x"}),
        json!({"allow_blocked":true}),
        json!({"request_id":"bad/id"}),
        json!({"expected_draft_sha256":"A".repeat(64)}),
        json!({"keys":[]}),
        json!({"keys":["c-c"]}),
        json!({"keys":["enter"]}),
        json!({"keys":["x"]}),
        json!({"keys":["backspace","left"]}),
    ] {
        let mut invalid = body.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert_eq!(clear(&st, invalid).await.0, StatusCode::BAD_REQUEST);
    }
    for key in body.as_object().unwrap().keys() {
        let mut invalid = body.clone();
        invalid.as_object_mut().unwrap().remove(key);
        assert_eq!(clear(&st, invalid).await.0, StatusCode::BAD_REQUEST);
    }
    fs::write(root.join("composer"), "").unwrap();
    assert_eq!(
        clear(&st, body).await.1["data"]["receipt"]["composer_empty"],
        true
    );
    assert!(!calls(root).contains("send-keys"));
}

#[tokio::test]
async fn uncertain_edits_never_repeat() {
    for (marker, deletes, empty) in [
        ("fail-home", 0, Value::Null),
        ("append-on-home", 0, json!(false)),
        ("ignore-clear", 1, json!(false)),
        ("lose-readback", 1, Value::Null),
        // The command timed out, but an independent read still sees the draft.
        ("timeout-delete", 1, json!(false)),
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path();
        let (st, launch) = claude(root);
        fs::write(root.join(marker), "").unwrap();
        let body = request(&launch);
        let first = clear(&st, body.clone()).await;
        assert_eq!(
            first.0,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{marker} {}",
            first.1
        );
        let receipt = &first.1["error"]["details"]["receipt"];
        assert_eq!(receipt["outcome"], "unknown");
        assert_eq!(receipt["composer_empty"], empty, "{marker}");
        let log = calls(root);
        assert_eq!(log.matches("BSpace").count(), deletes);
        assert_eq!(clear(&st, body).await, first);
        assert_eq!(calls(root), log);
    }
}

#[tokio::test]
async fn prompt_and_clear_share_the_record_lock_in_both_orders() {
    for idle in [false, true] {
        for clear_first in [false, true] {
            let tmp = tempfile::TempDir::new().unwrap();
            let root = tmp.path();
            let (st, launch) = claude(root);
            if !clear_first {
                fs::write(root.join("composer"), "").unwrap();
            }
            fs::write(
                root.join("pause-at"),
                if clear_first { "C-a" } else { "paste-buffer" },
            )
            .unwrap();
            let hook = acknowledge_guarded_claude(&st, root, ID, &launch);
            let start = |edit: bool| {
                let mut prompt = keyed_body(&launch);
                prompt["require_idle"] = json!(idle);
                let (uri, body) = if edit {
                    (CLEAR, request(&launch))
                } else {
                    (PROMPT, prompt)
                };
                tokio::spawn(call(router(st.clone()), post_json(uri, Some(TOKEN), body)))
            };
            let mut first = start(clear_first);
            let marker = root.join("paused");
            tokio::select! {
                () = wait_for_file(&marker) => (),
                early = &mut first => panic!("writer returned before input: {early:?}"),
            }
            assert!(
                crate::try_acquire_session_record_lock(&st.context, ID)
                    .unwrap()
                    .is_none()
            );
            let second = start(!clear_first);
            tokio::task::yield_now().await;
            fs::write(root.join("continue"), "").unwrap();
            let (a, b) = (first.await.unwrap(), second.await.unwrap());
            let (edit, send) = if clear_first { (a, b) } else { (b, a) };
            assert_eq!(send.0, StatusCode::OK, "{}", send.1);
            hook.await.unwrap();
            if clear_first {
                assert_eq!(edit.0, StatusCode::OK);
            }
            assert_eq!(
                fs::read_to_string(root.join("submitted")).unwrap(),
                "inspect the workspace"
            );
            assert_eq!(
                calls(root).matches("BSpace").count(),
                usize::from(clear_first)
            );
        }
    }
}

#[tokio::test]
async fn partial_claim_or_failed_publication_cannot_repeat_an_edit() {
    for fault in ["partial", "claim", "result"] {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path();
        let (st, launch) = claude(root);
        let key = crate::send::input_origin::digest(
            &serde_json::to_vec(&(&launch, "attempt-1")).unwrap(),
        );
        let file = session_dir(&st.context, ID).join(format!("draft-clear-{key}.json"));
        match fault {
            "partial" => fs::write(&file, "{").unwrap(),
            "claim" => fs::create_dir(&file).unwrap(),
            _ => fs::create_dir(file.with_extension("result.json")).unwrap(),
        }
        for _ in 0..2 {
            let (status, body) = clear(&st, request(&launch)).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
            assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
        }
        assert_eq!(
            calls(root).matches("BSpace").count(),
            usize::from(fault == "result")
        );
    }
}

#[tokio::test]
async fn recheck_observation_survives_refusal_and_replay() {
    // Exact row recheck, Claude focus check, and final logical draft read.
    let mut actual = Vec::new();
    let mut expected = Vec::new();
    for capture in 4..=6 {
        for (change, code, empty) in [
            ("", "draft-changed", json!(true)),
            ("different", "draft-changed", json!(false)),
            ("fail-capture", "composer-unobservable", Value::Null),
        ] {
            let tmp = tempfile::TempDir::new().unwrap();
            let root = tmp.path();
            let (st, launch) = claude(root);
            fs::write(root.join("change-at-capture"), capture.to_string()).unwrap();
            fs::write(root.join("change-during-read"), change).unwrap();
            let body = request(&launch);
            let first = clear(&st, body.clone()).await;
            assert!(root.join("changed-on-read").exists());
            assert_eq!(first.0, StatusCode::CONFLICT);
            let error = &first.1["error"];
            let receipt = &error["details"]["receipt"];
            assert_eq!(receipt["outcome"], "refused");
            assert_eq!(receipt["code"], error["code"]);
            actual.push((
                capture,
                change,
                receipt["code"].clone(),
                receipt.get("composer_empty").unwrap().clone(),
            ));
            expected.push((capture, change, json!(code), empty));
            let log = calls(root);
            assert!(!log.contains("send-keys"));
            let reads = if capture == 5 && change != "fail-capture" {
                6
            } else {
                capture
            };
            assert_eq!(log.matches("capture-pane").count(), reads);
            assert_eq!(clear(&st, body).await, first);
            assert_eq!(calls(root), log);
        }
    }
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn claude_trailing_spaces_are_indistinguishable_from_padding() {
    for (draft, hashed, status, outcome, navigation) in [
        (
            "draft abc ",
            "draft abc ",
            StatusCode::CONFLICT,
            "refused",
            0,
        ),
        (
            "draft abc ",
            TEXT,
            StatusCode::INTERNAL_SERVER_ERROR,
            "unknown",
            3,
        ),
        ("   ", "   ", StatusCode::OK, "cleared", 0),
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path();
        let (st, launch) = claude(root);
        fs::write(root.join("composer"), draft).unwrap();
        let mut body = request(&launch);
        body["expected_draft_sha256"] = json!(crate::send::input_origin::digest(hashed.as_bytes()));
        let (result, response) = clear(&st, body).await;
        assert_eq!(result, status, "{response}");
        let receipt = if status == StatusCode::OK {
            &response["data"]["receipt"]
        } else {
            &response["error"]["details"]["receipt"]
        };
        assert_eq!(receipt["outcome"], outcome);
        if status == StatusCode::CONFLICT {
            assert_eq!(receipt["code"], "draft-changed");
        } else if status == StatusCode::OK {
            assert_eq!(receipt["composer_empty"], true);
        }
        let log = calls(root);
        assert_eq!(log.matches("send-keys").count(), navigation);
        assert!(!log.contains("BSpace"));
        assert_eq!(fs::read_to_string(root.join("composer")).unwrap(), draft);
    }
}

#[tokio::test]
async fn late_changes_during_observation_prevent_the_first_key() {
    for change in ["identity", "activity", "different"] {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path();
        let (st, launch) = claude(root);
        if change == "activity" {
            let path = session_dir(&st.context, ID).join("activity.json");
            let idle = fs::read(&path).unwrap();
            block_on_provider_attention(&st, ID, "claude");
            fs::copy(&path, root.join("new-activity")).unwrap();
            fs::write(path, idle).unwrap();
        }
        fs::write(root.join("change-during-read"), change).unwrap();
        let (status, body) = clear(&st, request(&launch)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{change} {body}");
        assert_eq!(body["error"]["details"]["receipt"]["outcome"], "refused");
        assert!(root.join("changed-on-read").exists());
        assert!(!calls(root).contains("send-keys"));
    }
}

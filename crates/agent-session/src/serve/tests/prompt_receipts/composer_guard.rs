use super::*;
use pretty_assertions::assert_eq;

const ID: &str = "composer-guard";

fn composer_fixture(root: &Path, rendering: Option<&str>, fail_read: bool) -> PathBuf {
    let tmux = guard_tmux(root, ID);
    let fixture = fs::read_to_string(&tmux).unwrap();
    if let Some(rendering) = rendering {
        fs::write(root.join("rendered-paste"), rendering).unwrap();
    }
    if fail_read {
        fs::write(root.join("unobservable-paste"), "").unwrap();
    }
    let fixture = fixture.replace(
        "    print('────────────────────────────\\n❯ '",
        r#"    if text and (root / 'unobservable-paste').exists(): sys.exit(1)
    if text and (root / 'rendered-paste').exists():
        print((root / 'rendered-paste').read_text(), end='')
        sys.exit(0)
    if not text and not (root / 'buffer').exists():
        (root / 'empty-at').write_text(str(time.monotonic_ns()))
    print('────────────────────────────\n❯ '"#,
    ).replace(
        "    count_file = root / 'enter-count'",
        "    if args[-1] == 'Enter': (root / 'enter-at').write_text(str(time.monotonic_ns()))\n    count_file = root / 'enter-count'",
    );
    fs::write(&tmux, fixture).unwrap();
    tmux
}

async fn submit_with_hook(
    rendering: Option<&str>,
    fail_read: bool,
    require_idle: bool,
    text: &str,
) -> (Value, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), ID);
    let tmux = composer_fixture(tmp.path(), rendering, fail_read);
    observe_fixture_pane(&tmux, "hs-claude-composer-guard", 1);
    let st = state(tmp.path(), Some(TOKEN), tmux);
    make_idle(&st.context, ID, &launch);
    let body = json!({
        "text": text,
        "expected_session_incarnation": launch,
        "request_id": "composer-attempt",
        "require_idle": require_idle,
    });
    let hook = {
        let st = st.clone();
        let entered = tmp.path().join("enter-at");
        let launch = launch.clone();
        async move {
            wait_for_file(&entered).await;
            tokio::task::spawn_blocking(move || {
                let event = serde_json::from_value(json!({
                    "schema_version": activity::TURN_EVENT_VERSION,
                    "event_id": "composer-hook",
                    "runtime_id": launch,
                    "provider": "claude",
                    "provider_turn_id": "composer-turn",
                    "kind": "turn_started",
                    "confidence": "authoritative",
                }))
                .unwrap();
                activity::ingest_event(&st.context, ID, event).unwrap();
            })
            .await
            .unwrap();
        }
    };
    let mut hook = tokio::spawn(hook);
    let (status, response) = call(
        router(st),
        post_json("/sessions/composer-guard/prompt/v2", Some(TOKEN), body),
    )
    .await;
    if tmp.path().join("enter-at").exists() {
        (&mut hook).await.unwrap();
    } else {
        hook.abort();
    }
    assert_eq!(status, StatusCode::OK, "{response}");
    (response, tmp)
}

#[tokio::test]
async fn word_wrapped_three_row_claude_prompt_submits_after_empty_admission() {
    // Reuse the narrow Claude corpus's styled divider with a synthetic
    // composer. The captured picker rows belong to an interactive dialog.
    let corpus: Value = serde_json::from_str(include_str!(
        "../../../send_submit/composer/command-ui-claude-wrapped-56.json"
    ))
    .unwrap();
    let divider = corpus["frames"]["model_picker_wrapped_56"]["rows"][1]["styled"]
        .as_str()
        .unwrap();
    let drawing = format!(
        "{divider}\n❯ Please inspect the synthetic workspace carefully before\n    writing a short summary of all the fixtures and\n  regression assertions.\n{divider}\n  ⏵⏵ bypass permissions on (shift+tab to cycle)\n"
    );
    let (response, tmp) = submit_with_hook(
        Some(&drawing),
        false,
        true,
        "Please inspect the synthetic workspace carefully before   writing a short summary of all the fixtures and regression assertions.",
    )
    .await;
    assert_eq!(response["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(
        fs::read_to_string(tmp.path().join("enter-count")).unwrap(),
        "1"
    );
}

#[tokio::test]
async fn unreadable_after_empty_claude_paste_enters_and_records_hook_proof() {
    let (response, tmp) =
        submit_with_hook(None, true, false, "inspect the synthetic workspace").await;
    assert_eq!(response["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(response["data"]["receipt"]["delivery_proof"], "hook_turn");
    assert_eq!(
        fs::read_to_string(tmp.path().join("enter-count")).unwrap(),
        "1"
    );
    let timestamp = |name| {
        fs::read_to_string(tmp.path().join(name))
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    let admission_to_enter = Duration::from_nanos(timestamp("enter-at") - timestamp("empty-at"));
    eprintln!("fake tmux admission-to-Enter window: {admission_to_enter:?}");
    assert!(admission_to_enter < Duration::from_secs(5));
}

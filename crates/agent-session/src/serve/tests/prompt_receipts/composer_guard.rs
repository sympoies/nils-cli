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
    if text and '-J' in args and (root / 'unobservable-joined').exists(): sys.exit(1)
    if text and '-J' in args and (root / 'joined-paste').exists():
        print((root / 'joined-paste').read_text(), end='')
        sys.exit(0)
    if text and '-J' not in args and (root / 'unobservable-physical').exists(): sys.exit(1)
    if text and (root / 'rendered-paste').exists():
        print((root / 'rendered-paste').read_text(), end='')
        sys.exit(0)
    if not text and not (root / 'buffer').exists():
        (root / 'empty-at').write_text(str(time.clock_gettime_ns(time.CLOCK_MONOTONIC)))
    print('────────────────────────────\n❯ '"#,
    ).replace(
        "    count_file = root / 'enter-count'",
        "    if args[-1] != 'Enter': sys.exit(0)\n    (root / 'enter-at').write_text(str(time.clock_gettime_ns(time.CLOCK_MONOTONIC)))\n    count_file = root / 'enter-count'",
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
    if rendering.is_some() {
        fs::write(
            tmp.path().join("joined-paste"),
            format!("────────────────────────────\n❯ {text}\n────────────────────────────\n"),
        )
        .unwrap();
    }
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
async fn terminal_joined_three_row_claude_prompt_submits_after_empty_admission() {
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
async fn readable_claude_paste_records_hook_proof_and_admission_window() {
    let (response, tmp) =
        submit_with_hook(None, false, false, "inspect the synthetic workspace").await;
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
    let elapsed = timestamp("enter-at")
        .checked_sub(timestamp("empty-at"))
        .expect("fixture monotonic clock went backwards");
    let admission_to_enter = Duration::from_nanos(elapsed);
    eprintln!("fake tmux admission-to-Enter window: {admission_to_enter:?}");
    assert!(admission_to_enter < Duration::from_secs(5));
}

#[derive(Default)]
struct ComposerOptions {
    require_idle: bool,
    hide_joined: bool,
    hide_physical: bool,
    owner_addition: bool,
}

async fn submit_without_hook(
    rendering: &str,
    text: &str,
    options: ComposerOptions,
) -> (StatusCode, Value, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), ID);
    let tmux = composer_fixture(tmp.path(), Some(rendering), false);
    if options.hide_joined {
        fs::write(tmp.path().join("unobservable-joined"), "").unwrap();
    }
    if options.hide_physical {
        fs::write(tmp.path().join("unobservable-physical"), "").unwrap();
    }
    if options.owner_addition {
        fs::write(tmp.path().join("owner-addition"), "").unwrap();
    }
    observe_fixture_pane(&tmux, "hs-claude-composer-guard", 1);
    let st = state(tmp.path(), Some(TOKEN), tmux);
    make_idle(&st.context, ID, &launch);
    let body = json!({
        "text": text,
        "expected_session_incarnation": launch,
        "request_id": "composer-attempt",
        "require_idle": options.require_idle,
    });
    let (status, response) = call(
        router(st),
        post_json("/sessions/composer-guard/prompt/v2", Some(TOKEN), body),
    )
    .await;
    (status, response, tmp)
}

#[tokio::test]
async fn observed_marker_without_logical_end_proof_holds_enter() {
    let (status, response, tmp) = submit_without_hook(
        "────────────────────────────\n❯ [Pasted text #1]\n────────────────────────────\n",
        "inspect the synthetic workspace",
        ComposerOptions {
            hide_joined: true,
            owner_addition: true,
            ..Default::default()
        },
    )
    .await;
    assert!(tmp.path().join("buffer").exists());
    assert!(!tmp.path().join("enter-at").exists(), "{response}");
    assert!(!status.is_success(), "{response}");
}

#[tokio::test]
async fn joined_composer_with_deleted_interior_space_holds_enter() {
    let (status, response, tmp) = submit_without_hook(
        "────────────────────────────\n❯ runtask\n  next\n────────────────────────────\n",
        "run task\nnext",
        ComposerOptions {
            require_idle: true,
            ..Default::default()
        },
    )
    .await;
    assert!(tmp.path().join("buffer").exists());
    assert!(!tmp.path().join("enter-at").exists(), "{response}");
    assert!(!status.is_success(), "{response}");
}

#[tokio::test]
async fn exact_joined_multiline_pane_clear_needs_provider_proof() {
    let (status, response, tmp) = submit_without_hook(
        "────────────────────────────\n❯ first line\n  second line\n────────────────────────────\n",
        "first line\nsecond line",
        ComposerOptions {
            require_idle: true,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(
        fs::read_to_string(tmp.path().join("enter-count")).unwrap(),
        "1"
    );
    assert_eq!(fs::read_to_string(tmp.path().join("composer")).unwrap(), "");
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{response}");
    assert_eq!(
        response["error"]["details"]["receipt"]["outcome"],
        "unknown"
    );
}

#[tokio::test]
async fn idle_prompt_with_mixed_marker_preserves_owner_input() {
    let (status, response, tmp) = submit_without_hook(
        "────────────────────────────\n❯ [Pasted text #1] owner addition\n────────────────────────────\n",
        "inspect the synthetic workspace",
        ComposerOptions {
            require_idle: true,
            owner_addition: true,
            ..Default::default()
        },
    )
    .await;
    assert!(tmp.path().join("buffer").exists());
    assert_eq!(
        fs::read_to_string(tmp.path().join("composer")).unwrap(),
        "inspect the synthetic workspace owner addition"
    );
    assert!(!tmp.path().join("enter-at").exists(), "{response}");
    assert!(!status.is_success(), "{response}");
}

#[tokio::test]
async fn joined_only_lone_marker_needs_cursor_proof() {
    let (status, response, tmp) = submit_without_hook(
        "────────────────────────────\n❯ [Pasted text #1]\n────────────────────────────\n",
        "inspect the synthetic workspace",
        ComposerOptions {
            require_idle: true,
            hide_physical: true,
            ..Default::default()
        },
    )
    .await;
    assert!(tmp.path().join("buffer").exists());
    assert!(!tmp.path().join("enter-at").exists(), "{response}");
    assert!(!status.is_success(), "{response}");
}

#[tokio::test]
async fn idle_prompt_holds_enter_for_visible_confirmation() {
    let (status, response, tmp) = submit_without_hook(
        "────────────────────────────\n❯ inspect synthetic fixture\n────────────────────────────\n  Enter to confirm\n",
        "inspect synthetic fixture",
        ComposerOptions {
            require_idle: true,
            ..Default::default()
        },
    )
    .await;
    assert!(tmp.path().join("buffer").exists());
    assert!(!tmp.path().join("enter-at").exists(), "{response}");
    assert!(!status.is_success(), "{response}");
}

#[tokio::test]
async fn direct_multiline_prompt_holds_enter_for_visible_confirmation() {
    let (status, response, tmp) = submit_without_hook(
        "────────────────────────────\n❯ first line\n  second line\n────────────────────────────\n  Enter to confirm\n",
        "first line\nsecond line",
        ComposerOptions::default(),
    )
    .await;
    assert!(tmp.path().join("buffer").exists());
    assert!(!tmp.path().join("enter-at").exists(), "{response}");
    assert!(!status.is_success(), "{response}");
}

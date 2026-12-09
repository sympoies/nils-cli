//! LF framing and guarded submission of Claude image-path prompts.
use super::super::*;
use pretty_assertions::{assert_eq, assert_ne};

const PROMPT: &str = "\"sample image.png\"\n> Describe the image.";
const RENDERED: &str = "[Image #1]> Describe the image.";
const ID: &str = "image-path-lines";
/// Two images, then four lines Claude collapses into one placeholder.
const COLLAPSED_PROMPT: &str =
    "\"sample image.png\"\n\"second image.png\"\nfirst\nsecond\nthird\nfourth";
const COLLAPSED: &str = "[Image #1][Image #2] [Pasted text #3 +3 lines]";

/// Model the Claude composer only after a bracketed paste with intact LF rows.
/// The startup paste-byte tests verify tmux's actual interpretation of the flags.
fn image_path_tmux(
    dir: &Path,
    prompt: &str,
    shown: &str,
    working: bool,
) -> (PathBuf, PathBuf, PathBuf) {
    let (bin, _) = recording_tmux(dir);
    let entered = dir.join("enters");
    let rendered = dir.join("rendered");
    fs::write(dir.join("expected"), prompt).unwrap();
    fs::write(
        dir.join("after-enter"),
        if working {
            QUEUED_CLAUDE_PANE.replace("Second queued message.", shown)
        } else {
            String::from("────────────────────\n❯ \n────────────────────\n")
        },
    )
    .unwrap();
    let script = fs::read_to_string(&bin).unwrap().replacen(
        "capture-pane) printf 'pane\\n'; exit 0 ;;",
        &format!(
            r#"load-buffer)
    for file do :; done
    cp "$file" "$fixture/staged"
    exit $? ;;
  paste-buffer)
    case " $* " in *" -p "*) ;; *) exit 0 ;; esac
    case " $* " in *" -r "*) ;; *) exit 0 ;; esac
    cmp -s "$fixture/expected" "$fixture/staged" && touch "$fixture/rendered"
    exit 0 ;;
  send-keys)
    for key do :; done
    if [ "$key" = Enter ]; then printf 'Enter\n' >> "$fixture/enters"; fi
    exit 0 ;;
  capture-pane)
    if [ -f "$fixture/enters" ]; then
      cat "$fixture/after-enter"
    elif [ -f "$fixture/rendered" ]; then
      printf '────────────────────\n❯ %s\n────────────────────\n' '{shown}'
    else
      printf '────────────────────\n❯ \n────────────────────\n'
    fi
    exit 0 ;;"#,
        ),
        1,
    );
    let dir = dir.to_string_lossy();
    let script = script.replacen(
        "#!/usr/bin/env sh\n",
        &format!("#!/usr/bin/env sh\nfixture={}\n", shell_words::quote(&dir)),
        1,
    );
    fs::write(&bin, script).unwrap();
    (bin, rendered, entered)
}

async fn submit_image_path(working: bool) {
    let (status, body, enters) = send_image_path(PROMPT, RENDERED, working).await;
    assert_eq!(
        enters, "Enter\n",
        "expected exactly one Enter for the rendered image draft, response {status} {body}"
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["submitted"], true);
    assert_eq!(body["data"]["queued"].as_bool().unwrap_or(false), working);
}

/// Send `prompt` to an idle session whose composer then shows `shown`.
async fn send_image_path(
    prompt: &str,
    shown: &str,
    working: bool,
) -> (StatusCode, serde_json::Value, String) {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path();
    for name in ["sample image.png", "second image.png"] {
        fs::write(dir.join(name), b"synthetic").unwrap();
    }
    let launch = seed_claude_prompt_session(dir, ID);
    let (tmux, rendered, entered) = image_path_tmux(dir, prompt, shown, working);
    let state = state(dir, Some(TOKEN), tmux);
    let mut record = load_session_record(&state.context, ID).unwrap();
    record.cwd = dir.to_str().unwrap().to_owned();
    crate::write_session_record(&state.context, &record).unwrap();
    crate::activity::activate_runtime(&state.context, &record).unwrap();
    let start = claude_turn_started_event(&launch, "seed-start", "seed-turn");
    crate::activity::ingest_event(&state.context, ID, start).unwrap();
    if !working {
        let stop = serde_json::from_value(json!({
            "schema_version": crate::activity::TURN_EVENT_VERSION,
            "event_id": "seed-end",
            "runtime_id": launch,
            "provider": "claude",
            "provider_turn_id": "seed-turn",
            "kind": "turn_completed",
            "confidence": "authoritative"
        }))
        .unwrap();
        crate::activity::ingest_event(&state.context, ID, stop).unwrap();
    }

    let acknowledger = (!working).then(|| {
        let entered = entered.clone();
        let context = state.context.clone();
        let start = claude_turn_started_event(&launch, "image-start", "image-turn");
        tokio::spawn(async move {
            wait_for_file(&entered).await;
            tokio::task::spawn_blocking(move || {
                crate::activity::ingest_event(&context, ID, start).unwrap();
            })
            .await
            .unwrap();
        })
    });
    let (status, body) = call(
        router(state),
        post_json(
            "/sessions/image-path-lines/prompt/v2",
            Some(TOKEN),
            json!({
                "text": prompt,
                "expected_session_incarnation": launch,
                "request_id": "image-path-lines",
            }),
        ),
    )
    .await;
    if let Some(acknowledger) = acknowledger {
        if status == StatusCode::OK {
            acknowledger.await.unwrap();
        } else {
            acknowledger.abort();
        }
    }

    assert!(rendered.exists(), "image draft requires bracketed LF rows");
    let enters = fs::read_to_string(&entered).unwrap_or_default();
    (status, body, enters)
}

#[tokio::test]
async fn idle_prompt_v2_submits_lf_framed_image_path_once() {
    submit_image_path(false).await;
}

#[tokio::test]
async fn mid_turn_prompt_v2_queues_lf_framed_image_path_once() {
    submit_image_path(true).await;
}

#[tokio::test]
async fn idle_prompt_v2_submits_images_with_collapsed_text_once() {
    let (status, body, enters) = send_image_path(COLLAPSED_PROMPT, COLLAPSED, false).await;
    assert_eq!(enters, "Enter\n", "response {status} {body}");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["submitted"], true);
}

#[tokio::test]
async fn idle_prompt_v2_submits_a_placeholder_counting_fewer_lines_once() {
    let shown = "[Image #1][Image #2] [Pasted text #3 +2 lines]";
    let (status, body, enters) = send_image_path(COLLAPSED_PROMPT, shown, false).await;
    assert_eq!(enters, "Enter\n", "response {status} {body}");
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn idle_prompt_v2_submits_a_composer_wrapped_inside_a_label_once() {
    // A narrow pane breaks the row at the space inside the second label.
    let shown = "[Image #13] [Image\n  #14][Pasted text #15 +3 lines]";
    let (status, body, enters) = send_image_path(COLLAPSED_PROMPT, shown, false).await;
    assert_eq!(enters, "Enter\n", "response {status} {body}");
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn idle_prompt_v2_submits_a_composer_wrapped_inside_the_placeholder_once() {
    let shown = "[Image #13] [Image #14][Pasted\n  text #15 +3 lines]";
    let (status, body, enters) = send_image_path(COLLAPSED_PROMPT, shown, false).await;
    assert_eq!(enters, "Enter\n", "response {status} {body}");
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// A marker split over rows is proven exactly like one on a single row.
#[tokio::test]
async fn prompt_v2_never_presses_enter_for_an_unproven_wrapped_placeholder() {
    for shown in [
        "[Image #13] [Image #14][Pasted\n  text #15 +9 lines]",
        "[Image #13] [Image #14][Pasted\n  text #15 +0 lines]",
        "[Image #13] [Image #14][Pasted\n  text #15 +3 lines] owner addition",
        "[Image #13] [Image #15][Pasted\n  text #16 +3 lines]",
        "[Image #13] [Image #14] owner [Pasted\n  text #15 +3 lines]",
    ] {
        let (status, body, enters) = send_image_path(COLLAPSED_PROMPT, shown, false).await;
        assert_eq!(enters, "", "{shown:?}: response {status} {body}");
        assert_ne!(status, StatusCode::OK, "{shown:?}: {body}");
    }
}

#[tokio::test]
async fn prompt_v2_never_presses_enter_for_an_unproven_collapsed_composer() {
    for shown in [
        "[Image #1][Image #2] [Pasted text #3 +4 lines]",
        "[Image #1][Image #3] [Pasted text #4 +3 lines]",
        "[Image #1] [Pasted text #3 +3 lines]",
        "[Image #1][Image #2] [Pasted text #3 +3 lines] owner addition",
        "[Image #1][Image #2] [Pasted text #3 +3 lines] [Pasted text #4 +3 lines]",
    ] {
        let (status, body, enters) = send_image_path(COLLAPSED_PROMPT, shown, false).await;
        assert_eq!(enters, "", "{shown}: response {status} {body}");
        assert_ne!(status, StatusCode::OK, "{shown}: {body}");
    }
}

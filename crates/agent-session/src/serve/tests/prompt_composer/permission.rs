//! Permission answering uses operator auth, including before request parsing.
use super::super::*;
use pretty_assertions::assert_eq;

pub(super) fn provider_version(dir: &Path, context: &CliContext, id: &str, version: &str) {
    let provider = dir.join("claude-version-fixture");
    fs::write(
        &provider,
        format!("#!/bin/sh\nprintf '%s\\n' '{version} (Claude Code)'\n"),
    )
    .unwrap();
    fs::set_permissions(&provider, fs::Permissions::from_mode(0o700)).unwrap();
    let mut record = load_session_record(context, id).unwrap();
    record.agent_bin = Some(provider.to_string_lossy().into_owned());
    crate::write_session_record(context, &record).unwrap();
}

#[tokio::test]
async fn claude_permission_http_outside_fence_admits_visible_dialog_key() {
    for version in ["2.1.316", "2.1.318"] {
        let tmp = tempfile::tempdir().unwrap();
        let (tmux, journal) = recording_tmux(tmp.path());
        let script = fs::read_to_string(&tmux).unwrap().replace(
            "capture-pane) printf 'pane\\n'; exit 0 ;;",
            "capture-pane) printf 'Do you want to proceed?\\n❯ 1. Yes\\n  2. No\\nEsc to cancel\\n'; exit 0 ;;",
        );
        fs::write(&tmux, script).unwrap();
        seed_session_with_runtime(tmp.path(), "blocked", "claude", "hs-claude-blocked");
        let st = state(tmp.path(), Some(TOKEN), tmux);
        provider_version(tmp.path(), &st.context, "blocked", version);
        block_on_provider_attention(&st, "blocked", "claude");
        let (status, body) = call(
            router(st),
            post_json(
                "/sessions/blocked/send",
                Some(TOKEN),
                json!({"keys":["enter"]}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let calls = fs::read_to_string(journal).unwrap();
        assert_eq!(calls.lines().filter(|v| *v == "send-keys").count(), 1);
        assert!(!calls.lines().any(|v| v == "paste-buffer"));
    }
}

#[tokio::test]
async fn permission_http_requires_operator_bearer_before_read_or_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(tmp.path(), Some(TOKEN), PathBuf::from("/unavailable/tmux"));
    for token in [None, Some("coordination-only-credential")] {
        for request in [
            Request::builder()
                .uri("/sessions/absent/permissions")
                .method("GET")
                .header(
                    "authorization",
                    format!("Bearer {}", token.unwrap_or_default()),
                )
                .body(Body::empty())
                .unwrap(),
            post_json(
                "/sessions/absent/permissions",
                token,
                json!({"request_id":"request","call_id":"call","decision":"allow"}),
            ),
        ] {
            let (status, body) = call(router(st.clone()), request).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(body["error"]["code"], "unauthorized");
        }
    }
    let (status, body) = call(
        router(st),
        post_json(
            "/sessions/absent/permissions",
            Some(TOKEN),
            json!({"decision":"approve-all"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "invalid-json-body");
}

#[tokio::test]
async fn claude_permission_http_refuses_keys_even_with_allow_blocked() {
    let tmp = tempfile::tempdir().unwrap();
    let (tmux, journal) = recording_tmux(tmp.path());
    seed_session_with_runtime(tmp.path(), "blocked", "claude", "hs-claude-blocked");
    let st = state(tmp.path(), Some(TOKEN), tmux);
    provider_version(tmp.path(), &st.context, "blocked", "2.1.317");
    let record = load_session_record(&st.context, "blocked").unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();
    crate::activity::ingest_event(&st.context, "blocked", serde_json::from_value(json!({
        "schema_version": crate::activity::TURN_EVENT_VERSION, "event_id":"clarification-first",
        "runtime_id":"launch-blocked", "provider":"claude", "kind":"attention_requested",
        "confidence":"authoritative", "attention_id":"question-first", "attention_kind":"clarification"
    })).unwrap()).unwrap();
    block_on_provider_attention(&st, "blocked", "claude");
    let (status, body) = call(
        router(st),
        post_json(
            "/sessions/blocked/send",
            Some(TOKEN),
            json!({"keys":["enter"],"allow_blocked":true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "claude-permission-hook-required");
    assert!(tmux_never_ran(&journal));
}

#[test]
fn claude_permission_ingress_cannot_overtake_structured_prompt_writes() {
    let prompt = "please continue";
    let tmp = tempfile::tempdir().unwrap();
    let (tmux, _) = recording_tmux(tmp.path());
    let launch = seed_claude_prompt_session(tmp.path(), "structured");
    let st = state(tmp.path(), Some(TOKEN), tmux.clone());
    let record = load_session_record(&st.context, "structured").unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();
    let probe = tmp.path().join("probe.py");
    fs::write(
        &probe,
        r#"import fcntl, pathlib, sys
root = pathlib.Path(sys.argv[1])
verb = sys.argv[2]
(root / ('seen-' + verb)).touch()
with (root / 'sessions/structured/.activity-ingress.lock').open('a+') as ingress:
    try:
        fcntl.flock(ingress, fcntl.LOCK_SH | fcntl.LOCK_NB)
    except BlockingIOError:
        pass
    else:
        (root / ('overtook-' + verb)).touch()
"#,
    )
    .unwrap();
    let root = tmp.path().to_string_lossy();
    let root = shell_words::quote(&root);
    let probe = probe.to_string_lossy();
    let probe = shell_words::quote(&probe);
    let script = fs::read_to_string(&tmux)
        .unwrap()
        .replacen(
            "#!/usr/bin/env sh\n",
            &format!(
                r#"#!/usr/bin/env sh
unset TMUX TMUX_TMPDIR
socket={root}/fixture.sock
if [ "$1" != -S ]; then
  exec "$0" -S "$socket" "$@"
fi
[ "$2" = "$socket" ] || exit 64
shift 2
"#,
            ),
            1,
        )
        .replacen(
            "  capture-pane) printf 'pane\\n'; exit 0 ;;",
            &format!(
                r#"  paste-buffer|send-keys)
    python3 {probe} {root} "$1" || exit 1
    [ "$1" = paste-buffer ] && exit 0
    exit 73
    ;;
  capture-pane)
    composer=
    if [ -f {root}/seen-paste-buffer ]; then
      composer={rendered_prompt}
    fi
    printf '────────────────────\n❯ %s\n────────────────────\n' "$composer"
    exit 0
    ;;"#,
                rendered_prompt = shell_words::quote(prompt),
            ),
            1,
        );
    fs::write(&tmux, script).unwrap();
    let _ = crate::prompt_delivery::deliver_claude_structured_prompt_locked(
        &st.context,
        "structured",
        &launch,
        prompt,
        &tmux,
        &|| Ok(()),
        None,
    );
    for verb in ["paste-buffer", "send-keys"] {
        assert!(
            tmp.path().join(format!("seen-{verb}")).exists(),
            "fixture did not reach {verb}"
        );
        assert!(
            !tmp.path().join(format!("overtook-{verb}")).exists(),
            "provider ingress overtook structured {verb}"
        );
    }
}

#[tokio::test]
async fn claude_plan_permission_http_guides_operator_and_only_dismisses() {
    let tmp = tempfile::tempdir().unwrap();
    let (tmux, journal) = recording_tmux(tmp.path());
    let plan = include_str!("../../../../tests/fixtures/claude-plan-2.1.354.txt");
    let script = fs::read_to_string(&tmux).unwrap().replace(
        "capture-pane) printf 'pane\\n'; exit 0 ;;",
        &format!(
            "capture-pane) printf '%s' {}; exit 0 ;;",
            shell_words::quote(plan)
        ),
    );
    fs::write(&tmux, script).unwrap();
    seed_session_with_runtime(tmp.path(), "blocked", "claude", "hs-claude-blocked");
    let st = state(tmp.path(), Some(TOKEN), tmux);
    provider_version(tmp.path(), &st.context, "blocked", "2.1.354");
    block_on_provider_attention(&st, "blocked", "claude");
    let app = router(st);
    let uri = "/sessions/blocked/permissions";
    let (status, _) = call(app.clone(), get(uri)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(tmux_never_ran(&journal));
    let (status, body) = call(app.clone(), get_auth(uri, Some(TOKEN))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["error"]["code"],
        "permission-provider-version-unsupported"
    );
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("agent-session attach blocked"),
        "{body}"
    );
    let send = |key: &str| post_json("/sessions/blocked/send", Some(TOKEN), json!({"keys":[key]}));
    let (status, body) = call(app.clone(), send("enter")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["error"]["code"],
        "permission-terminal-input-unsupported"
    );
    assert!(
        !fs::read_to_string(&journal)
            .unwrap()
            .lines()
            .any(|v| matches!(v, "send-keys" | "paste-buffer"))
    );
    let (status, body) = call(app, send("escape")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let calls = fs::read_to_string(journal).unwrap();
    assert_eq!(calls.lines().filter(|v| *v == "send-keys").count(), 1);
}

#[tokio::test]
async fn unnumbered_permission_http_rechecks_before_the_next_key() {
    let tmp = tempfile::tempdir().unwrap();
    let (tmux, journal) = recording_tmux(tmp.path());
    let pane = tmp.path().join("pane");
    fs::write(
        &pane,
        include_str!("../../../../tests/fixtures/claude-permission-2.1.354.txt"),
    )
    .unwrap();
    let script = fs::read_to_string(&tmux).unwrap().replace(
        "capture-pane) printf 'pane\\n'; exit 0 ;;",
        r#"capture-pane) cat "$NILS_TEST_PANE_PARENT/pane"; exit 0 ;;
  send-keys) printf '%s\n' "$4" >> "$NILS_TEST_PANE_PARENT/keys"; exit 0 ;;"#,
    );
    fs::write(&tmux, script).unwrap();
    seed_session_with_runtime(tmp.path(), "blocked", "claude", "hs-claude-blocked");
    let st = state(tmp.path(), Some(TOKEN), tmux);
    provider_version(tmp.path(), &st.context, "blocked", "2.1.354");
    block_on_provider_attention(&st, "blocked", "claude");
    let app = router(st);
    let send = |key: &str| post_json("/sessions/blocked/send", Some(TOKEN), json!({"keys":[key]}));
    let (status, body) = call(app.clone(), send("down")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    fs::write(pane, "❯ draft\n").unwrap();
    let (status, body) = call(app, send("enter")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "permission-dialog-unobservable");
    assert_eq!(
        fs::read_to_string(tmp.path().join("keys")).unwrap(),
        "Down\n"
    );
    assert!(
        !fs::read_to_string(journal)
            .unwrap()
            .contains("paste-buffer")
    );
}

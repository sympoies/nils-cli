//! A Claude runtime exit leaves unacknowledged prompt delivery unknown.
use super::*;
use pretty_assertions::assert_eq;

fn stopping_tmux(dir: &Path, id: &str, stop_after_submit: bool) -> PathBuf {
    let bin = guard_tmux(dir, id);
    let mut script = fs::read_to_string(&bin).unwrap().replace(
        "if args[0] == 'capture-pane':",
        r#"if args[0] == 'has-session':
    if (root / 'stopped').exists():
        print("can't find session: $77", file=sys.stderr)
        sys.exit(1)
    sys.exit(0)
if args[0] == 'capture-pane' and (root / 'stopped').exists():
    sys.exit(1)
if args[0] == 'capture-pane':"#,
    );
    if stop_after_submit {
        fs::write(dir.join("stop-after-submit"), "").unwrap();
        script = script.replace(
            "(root / 'submitted').write_text((root / 'composer').read_text())",
            "(root / 'submitted').write_text((root / 'composer').read_text())\n    if (root / 'stop-after-submit').exists(): (root / 'stopped').touch()",
        );
    }
    fs::write(&bin, script).unwrap();
    observe_fixture_pane(&bin, &format!("hs-claude-{id}"), 77);
    let wrapper = fs::read_to_string(&bin).unwrap().replacen(
        "#!/bin/sh\n",
        r#"#!/bin/sh
unset TMUX TMUX_TMPDIR
socket="${0%/*}/fixture.sock"
if [ "$1" != -S ]; then
  exec "$0" -S "$socket" "$@"
fi
[ "$2" = "$socket" ] || exit 64
shift 2
"#,
        1,
    );
    fs::write(&bin, wrapper).unwrap();
    bin
}

async fn submit_without_ack(id: &str) -> (StatusCode, Value) {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), id);
    let st = state(tmp.path(), Some(TOKEN), stopping_tmux(tmp.path(), id, true));
    let mut record = load_session_record(&st.context, id).unwrap();
    record.extra.insert(
        "delete_tmux_identity".into(),
        json!({
            "launch_id": launch,
            "session_id": "$77",
            "pane_id": "%77",
            "pane_pid": 77
        }),
    );
    crate::write_session_record(&st.context, &record).unwrap();
    activity::activate_runtime(&st.context, &record).unwrap();
    let (status, body) = response_parts(
        submit_claude_structured_prompt(
            &st,
            &record,
            &launch,
            Some(&launch),
            "inspect the completed session",
            Duration::from_millis(30),
        )
        .await,
    )
    .await;
    assert!(tmp.path().join("stopped").exists(), "body={body}");
    (status, body)
}

#[tokio::test]
async fn unknown_claude_ack_with_stopped_runtime_stays_unknown() {
    let (status, body) = submit_without_ack("claude-stopped-unknown").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "body={body}");
    assert_eq!(body["error"]["code"], "structured-prompt-outcome-unknown");
    assert_eq!(body["error"]["details"]["remaining_input"], "unobservable");
    assert!(body.pointer("/data/submitted").is_none());
}

#[tokio::test]
async fn running_claude_prompt_without_ack_stays_unknown() {
    let tmp = tempfile::TempDir::new().unwrap();
    let id = "claude-stopped-running";
    let launch = seed_claude_prompt_session(tmp.path(), id);
    let st = state(
        tmp.path(),
        Some(TOKEN),
        stopping_tmux(tmp.path(), id, false),
    );
    let mut record = load_session_record(&st.context, id).unwrap();
    record.extra.insert(
        "delete_tmux_identity".into(),
        json!({
            "launch_id": launch,
            "session_id": "$77",
            "pane_id": "%77",
            "pane_pid": 77
        }),
    );
    crate::write_session_record(&st.context, &record).unwrap();
    activity::activate_runtime(&st.context, &record).unwrap();
    let (status, body) = response_parts(
        submit_claude_structured_prompt(
            &st,
            &record,
            &launch,
            Some(&launch),
            "inspect the queued session",
            Duration::from_millis(30),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "body={body}");
    assert_eq!(body["error"]["code"], "structured-prompt-outcome-unknown");
    let calls = fs::read_to_string(tmp.path().join("transport-calls")).unwrap();
    assert!(
        calls.contains("has-session"),
        "runtime probe was not called: {calls}"
    );
    assert!(
        calls.contains("$77"),
        "runtime probe did not use the exact identity: {calls}"
    );
}

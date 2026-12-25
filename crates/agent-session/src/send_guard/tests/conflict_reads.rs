//! A conflict shown by any one guard read outlives every later read.
use super::*;
use pretty_assertions::assert_eq;

const PROMPT: &str = "first words of the prompt and second words of the prompt";

/// Observe `PROMPT` against a terminal whose `capture-pane` calls run `capture`.
/// `$marker` is set for the paired read and `$n` counts the captures.
fn refusal(capture: &str) -> String {
    let _budget = crate::send::test_budget::Scope::enter(Duration::from_secs(60));
    let temp = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: temp.path().to_path_buf(),
        host: None,
    };
    let record: SessionRecord = serde_json::from_value(json!({
        "schema_version": "agent-session.session.v1", "id": "fixture", "agent": "claude",
        "mode": "interactive", "title": null, "cwd": "/", "tmux_session": "fixture",
        "prompt_file": null, "log_file": null, "created_at": "", "updated_at": "",
        "runtime": {"kind": "tmux", "tmux_session": "fixture", "started_at": "",
                    "launch_id": "launch", "generation": 1}
    }))
    .unwrap();
    fs::create_dir_all(crate::session_dir(&context, "fixture")).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    let state = crate::display_path(&context.state_dir);
    let tmux = temp.path().join("tmux");
    fs::write(
        &tmux,
        format!(
            r#"#!/bin/sh
rule='────────────────────'
pane() {{ printf '%s\n' "$rule" "$@" "$rule"; }}
marker=
for arg in "$@"; do case "$arg" in nils-multiline-*) marker=$arg;; esac; done
case "$1" in
show-environment) printf '%s\n' AGENT_SESSION_ID=fixture 'AGENT_SESSION_STATE_DIR={state}' AGENT_SESSION_RUNTIME_ID=launch;;
capture-pane)
    echo >> '{state}/captures'
    n=$(($(wc -l < '{state}/captures')))
    {capture};;
esac
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let args = GuardArgs {
        require_empty_composer: true,
        claude_structured_prompt: true,
        ..GuardArgs::default()
    };
    Admission {
        stopped_idle: &Default::default(),
        context: &context,
        record: &record,
        args: &args,
        tmux_bin: &tmux,
        verify_composer: true,
        deadline: Instant::now() + Duration::from_secs(60),
    }
    .observe_composer("fixture:0.0", Some(PROMPT), "submit", false, false)
    .unwrap_err()
    .code()
    .to_owned()
}

/// Plain reads show the prompt wrapped at column zero; the paired read between
/// them and the wrap proof shows `paired`.
fn paired_read(paired: &str) -> String {
    refusal(&format!(
        r#"if [ -n "$marker" ]; then
        {paired}; printf '%s\n' "$marker"; {paired}; printf '%s\n' "$marker" '2 1'
    else
        pane '❯ first words of the prompt and' ' second words of the prompt'
    fi"#
    ))
}

#[test]
fn a_dialog_seen_only_by_the_wrap_sample_is_a_mismatch() {
    let code = paired_read(&format!("pane '❯ {PROMPT}'; echo '  Esc to cancel'"));
    assert_eq!(code, "send-composer-mismatch");
}

#[test]
fn an_edit_with_a_blank_row_seen_only_by_the_wrap_sample_is_a_mismatch() {
    let code = paired_read(&format!("pane '❯ {PROMPT}' '  ' '  and an owner line'"));
    assert_eq!(code, "send-composer-mismatch");
}

#[test]
fn a_change_seen_only_while_proving_a_wrap_is_a_mismatch() {
    // Plain reads stay clean. Only the read between navigation keys is edited.
    let code = refusal(
        r#"case "$*" in
    *display-message*) pane '❯ other words of the prompt and' '  second words of the prompt'; echo '2 1';;
    *) pane '❯ first words of the prompt and' '  second words of the prompt';;
    esac"#,
    );
    assert_eq!(code, "send-composer-mismatch");
}

#[test]
fn a_change_seen_only_while_proving_a_paste_marker_is_a_mismatch() {
    // The marker, then an owner draft under its ownership proof, then nothing.
    let code = refusal(
        r#"case $n in
    1) pane '❯ [Pasted text #1]';;
    2) pane '❯ an owner draft';;
    *) exit 1;;
    esac"#,
    );
    assert_eq!(code, "send-composer-mismatch");
}

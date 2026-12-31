use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;

#[test]
fn malformed_composer_and_expired_budget_report_distinct_stages() {
    let temp = tempfile::tempdir().unwrap();
    let tmux = temp.path().join("tmux");
    fs::write(
        &tmux,
        "#!/bin/sh\nprintf '\\033]52;;private-fixture-marker\\007'\n",
    )
    .unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let record: SessionRecord = serde_json::from_value(json!({
        "schema_version": "agent-session.session.v1", "id": "fixture", "agent": "claude",
        "mode": "interactive", "title": null, "cwd": "/", "tmux_session": "fixture",
        "prompt_file": null, "log_file": null, "created_at": "", "updated_at": ""
    }))
    .unwrap();
    let context = CliContext {
        state_dir: temp.path().to_path_buf(),
        host: None,
    };
    let args = GuardArgs {
        require_empty_composer: true,
        ..GuardArgs::default()
    };
    let admission = Admission {
        stopped_idle: &Default::default(),
        context: &context,
        record: &record,
        args: &args,
        tmux_bin: &tmux,
        verify_composer: true,
        deadline: Instant::now() + Duration::from_secs(60),
    };
    TEST_RETRY_WINDOW.set(Duration::ZERO);
    for (stage, pasted) in [("admission", None), ("submit", Some("read mailbox"))] {
        let error = admission
            .observe_composer("fixture:0.0", pasted, stage, false, false)
            .unwrap_err();
        assert_eq!(error.code(), "send-composer-unobservable");
        let details = error.details().unwrap();
        assert_eq!(details["stage"], stage);
        assert_eq!(details["observation"], "pane-unparsable");
        assert_eq!(details["pasted"], stage == "submit");
        assert!(!error.message().contains("private-fixture-marker"));
    }
    TEST_RETRY_WINDOW.set(POST_PASTE_OBSERVATION_RETRY_WINDOW);
    let expired = Admission {
        deadline: Instant::now() - Duration::from_secs(1),
        ..admission
    };
    let error = expired
        .observe_composer("fixture:0.0", Some("read mailbox"), "submit", false, false)
        .unwrap_err();
    assert_eq!(error.code(), "send-guard-observation-timeout");
    assert_eq!(error.details().unwrap()["stage"], "submit");
    assert_eq!(error.details().unwrap()["guard"], "observation");
}

#[test]
fn a_changed_composer_read_is_refused_as_a_mismatch() {
    // A slow process start must not starve a read of the modeled terminal.
    let _budget = crate::send::test_budget::Scope::enter(Duration::from_secs(60));
    let temp = tempfile::tempdir().unwrap();
    let tmux = temp.path().join("tmux");
    // One changed composer, both as a single read and as the paired read.
    fs::write(
        &tmux,
        "#!/bin/sh\n\
         pane() { printf '────────────────────\\n❯ other line\\n  second line\\n────────────────────\\n'; }\n\
         for arg; do case \"$arg\" in nils-multiline-*) marker=$arg;; esac; done\n\
         pane\n\
         [ -z \"$marker\" ] && exit 0\n\
         printf '%s\\n' \"$marker\"; pane; printf '%s\\n2 2\\n' \"$marker\"\n",
    )
    .unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let record: SessionRecord = serde_json::from_value(json!({
        "schema_version": "agent-session.session.v1", "id": "fixture", "agent": "claude",
        "mode": "interactive", "title": null, "cwd": "/", "tmux_session": "fixture",
        "prompt_file": null, "log_file": null, "created_at": "", "updated_at": ""
    }))
    .unwrap();
    let context = CliContext {
        state_dir: temp.path().to_path_buf(),
        host: None,
    };
    let args = GuardArgs {
        require_empty_composer: true,
        claude_structured_prompt: true,
        expected_idle_ready_boundary: Some("boundary".to_string()),
        ..GuardArgs::default()
    };
    let admission = Admission {
        stopped_idle: &Default::default(),
        context: &context,
        record: &record,
        args: &args,
        tmux_bin: &tmux,
        verify_composer: true,
        deadline: Instant::now() + Duration::from_secs(60),
    };
    let pasted = "first line\nsecond line";
    for error in [
        admission.settle_paste(pasted, &mut None).unwrap_err(),
        admission
            .observe_composer("fixture:0.0", Some(pasted), "submit", true, false)
            .unwrap_err(),
    ] {
        assert_eq!(error.code(), "send-composer-mismatch");
        assert_eq!(error.details().unwrap()["stage"], "submit");
    }
}

mod conflict_reads;
mod identity_reads;
mod stopped_idle;

mod transaction;

#[test]
fn codex_busy_survives_intervening_rows() {
    for (row, busy) in [
        ("Thinking (10s • esc to interrupt)", true),
        (
            "• Working (esc to interrupt) · 1 background terminal running",
            true,
        ),
        (
            "• Working (2m 17s • esc to interrupt) · 1 background terminal running · /ps to …",
            true,
        ),
        ("> • Working (10s • esc to interrupt)", false),
        ("The hint says ‘esc to interrupt’.", false),
    ] {
        for gap in ["", "Conversation interrupted\n"] {
            let pane = format!("{row}\n{gap}› \n");
            assert_eq!(composer::codex_busy(&pane), busy, "{pane:?}");
        }
    }
    assert!(composer::codex_busy(
        "• Working (esc to interrupt)\n  queued follow-up\n› \n"
    ));
    assert!(!composer::codex_busy(
        "• Working (esc to interrupt)\n› Next request\nDone.\n› \n"
    ));
}

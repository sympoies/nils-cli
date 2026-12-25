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

#[test]
fn a_change_seen_only_while_proving_a_wrap_is_a_mismatch() {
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
        "runtime": {"kind": "tmux", "tmux_session": "fixture", "started_at": "", "launch_id": "launch", "generation": 1}
    }))
    .unwrap();
    fs::create_dir_all(crate::session_dir(&context, "fixture")).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    // Plain reads stay clean. Only the read between navigation keys is edited.
    let tmux = temp.path().join("tmux");
    fs::write(
        &tmux,
        format!(
            "#!/bin/sh\n\
             pane() {{ printf '────────────────────\\n❯ %s words of the prompt and\\n  second words of the prompt\\n────────────────────\\n' \"$1\"; }}\n\
             case \"$1\" in\n\
             show-environment) printf 'AGENT_SESSION_ID=fixture\\nAGENT_SESSION_STATE_DIR={}\\nAGENT_SESSION_RUNTIME_ID=launch\\n';;\n\
             capture-pane) case \"$*\" in *display-message*) pane other; printf '2 1\\n';; *) pane first;; esac;;\n\
             esac\n",
            crate::display_path(&context.state_dir)
        ),
    )
    .unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let args = GuardArgs {
        require_empty_composer: true,
        claude_structured_prompt: true,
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
    let error = admission
        .observe_composer(
            "fixture:0.0",
            Some("first words of the prompt and second words of the prompt"),
            "submit",
            false,
            false,
        )
        .unwrap_err();
    assert_eq!(error.code(), "send-composer-mismatch");
}

mod identity_reads;
mod stopped_idle;

mod transaction;

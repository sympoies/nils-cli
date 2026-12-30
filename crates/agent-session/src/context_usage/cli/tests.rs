use std::{fs, io::Write};

use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::context_usage::session_metrics::tests::{history, record};

#[test]
fn reject_changes_between_projection_and_return() {
    let tmp = tempfile::tempdir().unwrap();
    let record = record(tmp.path(), "claude");
    let context = CliContext {
        state_dir: tmp.path().join("state"),
        host: None,
    };
    let path = history(tmp.path(), "claude");
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    let row = json!({
        "type":"assistant", "sessionId":"conversation", "message":{"usage":{"input_tokens":19}}
    });
    writeln!(file, "{row}").unwrap();
    crate::write_session_record(&context, &record).unwrap();
    let view = read(&context, "syn", || {}).unwrap();
    assert_eq!(view.context_usage.unwrap().used_tokens, Some(19));
    for field in [
        "created_at",
        "launch_id",
        "generation",
        "tmux",
        "provider",
        "conversation",
        "profile",
        "root",
        "window",
        "deleted",
        "live",
    ] {
        crate::write_session_record(&context, &record).unwrap();
        let error = read(&context, "syn", || {
            let mut next = record.clone();
            let runtime = next.runtime.as_mut().unwrap();
            match field {
                "created_at" => next.created_at = "2026-01-03T00:00:00Z".into(),
                "launch_id" => runtime.launch_id = "next".into(),
                "generation" => runtime.generation += 1,
                "tmux" => runtime.tmux_session = "other".into(),
                "provider" => next.provider_resume.as_mut().unwrap().provider = "codex".into(),
                "conversation" => {
                    next.provider_resume.as_mut().unwrap().session_id = "other".into()
                }
                "profile" => {
                    runtime.extra.insert("agent_profile".into(), json!("other"));
                }
                "root" => {
                    runtime.extra.insert(
                        "agent_profile_provider_config_dir".into(),
                        json!(tmp.path().join("other")),
                    );
                }
                "window" => {
                    next.agent_args = vec![
                        "--settings".into(),
                        r#"{"env":{"CLAUDE_CODE_MAX_CONTEXT_TOKENS":"131072"}}"#.into(),
                    ]
                }
                "deleted" => {
                    return fs::remove_file(
                        crate::session_dir(&context, &record.id).join("session.json"),
                    )
                    .unwrap();
                }
                "live" => {
                    return conversation::retain_observation(&context, &record, "other").unwrap();
                }
                _ => unreachable!(),
            }
            crate::write_session_record(&context, &next).unwrap();
        })
        .unwrap_err();
        assert_eq!(error.code(), "session-runtime-changed", "{field}");
    }
}

#[test]
fn stale_sidecar_cannot_bind_a_new_runtime() {
    let tmp = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: tmp.path().join("state"),
        host: None,
    };
    let mut session = record(tmp.path(), "claude");
    crate::write_session_record(&context, &session).unwrap();
    session.runtime.as_mut().unwrap().generation += 1;
    session.provider_resume = None;
    crate::write_session_document(&context, &session).unwrap();
    let view = read(&context, "synthetic", || panic!("stale provider identity")).unwrap();
    assert!(view.context_usage.is_none());
}

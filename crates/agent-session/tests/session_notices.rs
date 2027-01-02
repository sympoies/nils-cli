//! Public notice CLI boundary: metadata must fail before loading a session or body.
use nils_test_support::cmd::{CmdOptions, run_resolved};
use pretty_assertions::assert_eq;

#[test]
fn invalid_notice_metadata_has_no_side_effect() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("absent-state");
    let body = temp.path().join("absent-body");
    for (kind, source, id) in [
        ("Bad", "scheduler", "valid"),
        ("mailbox", "source-->injected", "valid"),
        ("mailbox", "scheduler", "bad\nid"),
    ] {
        let output = run_resolved(
            "agent-session",
            &[
                "--state-dir",
                state.to_str().unwrap(),
                "notice",
                "missing",
                "--kind",
                kind,
                "--source",
                source,
                "--id",
                id,
                "--summary",
                "Synthetic summary",
                "--body-file",
                body.to_str().unwrap(),
                "--format",
                "json",
            ],
            &CmdOptions::new().with_env_remove_prefix("AGENT_SESSION_"),
        );
        assert_eq!(output.code, 64);
        assert_eq!(
            output.stdout_json()["error"]["code"],
            "invalid-notice-field"
        );
        assert!(
            !state.exists(),
            "invalid fields must not create session state"
        );
    }
}

#[test]
fn notice_writers_are_disabled_by_default() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("absent-state");
    let body = temp.path().join("absent-body");
    for input in [
        vec![
            "notice",
            "missing",
            "--kind",
            "mailbox",
            "--source",
            "scheduler",
            "--summary",
            "Synthetic summary",
            "--body-file",
            body.to_str().unwrap(),
        ],
        vec![
            "start",
            "--agent",
            "claude",
            "--notice-kind",
            "dispatch.bootstrap",
            "--notice-source",
            "scheduler",
            "--prompt-file",
            body.to_str().unwrap(),
        ],
    ] {
        let mut args = vec!["--state-dir", state.to_str().unwrap()];
        args.extend(input);
        args.extend(["--format", "json"]);
        let output = run_resolved(
            "agent-session",
            &args,
            &CmdOptions::new().with_env_remove_prefix("AGENT_SESSION_"),
        );
        assert_eq!(output.code, 1, "{}", output.stderr_text());
        assert_eq!(
            output.stdout_json()["error"]["code"],
            "notice-writers-disabled"
        );
        assert!(!state.exists());
    }
}

#[test]
fn queued_notice_requires_a_durable_delivery_key_before_reading_body() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    let body = temp.path().join("missing-body");
    let output = run_resolved(
        "agent-session",
        &[
            "--state-dir",
            state.to_str().unwrap(),
            "notice",
            "missing",
            "--kind",
            "mailbox",
            "--source",
            "scheduler",
            "--summary",
            "Synthetic summary",
            "--body-file",
            body.to_str().unwrap(),
            "--queue",
            "--format",
            "json",
        ],
        &CmdOptions::new()
            .with_env_remove_prefix("AGENT_SESSION_")
            .with_env("AGENT_SESSION_NOTICE_WRITERS", "1"),
    );
    assert_eq!(output.code, 64);
    assert_eq!(
        output.stdout_json()["error"]["code"],
        "notice-queue-requires-idempotency-key"
    );
    assert!(!state.exists());
}

#[test]
fn shared_notice_corpus_matches_parser_and_encoder() {
    use agent_session::notice::{NoticeEnvelope, parse_notice};
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/session-notices-v1.json")).unwrap();
    for case in corpus["cases"].as_array().unwrap() {
        let input = case["input"].as_str().unwrap();
        let actual = parse_notice(input).map(|notice| {
            serde_json::json!({
                "kind":notice.metadata.kind(), "source":notice.metadata.source(),
                "id":notice.metadata.id(), "body":notice.body,
            })
        });
        assert_eq!(
            actual.unwrap_or(serde_json::Value::Null),
            case["notice"],
            "{}",
            case["name"]
        );
        if let Some(body) = case["notice"]["body"].as_str() {
            let metadata = NoticeEnvelope::new(
                case["notice"]["kind"].as_str().unwrap(),
                case["notice"]["source"].as_str().unwrap(),
                case["notice"]["id"].as_str(),
            )
            .unwrap();
            let encoded = metadata.encode(body).unwrap();
            assert_eq!(
                parse_notice(&encoded).unwrap().body.as_bytes(),
                body.as_bytes()
            );
        }
    }
}

#[test]
fn encoder_refuses_invalid_metadata_and_ambiguous_bodies() {
    use agent_session::notice::{NoticeEnvelope, NoticeError};
    for token in [
        "", "UPPER", "a--b", "a..b", "a_", "a/b", "a b", "a\nb", "a-->b", "é",
    ] {
        assert!(
            NoticeEnvelope::new(token, "scheduler", None).is_err(),
            "{token}"
        );
        assert!(
            NoticeEnvelope::new("mailbox", token, None).is_err(),
            "{token}"
        );
    }
    for id in ["", "a--b", "a/", "a\nb", "a b", "a-->"] {
        assert!(NoticeEnvelope::new("mailbox", "scheduler", Some(id)).is_err());
    }
    let metadata = NoticeEnvelope::new("mailbox", "scheduler", Some("1Aa-2.b_c")).unwrap();
    assert_eq!(metadata.encode(""), Err(NoticeError::EmptyBody));
    assert_eq!(
        metadata.encode("<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nBody"),
        Err(NoticeError::DoubleHeader)
    );
}

#[test]
fn missing_summary_is_refused_before_body_read_or_delivery() {
    let corpus: serde_json::Value = serde_json::from_str(include_str!(
        "../docs/specs/fixtures/history-row-classes-v1.json"
    ))
    .unwrap();
    let case = corpus["summary_encoding"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["error"] == "notice-summary-required")
        .expect("the notice contract fixture pins the missing-summary refusal");
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("absent-state");
    let absent = temp.path().join("absent-body");
    // Every body source below fails when it is read: a missing file and stdin
    // that is not valid UTF-8. Reading one before the refusal would report
    // that read failure instead of the missing-summary refusal.
    let state_text = state.display().to_string();
    let absent_text = absent.display().to_string();
    for (source, stdin) in [
        (vec!["--body-file", absent_text.as_str()], None),
        (vec!["--body-file", "-"], Some([0xff_u8])),
        (vec!["--text-stdin"], Some([0xff_u8])),
    ] {
        let mut args = vec![
            "--state-dir",
            state_text.as_str(),
            "notice",
            "missing",
            "--kind",
            case["kind"].as_str().unwrap(),
            "--source",
            "scheduler",
            "--idempotency-key",
            "unclaimed",
            "--format",
            "json",
        ];
        let name = source.join(" ");
        args.extend(source);
        let options = CmdOptions::new()
            .with_env_remove_prefix("AGENT_SESSION_")
            .with_env("AGENT_SESSION_NOTICE_WRITERS", "1");
        let output = match stdin {
            Some(bytes) => run_resolved("agent-session", &args, &options.with_stdin_bytes(&bytes)),
            None => run_resolved("agent-session", &args, &options),
        };
        assert_eq!(output.code, case["exit"].as_i64().unwrap() as i32, "{name}");
        let error = output.stdout_json();
        assert_eq!(error["error"]["code"], case["error"], "{name}");
        assert!(
            !state.exists(),
            "{name}: a refused notice must not load a target, claim a key or deliver"
        );
    }
}

#[test]
fn invalid_summary_is_refused_before_body_target_or_claim_without_echo() {
    let corpus: serde_json::Value = serde_json::from_str(include_str!(
        "../docs/specs/fixtures/history-row-classes-v1.json"
    ))
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("absent-state");
    let body = temp.path().join("absent-body");
    for case in corpus["summary_encoding"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|case| case["error"] == "notice-summary-invalid")
    {
        let output = run_resolved(
            "agent-session",
            &[
                "--state-dir",
                state.to_str().unwrap(),
                "notice",
                "missing",
                "--kind",
                "schedule.pulse",
                "--source",
                "scheduler",
                "--summary",
                case["summary"].as_str().unwrap(),
                "--body-file",
                body.to_str().unwrap(),
                "--idempotency-key",
                "unclaimed",
                "--format",
                "json",
            ],
            &CmdOptions::new()
                .with_env_remove_prefix("AGENT_SESSION_")
                .with_env("AGENT_SESSION_NOTICE_WRITERS", "1"),
        );
        assert_eq!(
            output.code,
            2,
            "{}: {} {}",
            case["name"],
            output.stdout_text(),
            output.stderr_text()
        );
        let error = output.stdout_json();
        assert_eq!(error["error"]["code"], "notice-summary-invalid");
        assert_eq!(
            error["error"]["message"],
            "notice summary must contain 1..70 Unicode scalar values, include non-whitespace text, and contain no controls or line separators"
        );
        assert!(!state.exists(), "{}", case["name"]);
    }
}

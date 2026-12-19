use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn write_private(path: &std::path::Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn audit(root: &std::path::Path, extra: &[&str]) -> Value {
    let mut command = Command::new(nils_test_support::bin::resolve("agent-session"));
    nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
    let output = command
        .args([
            "--state-dir",
            root.to_str().unwrap(),
            "message",
            "audit",
            "--format",
            "json",
        ])
        .args(extra)
        .env("AGENT_SESSION_MACHINE", "destination")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        format!(
            "stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        value["schema_version"],
        "cli.agent-session.message-audit.v1"
    );
    value["data"].clone()
}

#[test]
fn audit_fixture_lists_three_anomaly_classes_without_bodies_or_mutation() {
    let temp = tempfile::TempDir::new().unwrap();
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/coordination/mail-audit-v1.json")).unwrap();
    let registry = temp.path().join("coordination/registry.json");
    let journal = temp.path().join("coordination/federation-journal.json");
    write_private(&registry, &fixture["registry"]);
    write_private(&journal, &fixture["journal"]);
    write_private(
        &temp.path().join("sessions/stopped/session.json"),
        &json!({
            "schema_version":"agent-session.session.v1", "id":"stopped", "agent":"codex", "mode":"interactive",
            "title":null, "cwd":".", "tmux_session":"fixture", "prompt_file":null, "log_file":null,
            "created_at":"2030-01-01T00:00:00Z", "updated_at":"2030-01-01T00:00:00Z",
            "runtime":{"kind":"tmux", "tmux_session":"fixture", "generation":1, "started_at":"2030-01-01T00:00:00Z", "launch_id":"current-incarnation"}
        }),
    );
    let before_registry = fs::read(&registry).unwrap();
    let before_journal = fs::read(&journal).unwrap();
    let page = audit(temp.path(), &[]);
    assert_eq!(page["schema_version"], "agent-session.mail-audit.v1");
    assert_eq!(page["older_than_seconds"], 300);
    let records = page["records"].as_array().unwrap();
    let row = |id: &str| records.iter().find(|r| r["message_id"] == id).unwrap();
    assert!(
        row("overdue")["anomalies"]
            .as_array()
            .unwrap()
            .contains(&json!("overdue-unread"))
    );
    assert!(
        row("accepted-then-stopped")["anomalies"]
            .as_array()
            .unwrap()
            .contains(&json!("recipient-stopped"))
    );
    assert!(
        row("old-incarnation")["anomalies"]
            .as_array()
            .unwrap()
            .contains(&json!("incarnation-mismatch"))
    );
    assert!(
        row("missing")["anomalies"]
            .as_array()
            .unwrap()
            .contains(&json!("recipient-missing"))
    );
    assert!(
        row("queued")["anomalies"]
            .as_array()
            .unwrap()
            .contains(&json!("queued-overdue"))
    );
    assert!(
        row("failed-delivery")["anomalies"]
            .as_array()
            .unwrap()
            .contains(&json!("rejected"))
    );
    assert_eq!(row("failed-delivery")["sent_at"], Value::Null);
    assert_eq!(row("failed-delivery")["last_attempt_at"], Value::Null);
    assert_eq!(row("queued")["recipient_status"]["runtime"], "unknown");
    assert_eq!(row("overdue")["notification"]["state"], "prompt_submitted");
    assert!(row("overdue")["end_to_end_latency_seconds"].is_number());
    for canary in [
        "BODY_CANARY",
        "TOKEN_CANARY",
        "HASH_CANARY",
        "PATH_CANARY",
        "REASON_CANARY",
    ] {
        assert!(!page.to_string().contains(canary), "{canary}");
    }
    assert_eq!(fs::read(&registry).unwrap(), before_registry);
    assert_eq!(fs::read(&journal).unwrap(), before_journal);
    let first = audit(temp.path(), &["--limit", "1"]);
    let mut cursor = first["next_cursor"].as_str().unwrap().to_owned();
    let mut paged = first["records"].as_array().unwrap().clone();
    loop {
        let next = audit(temp.path(), &["--limit", "1", "--cursor", &cursor]);
        paged.extend(next["records"].as_array().unwrap().clone());
        let Some(next_cursor) = next["next_cursor"].as_str() else {
            break;
        };
        cursor = next_cursor.to_owned();
    }
    assert_eq!(
        paged.iter().map(|r| &r["message_id"]).collect::<Vec<_>>(),
        records.iter().map(|r| &r["message_id"]).collect::<Vec<_>>()
    );
}

#[test]
fn audit_reports_which_provider_not_ready_branch_deferred_the_wake() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/coordination/mail-audit-v1.json")).unwrap();
    for (reason, detail, expected) in [
        (
            "provider-not-ready",
            "prompt-control-unavailable",
            json!("prompt-control-unavailable"),
        ),
        (
            "provider-not-ready",
            "notice-attempt-not-admitted",
            json!("notice-attempt-not-admitted"),
        ),
        (
            "provider-not-ready",
            "notice-module-binding-mismatch",
            json!("notice-module-binding-mismatch"),
        ),
        (
            "provider-not-ready",
            "notice-baseline-unprovable",
            json!("notice-baseline-unprovable"),
        ),
        (
            "provider-not-ready",
            "notice-recipient-attached",
            json!("notice-recipient-attached"),
        ),
        (
            "provider-not-ready",
            "send-completion-evidence-missing",
            json!("send-completion-evidence-missing"),
        ),
        (
            "provider-not-ready",
            "completion-evidence-stalled",
            json!("completion-evidence-stalled"),
        ),
        (
            "recipient-coordination-not-quiescent",
            "broker-not-authoritative",
            json!("broker-not-authoritative"),
        ),
        (
            "provider-not-ready",
            "prompt-submission-refused:coordination-notification-superseded",
            json!("prompt-submission-refused:coordination-notification-superseded"),
        ),
        (
            "provider-not-ready",
            "prompt-submission-refused:unlisted-code",
            json!("prompt-submission-refused"),
        ),
        (
            "provider-not-ready",
            "prompt-submission-refused:BODY_CANARY",
            json!("prompt-submission-refused"),
        ),
        (
            "provider-not-ready",
            "notice-attempt-not-admitted:extra",
            Value::Null,
        ),
        ("provider-not-ready", "BODY_CANARY", Value::Null),
        (
            "recipient-coordination-not-quiescent",
            "restart-fenced",
            json!("restart-fenced"),
        ),
        (
            "recipient-coordination-not-quiescent",
            "prompt-control-unavailable",
            Value::Null,
        ),
        (
            "recipient-working",
            "prompt-control-unavailable",
            Value::Null,
        ),
    ] {
        let temp = tempfile::TempDir::new().unwrap();
        let mut registry = fixture["registry"].clone();
        let receipt = &mut registry["notifications"]["receipt"];
        receipt["last_reason"] = json!(reason);
        receipt["last_reason_detail"] = json!(detail);
        write_private(&temp.path().join("coordination/registry.json"), &registry);
        write_private(
            &temp.path().join("coordination/federation-journal.json"),
            &fixture["journal"],
        );
        let page = audit(temp.path(), &[]);
        let row = page["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["message_id"] == "overdue")
            .unwrap();
        assert_eq!(row["notification"]["reason_code"], reason);
        assert_eq!(row["notification"]["reason_detail"], expected, "{detail}");
    }
}

#[test]
fn audit_cli_preserves_parse_errors_and_reports_semantic_query_errors() {
    let temp = tempfile::TempDir::new().unwrap();
    for (args, expected) in [
        (vec!["--older-than", "nope"], "parse-error"),
        (vec!["--limit", "0"], "mail-audit-query-invalid"),
        (vec!["--cursor", "invalid"], "mail-audit-query-invalid"),
        (vec!["--mailbox-state", "bogus"], "mail-audit-query-invalid"),
    ] {
        let mut command = Command::new(nils_test_support::bin::resolve("agent-session"));
        nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
        let output = command
            .args([
                "--state-dir",
                temp.path().to_str().unwrap(),
                "message",
                "audit",
                "--format",
                "json",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            value["schema_version"],
            "cli.agent-session.message-audit.v1"
        );
        assert_eq!(value["error"]["code"], expected);
    }
}

#[test]
fn audit_reads_a_labeled_federation_journal_as_available() {
    let temp = tempfile::TempDir::new().unwrap();
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/coordination/mail-audit-v1.json")).unwrap();
    let mut journal = fixture["journal"].clone();
    journal["schema_version"] = json!("agent-session.federation-journal.v7");
    write_private(
        &temp.path().join("coordination/registry.json"),
        &fixture["registry"],
    );
    write_private(
        &temp.path().join("coordination/federation-journal.json"),
        &journal,
    );
    let page = audit(temp.path(), &[]);
    assert_eq!(page["sources"]["outbox"], "available");
    assert_eq!(page["partial"], false);
}

#[test]
fn audit_advertises_each_notification_capability_once() {
    let temp = tempfile::TempDir::new().unwrap();
    let data = audit(temp.path(), &[]);
    assert_eq!(
        data["notification_capabilities"],
        json!(["routine-coalescing-v1", "notice-batch-v1"])
    );
}

#[test]
fn audit_mailbox_state_filter_returns_only_unread_records_in_one_page() {
    let temp = tempfile::TempDir::new().unwrap();
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/coordination/mail-audit-v1.json")).unwrap();
    // A busy mailbox: 250 read messages, three unread, plus source deliveries
    // that carry no mailbox state and must be excluded while filtering.
    let mut messages = (0..250)
        .map(|index| {
            json!({
                "message_id": format!("read-{index:03}"),
                "sender_session_id": "sender",
                "sender_incarnation": "sender-incarnation",
                "recipient_session_id": "recipient",
                "recipient_incarnation": "current-incarnation",
                "state": "read",
                "revision": 1,
                "created_at_epoch": 200,
                "expires_at_epoch": 2000000000,
            })
        })
        .collect::<Vec<_>>();
    messages.extend(
        ["unread-a", "unread-b", "unread-c"]
            .into_iter()
            .map(|message_id| {
                json!({
                    "message_id": message_id,
                    "sender_session_id": "sender",
                    "sender_incarnation": "sender-incarnation",
                    "recipient_session_id": "recipient",
                    "recipient_incarnation": "current-incarnation",
                    "state": "unread",
                    "revision": 1,
                    "created_at_epoch": 200,
                    "expires_at_epoch": 2000000000,
                })
            }),
    );
    write_private(
        &temp.path().join("coordination/registry.json"),
        &json!({
            "schema_version": "agent-session.coordination-registry.v1",
            "messages": messages,
        }),
    );
    write_private(
        &temp.path().join("coordination/federation-journal.json"),
        &fixture["journal"],
    );
    // Without the filter the 255 records span three pages at the limit cap.
    let mut page = audit(temp.path(), &["--limit", "100"]);
    let mut pages = 1;
    while let Some(cursor) = page["next_cursor"].as_str().map(str::to_owned) {
        page = audit(temp.path(), &["--limit", "100", "--cursor", &cursor]);
        pages += 1;
    }
    assert_eq!(pages, 3);
    // The server-side filter answers the unread question in one page.
    let mut command = Command::new(nils_test_support::bin::resolve("agent-session"));
    nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
    let output = command
        .args([
            "--state-dir",
            temp.path().to_str().unwrap(),
            "message",
            "audit",
            "--format",
            "json",
            "--mailbox-state",
            "unread",
            "--include-healthy",
        ])
        .env("AGENT_SESSION_MACHINE", "destination")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "audit stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        envelope["schema_version"],
        "cli.agent-session.message-audit.v1"
    );
    let page = envelope["data"].clone();
    let records = page["records"].as_array().unwrap();
    assert_eq!(
        records.iter().map(|r| &r["message_id"]).collect::<Vec<_>>(),
        vec![&json!("unread-a"), &json!("unread-b"), &json!("unread-c")]
    );
    for record in records {
        assert_eq!(record["mailbox_state"], "unread");
    }
    assert!(page["next_cursor"].is_null());
}

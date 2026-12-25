//! What import and reconcile report about Claude transcripts that can hold a
//! copy without a mark. The transcripts are synthetic.

use std::fs;

use nils_test_support::cmd::run_resolved;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::archive_commands::Host;

/// A session with one turn, whose transcript is from the given version.
fn session(host: &Host, id: &str, role: &str, version: &str, time: &str) {
    let conversation = format!("prov-{id}");
    host.record(id, "claude", Some(role), &conversation);
    let row = |kind: &str, text: &str| {
        json!({"type": kind, "uuid": format!("{id} {text}"), "sessionId": conversation,
            "version": version, "timestamp": time, "promptId": format!("prompt-{id}"),
            "message": {"content": [{"type": "text", "text": text}]}})
    };
    let mut rows = vec![row("user", "same prompt"), row("assistant", "same answer")];
    let own = |text: &str| format!("{text} of {id}");
    rows.push(row("user", &own("prompt")));
    rows.push(row("assistant", &own("answer")));
    for row in &mut rows[2..] {
        row["promptId"] = format!("prompt-two-{id}").into();
    }
    for row in rows.iter_mut().filter(|row| row["type"] == "assistant") {
        row.as_object_mut().unwrap().remove("promptId");
    }
    let dir = host.path("home/.claude/projects/work");
    fs::create_dir_all(&dir).unwrap();
    let lines: Vec<_> = rows.iter().map(Value::to_string).collect();
    fs::write(dir.join(format!("{conversation}.jsonl")), lines.join("\n")).unwrap();
}

fn count(report: &Value, key: &str) -> u64 {
    report[key].as_u64().unwrap()
}

#[test]
fn a_text_of_two_roles_waits_for_a_decision() {
    let host = Host::new();
    let (early, late) = ("2026-12-05T10:00:00.000Z", "2026-12-06T10:00:00.000Z");
    session(&host, "one", "builder", "2.1.354", early);
    session(&host, "two", "aide", "2.1.354", late);

    let report = host.import(&["--dry-run"]);
    assert_eq!(count(&report, "written"), 4);
    assert_eq!(count(&report, "same_text_same_time"), 0);
    assert_eq!(count(&report, "same_text_other_time"), 4);
    assert_eq!(host.texts(), []);

    // Reconcile has no such option, also when it reads only one session.
    for args in [&["--changed"][..], &["--changed"], &["--session", "two"]] {
        host.reconcile(args);
        let texts = host.texts();
        assert_eq!(texts.len(), 4);
        assert!(texts.iter().all(|(_, _, text)| !text.contains("same")));
    }

    let report = host.import(&["--include-repeated-text"]);
    assert_eq!(count(&report, "written"), 4);
    assert_eq!(count(&report, "same_text_other_time"), 0);
    assert_eq!(host.texts().len(), 8);
}

#[test]
fn an_equal_text_and_time_has_no_option() {
    let host = Host::new();
    let time = "2026-12-05T10:00:00.000Z";
    session(&host, "one", "builder", "2.1.354", time);
    session(&host, "two", "aide", "2.1.354", time);
    let report = host.import(&["--include-repeated-text"]);
    assert_eq!(count(&report, "written"), 4);
    assert_eq!(count(&report, "same_text_same_time"), 4);
}

#[test]
fn a_dry_run_reports_each_version_and_no_text() {
    let host = Host::new();
    session(
        &host,
        "old",
        "builder",
        "2.1.200",
        "2026-12-01T10:00:00.000Z",
    );
    session(
        &host,
        "new",
        "builder",
        "2.1.354",
        "2026-12-02T10:00:00.000Z",
    );
    let report = host.import(&["--dry-run"]);
    let mut skipped = json!({"marked_copy": 0, "answered_prompt_id": 0,
        "answered_prompt_id_other_input": 0, "shared_prompt_id": 0,
        "before_first_action": 0, "old_version": 2, "in_two_transcripts": 0, "same_text_same_time": 0, "same_text_other_time": 0});
    let old = json!({"versions": "before 2.1.250", "transcripts": 1, "prompts": 0,
        "skipped_prompts": skipped});
    skipped["old_version"] = 0.into();
    let new = json!({"versions": "2.1.336 and later", "transcripts": 1, "prompts": 2,
        "skipped_prompts": skipped});
    assert_eq!(report["claude"], json!([old, new]));
    let output = report.to_string();
    assert!(!output.contains("same prompt") && !output.contains("prompt of"));

    let args = ["archive", "import", "--since", "2026-12-01", "--dry-run"];
    let text = run_resolved("agent-session", &args, &host.options()).stdout_text();
    let old =
        "Claude Code before 2.1.250: transcripts 1, prompts 0, skipped prompts: old_version 2";
    assert!(text.lines().any(|line| line == old), "{text}");
    assert!(!text.contains("same prompt") && !text.contains("prompt of"));
}

/// Reconcile has no date limit, so it stores later what `--since` leaves out.
#[test]
fn the_rows_before_the_first_date_are_counted() {
    let host = Host::new();
    session(
        &host,
        "early",
        "builder",
        "2.1.354",
        "2026-11-05T10:00:00.000Z",
    );
    session(
        &host,
        "late",
        "builder",
        "2.1.354",
        "2026-12-05T10:00:00.000Z",
    );
    session(
        &host,
        "other",
        "other",
        "2.1.354",
        "2026-11-06T10:00:00.000Z",
    );
    session(
        &host,
        "old",
        "builder",
        "2.1.200",
        "2026-11-07T10:00:00.000Z",
    );
    // The archive already has the early prompts.
    let run = |args: &[&str]| host.run_with(args, &[("AGENT_SESSION_ARCHIVE_FINAL", "0")]);
    let first = run(&["import", "--since", "2026-11-01"]);
    assert_eq!(first.code, 0, "{}", first.stderr_text());
    assert_eq!(host.texts().len(), 4);

    let report = host.import(&["--dry-run"]);
    assert_eq!(count(&report, "written"), 2);
    assert_eq!(count(&report, "missing_before_since"), 2);
    let report = host.import(&[]);
    assert_eq!(count(&report, "written"), 2);
    assert_eq!(count(&report, "missing_before_since"), 2);
    let report = host.reconcile(&[]);
    assert_eq!(count(&report, "written"), 2);
    assert_eq!(count(&report, "missing_before_since"), 0);
}

//! `archive remove`, and the marks that keep the removed rows out, on synthetic
//! transcripts only.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use nils_test_support::cmd::CmdOutput;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::archive_batch::{close, live_rows, months};
use super::archive_commands::{Host, hex, month_file, populated, succeeded, text, tree};
use super::archive_origin::{host as sender_host, prompt, send_as};
use super::archive_reconcile::{eventually, serve};
use super::conversation_archive::WAIT_FOR_ARCHIVE;

const TURN: [(&str, &str); 2] = [("ask", "QUESTION"), ("say", "ANSWER")];

fn run(host: &Host, args: &[&str]) -> CmdOutput {
    let mut full = vec!["remove", "--role", "builder"];
    full.extend_from_slice(args);
    host.run_with(&full, &[])
}

fn remove(host: &Host, args: &[&str]) -> Value {
    succeeded(&run(host, args))
}

/// The lines that do not name `session`.
fn without(host: &Host, session: &str) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut months = months(host);
    let name = format!("\"session_id\":\"{session}\"");
    for lines in months.values_mut() {
        lines.retain(|line| !line.contains(&name));
    }
    months
}

fn stop(host: &Host, session: &str, provider: &str, turn: &str, answer: &str) {
    let event = json!({"hook_event_name": "Stop", "session_id": provider,
        "prompt_id": turn, "last_assistant_message": answer});
    host.hook(session, &event, true, &[WAIT_FOR_ARCHIVE]);
}

fn covered(value: &Value) -> Vec<&str> {
    let copies = value["copies"].as_array().unwrap().iter();
    let covered = copies.filter(|copy| copy["covered"] == true);
    covered.map(|copy| copy["copy"].as_str().unwrap()).collect()
}

fn count(value: &Value, copy: &str) -> u64 {
    let mut copies = value["copies"].as_array().unwrap().iter();
    let copy = copies.find(|entry| entry["copy"] == copy).unwrap();
    copy["count"].as_u64().unwrap()
}

#[test]
fn a_removed_session_is_gone_from_every_month_and_stays_away() {
    let host = populated();
    host.import(&[]);
    for month in ["2026-11", "2027-02"] {
        live_rows(&host, month);
    }
    close(&host, &month_file("builder", "2026-12"));
    let expected = without(&host, "claude-one");
    let archive = tree(&host.path("archive"));

    let dry = remove(&host, &["--session", "claude-one"]);
    assert_eq!((&dry["dry_run"], &dry["rows"]), (&json!(true), &json!(7)));
    assert_eq!(
        dry["months"],
        json!([{"role": "builder", "month": "2026-12", "rows": 5},
            {"role": "builder", "month": "2027-01", "rows": 2}])
    );
    assert_eq!(tree(&host.path("archive")), archive);
    assert!(!host.path("archive.removed").exists());

    let args = ["--session", "claude-one", "--execute"];
    let removed = remove(&host, &args);
    assert_eq!(removed["months"], dry["months"]);
    assert_eq!(covered(&removed), ["months", "spool"]);
    assert_eq!(months(&host), expected);
    for file in ["2026-11", "2027-02"] {
        let file = month_file("builder", file);
        let file = Path::new(file.strip_prefix("archive/").unwrap());
        assert_eq!(tree(&host.path("archive"))[file], archive[file]);
    }

    let dir = host.path("archive.removed");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join("claude-one.json")), 0o600);
    let mark = fs::read_to_string(dir.join("claude-one.json")).unwrap();
    assert!(mark.contains("prov-claude-1"));
    assert!(!mark.contains("question") && !removed.to_string().contains("question"));

    let files = tree(host.tmp.path());
    assert_eq!(remove(&host, &args)["rows"], 0);
    assert_eq!(tree(host.tmp.path()), files);

    let report = host.import(&[]);
    assert_eq!(
        (&report["written"], &report["removed"]),
        (&json!(0), &json!(7))
    );
    assert_eq!(host.reconcile(&[])["written"], 0);
    stop(&host, "claude-one", "prov-claude-1", "p-9", "LATER");
    assert_eq!((months(&host), host.spooled()), (expected, 0));

    host.record("other", "claude", Some("builder"), "prov-other");
    stop(&host, "other", "prov-other", "p-9", "OTHER");
    let mut stored = months(&host).into_values().flatten();
    assert!(stored.any(|line| line.contains("OTHER")));
}

#[test]
fn a_month_that_failed_is_not_covered_and_the_others_are_done() {
    let host = populated();
    host.import(&[]);
    let expected = without(&host, "claude-one");
    let month = host.path(&month_file("builder", "2027-01"));
    // The removal does not follow a link, so this month fails.
    let moved = host.path("moved");
    fs::rename(&month, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &month).unwrap();
    let args = ["--session", "claude-one", "--execute"];
    let output = run(&host, &args);
    assert_eq!(output.code, 1);
    let error = &output.stdout_json()["error"];
    assert_eq!(error["code"], "archive-remove-incomplete");
    assert_eq!(error["details"]["rows"], 5);
    assert_eq!(covered(&error["details"]), ["spool"]);

    fs::remove_file(&month).unwrap();
    fs::rename(&moved, &month).unwrap();
    assert_eq!(remove(&host, &args)["rows"], 2);
    assert_eq!(months(&host), expected);
}

/// The session has no row yet. The daemon starts after the removal.
#[test]
fn the_daemon_does_not_store_a_removed_session() {
    let host = populated();
    let args = ["--session", "claude-one", "--execute"];
    assert_eq!(remove(&host, &args)["rows"], 0);
    let (_daemon, _) = serve(&host, Some("15"));
    eventually("the run ends", || {
        host.path("state/archive-reconcile/unchanged.json").exists()
    });
    let rows = host.rows();
    assert_eq!(rows.len(), 9);
    assert!(
        rows.iter()
            .all(|(_, row)| row["session_id"] != "claude-one")
    );
}

/// Import names the first session that ran the conversation. Without its record
/// that is the next one.
#[test]
fn a_later_session_does_not_bring_the_conversation_back() {
    let host = Host::new();
    host.record("first", "claude", Some("builder"), "prov-a");
    host.record("second", "claude", Some("builder"), "prov-a");
    host.transcript("prov-a", &TURN);
    assert_eq!(host.reconcile(&[])["written"], 2);

    let removed = remove(&host, &["--session", "first", "--execute"]);
    assert_eq!(removed["rows"], 2);
    assert_eq!(
        removed["related_sessions"],
        json!([{"session_id": "second", "same_conversation_as": ["first"]}])
    );
    fs::remove_dir_all(host.session_dir("first")).unwrap();
    let report = host.reconcile(&[]);
    assert_eq!(
        (&report["written"], &report["removed"]),
        (&json!(0), &json!(2))
    );
    assert_eq!(host.rows(), []);
}

#[test]
fn a_removal_waits_for_a_writer_and_takes_its_row() {
    let host = populated();
    host.import(&[]);
    let file = host.path(&month_file("builder", "2026-12"));
    let lock = host.hold(&month_file("builder", "2026-12"));
    let args = ["remove", "--role", "builder", "--session", "claude-one"];
    let mut run = host.spawn(&[&args[..], &["--execute"]].concat());
    let mark = host.path("archive.removed/claude-one.json");
    eventually("the mark is written", || mark.exists());
    let mut writer = fs::File::options().append(true).open(file).unwrap();
    let (_, mut row) = host.rows().remove(0);
    for session in ["claude-one", "other"] {
        (row["id"], row["session_id"]) = (json!(hex(session)), json!(session));
        writeln!(writer, "{row}").unwrap();
    }
    let expected = without(&host, "claude-one");
    drop(lock);
    assert!(run.wait().unwrap().success());
    assert_eq!(months(&host), expected);
}

#[test]
fn a_removal_that_stopped_after_the_marks_is_finished_by_the_next_one() {
    let host = populated();
    host.import(&[]);
    let expected = without(&host, "claude-one");
    let lock = host.hold(&month_file("builder", "2026-12"));
    let args = ["remove", "--role", "builder", "--session", "claude-one"];
    let mut run = host.spawn(&[&args[..], &["--execute"]].concat());
    let mark = host.path("archive.removed/claude-one.json");
    eventually("the mark is written", || mark.exists());
    run.kill().unwrap();
    run.wait().unwrap();
    drop(lock);

    let before = months(&host);
    stop(&host, "claude-one", "prov-claude-1", "p-9", "LATER");
    assert_eq!(host.reconcile(&[])["written"], 0);
    assert_eq!(months(&host), before);
    let rest = remove(&host, &["--session", "claude-one", "--execute"]);
    assert_eq!(rest["rows"], 7);
    assert_eq!(months(&host), expected);
}

#[test]
fn marks_that_cannot_be_used_stop_the_removal_and_every_writer() {
    let host = populated();
    host.import(&[]);
    host.record("later", "claude", Some("builder"), "prov-later");
    host.transcript("prov-later", &TURN);
    let archive = tree(&host.path("archive"));
    let dir = host.path("archive.removed");
    fs::write(&dir, "").unwrap();
    let output = run(&host, &["--session", "claude-one", "--execute"]);
    assert_eq!(output.code, 1);
    let error = &output.stdout_json()["error"];
    assert_eq!(error["code"], "archive-remove-failed");

    let output = host.run_with(&["reconcile"], &[]);
    assert_eq!(output.code, 1);
    stop(&host, "later", "prov-later", "p-9", "OTHER");
    assert_eq!(tree(&host.path("archive")), archive);
    assert_eq!(host.spooled(), 1);

    fs::remove_file(&dir).unwrap();
    let report = host.reconcile(&[]);
    assert_eq!(
        (&report["spool"]["drained"], &report["written"]),
        (&json!(1), &json!(2))
    );
    assert!(host.answers().iter().any(|(text, _)| text == "OTHER"));
}

#[test]
fn spooled_rows_are_removed_and_their_conversation_is_held() {
    let host = Host::new();
    host.spool(&hex("row"), "2026-12-05T00:00:00.000Z", "SPOOLED");
    assert_eq!(remove(&host, &["--session", "s"])["spooled"], 1);
    assert_eq!(host.spooled(), 1);
    let removed = remove(&host, &["--session", "s", "--execute"]);
    assert_eq!(
        (&removed["rows"], &removed["spooled"]),
        (&json!(0), &json!(1))
    );
    assert_eq!((host.spooled(), host.rows()), (0, vec![]));

    // The row of session `s` named the conversation `p`.
    host.record("later", "claude", Some("builder"), "p");
    host.transcript("p", &TURN);
    let report = host.reconcile(&[]);
    assert_eq!(
        (&report["written"], &report["removed"]),
        (&json!(0), &json!(2))
    );
}

#[test]
fn a_speaker_selects_the_labelled_prompts_and_their_answers() {
    let host = sender_host("claude");
    send_as(&host, "alice");
    prompt(&host, "p-1", "same input");
    stop(&host, "target", "provider", "p-1", "ANSWER 1");
    send_as(&host, "bob");
    prompt(&host, "p-2", "same input");
    stop(&host, "target", "provider", "p-2", "ANSWER 2");
    prompt(&host, "p-3", "typed");
    stop(&host, "target", "provider", "p-3", "ANSWER 3");
    assert_eq!(host.rows().len(), 6);

    let other = remove(&host, &["--speaker", "Alice", "--execute"]);
    assert_eq!(other["rows"], 0);
    assert_eq!(other["prompts_without_speaker"], 1);

    let dry = remove(&host, &["--speaker", "alice"]);
    assert_eq!((&dry["dry_run"], &dry["rows"]), (&json!(true), &json!(2)));
    assert_eq!(host.rows().len(), 6);
    let removed = remove(&host, &["--speaker", "alice", "--execute"]);
    assert_eq!(removed["rows"], 2);
    let expected = [
        text("builder", "human", "same input"),
        text("builder", "final", "ANSWER 2"),
        text("builder", "human", "typed"),
        text("builder", "final", "ANSWER 3"),
    ];
    assert_eq!(host.texts(), expected);

    // The transcript has the same turns, without a sender.
    let turns = [
        ("ask", "same input"),
        ("say", "ANSWER 1"),
        ("ask", "same input"),
        ("say", "ANSWER 2"),
        ("ask", "typed"),
        ("say", "ANSWER 3"),
    ];
    host.transcript("provider", &turns);
    host.live(&[]);
    let report = host.reconcile(&[]);
    assert_eq!(
        (&report["written"], &report["removed"]),
        (&json!(0), &json!(2))
    );
    // Neither does a second delivery of the hook.
    stop(&host, "target", "provider", "p-1", "ANSWER 1");
    assert_eq!(host.texts(), expected);
    assert_eq!(host.spooled(), 0);
}

#[test]
fn a_removal_is_limited_to_one_role_and_counts_the_rest() {
    let host = populated();
    host.import(&[]);
    let archive = tree(&host.path("archive"));
    let removed = remove(&host, &["--session", "agy-one"]);
    assert_eq!(removed["rows"], 0);
    assert_eq!(count(&removed, "other-roles"), 4);

    let role = host.path("archive/builder");
    fs::write(role.join("2026-12.elsewhere.jsonl"), "").unwrap();
    fs::write(role.join(".tmpabc"), "").unwrap();
    let removed = remove(&host, &["--session", "agy-one"]);
    assert_eq!(count(&removed, "other-host-names"), 1);
    assert_eq!(count(&removed, "unfinished-files"), 1);
    fs::remove_file(role.join("2026-12.elsewhere.jsonl")).unwrap();
    fs::remove_file(role.join(".tmpabc")).unwrap();

    for args in [
        &["remove", "--role", "builder", "--execute"][..],
        &["remove", "--session", "agy-one", "--execute"],
        &["remove", "--role", "../aide", "--session", "a", "--execute"],
        &["remove", "--role", "aide", "--session", "../a", "--execute"],
        &[
            "remove",
            "--role",
            "aide",
            "--session",
            "a",
            "--speaker",
            "b",
            "--execute",
        ],
    ] {
        assert_ne!(host.run_with(args, &[]).code, 0, "{args:?}");
    }
    assert_eq!(tree(&host.path("archive")), archive);
    assert!(!host.path("archive.removed").exists());
}

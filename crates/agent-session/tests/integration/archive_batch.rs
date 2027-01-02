//! The batch id of an import or reconcile run, and `archive remove-batch`, on
//! synthetic transcripts only.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;

use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};

use super::archive_commands::{Host, hex, month_file, populated, succeeded, tree};
use super::archive_reconcile::eventually;

const TURN: [(&str, &str); 2] = [("ask", "QUESTION"), ("say", "ANSWER")];

pub(super) fn zstd(args: &[&str], path: &Path) -> Vec<u8> {
    let output = Command::new("zstd").args(args).arg(path).output().unwrap();
    assert!(output.status.success());
    output.stdout
}

/// Compress a month as `close-month` does.
pub(super) fn close(host: &Host, month: &str) {
    zstd(&["-q", "--rm"], &host.path(month));
}

/// The lines of each month, open or closed, without the extension of its file.
pub(super) fn months(host: &Host) -> BTreeMap<String, Vec<String>> {
    let root = host.path("archive");
    let mut months = BTreeMap::new();
    for (path, bytes) in tree(&root) {
        let name = path.to_str().unwrap();
        let (name, bytes) = match name.strip_suffix(".zst") {
            Some(plain) => (plain, zstd(&["-q", "-d", "-c"], &root.join(&path))),
            None => (name, bytes),
        };
        if name.ends_with(".jsonl") {
            let text = String::from_utf8(bytes).unwrap();
            let lines = text.lines().map(str::to_owned).collect();
            assert_eq!(months.insert(name.to_owned(), lines), None);
        }
    }
    months
}

fn batches(host: &Host) -> BTreeSet<Option<String>> {
    let rows = months(host).into_values().flatten();
    rows.map(|line| {
        let row: Value = serde_json::from_str(&line).unwrap();
        row["batch"].as_str().map(str::to_owned)
    })
    .collect()
}

fn id(report: &Value) -> String {
    report["batch"].as_str().expect("a batch id").to_owned()
}

/// A row of live capture, which has no batch, and an unreadable line.
pub(super) fn live_rows(host: &Host, month: &str) {
    let path = host.path(&month_file("builder", month));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let live = json!({"v": 1, "id": hex(month), "cls": "human", "text": "LIVE", "capture": "hook"});
    fs::write(path, format!("{live}\n{{broken\n")).unwrap();
}

#[test]
fn each_run_marks_the_rows_that_it_adds_with_one_id() {
    let host = populated();
    assert_eq!(host.import(&["--dry-run"])["batch"], Value::Null);

    let first = id(&host.import(&[]));
    assert_eq!(batches(&host), BTreeSet::from([Some(first.clone())]));
    assert_eq!(host.import(&[])["batch"], Value::Null);

    host.record("later", "claude", Some("builder"), "prov-later");
    host.transcript("prov-later", &TURN);
    let second = id(&host.reconcile(&[]));
    assert_ne!(first, second);
    let expected = BTreeSet::from([Some(first), Some(second)]);
    assert_eq!(batches(&host), expected);
}

#[test]
fn a_removal_leaves_every_row_of_another_batch_and_without_one() {
    let host = populated();
    for month in ["2026-12", "2027-01"] {
        live_rows(&host, month);
    }
    host.record("early", "claude", Some("builder"), "prov-early");
    host.transcript("prov-early", &TURN);
    let early = id(&host.reconcile(&["--session", "early"]));
    let before = months(&host);

    let batch = id(&host.import(&[]));
    assert_ne!(batch, early);
    close(&host, &month_file("builder", "2026-12"));
    let imported = months(&host);
    let files = tree(&host.path("archive"));

    let dry = succeeded(&host.run_with(&["remove-batch", &batch], &[]));
    assert_eq!(dry["dry_run"], true);
    assert_eq!(tree(&host.path("archive")), files);

    let removed = succeeded(&host.run_with(&["remove-batch", &batch, "--execute"], &[]));
    assert_eq!(removed["dry_run"], false);
    assert_eq!(removed["months"], dry["months"]);
    let mut counted = 0;
    for month in removed["months"].as_array().unwrap() {
        let (role, name) = (month["role"].as_str(), month["month"].as_str());
        let file = month_file(role.unwrap(), name.unwrap());
        let file = file.strip_prefix("archive/").unwrap();
        let lines = |of: &BTreeMap<String, Vec<String>>| of.get(file).map_or(0, Vec::len);
        assert_eq!(month["rows"], lines(&imported) - lines(&before));
        counted += month["rows"].as_u64().unwrap();
    }
    assert_eq!(removed["rows"], counted);

    let mut after = months(&host);
    // A month that has no row left stays as an empty file.
    after.retain(|_, lines| !lines.is_empty());
    assert_eq!(after, before);

    let again = host.run_with(&["remove-batch", &batch, "--execute"], &[]);
    assert_eq!(again.code, 1);
    assert_eq!(
        again.stdout_json()["error"]["code"],
        "archive-batch-not-found"
    );
}

#[test]
fn a_removal_that_failed_for_one_month_is_finished_by_the_next_one() {
    for closed in [false, true] {
        let host = populated();
        let batch = id(&host.import(&[]));
        let files = ["2026-12", "2027-01"].map(|month| month_file("builder", month));
        let extension = if closed { ".zst" } else { "" };
        if closed {
            files.iter().for_each(|file| close(&host, file));
        }
        let [_, second] = files.map(|file| host.path(&format!("{file}{extension}")));
        let content = fs::read(&second).unwrap();
        // The removal does not follow a link, so this month fails.
        let moved = host.path("moved");
        fs::rename(&second, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &second).unwrap();

        let output = host.run_with(&["remove-batch", &batch, "--execute"], &[]);
        assert_eq!(output.code, 1);
        let error = &output.stdout_json()["error"];
        assert_eq!(error["code"], "archive-remove-batch-incomplete");
        assert_eq!(error["details"]["failures"].as_array().unwrap().len(), 1);
        assert_eq!(fs::read(&moved).unwrap(), content);

        fs::remove_file(&second).unwrap();
        fs::rename(&moved, &second).unwrap();
        let rest = succeeded(&host.run_with(&["remove-batch", &batch, "--execute"], &[]));
        assert_eq!(rest["months"].as_array().unwrap().len(), 1);
        assert_eq!(rest["months"][0]["month"], "2027-01");
        assert_eq!(batches(&host), BTreeSet::new());
    }
}

#[test]
fn a_run_after_a_stopped_one_continues_its_batch() {
    for command in [&["import", "--since", "2026-12-01"][..], &["reconcile"][..]] {
        let host = populated();
        // The first month is written, and the run waits for the second one.
        let lock = host.hold(&month_file("builder", "2027-01"));
        let mut run = host.spawn(command);
        let first = host.path(&month_file("builder", "2026-12"));
        eventually("the first month is written", || {
            fs::read_to_string(&first).is_ok_and(|month| month.lines().count() == 10)
        });
        run.kill().unwrap();
        run.wait().unwrap();
        drop(lock);

        let batch = id(&succeeded(&host.run_with(command, &[])));
        assert_eq!(batches(&host), BTreeSet::from([Some(batch.clone())]));
        succeeded(&host.run_with(&["remove-batch", &batch, "--execute"], &[]));
        assert_eq!(batches(&host), BTreeSet::new());

        // That run ended, so the next one has an id of its own.
        assert_ne!(id(&succeeded(&host.run_with(command, &[]))), batch);
    }
}

//! Monthly close (acceptance 11). Needs the `zstd` binary.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use agent_memory::Archive;
use agent_memory::close::close_months;
use pretty_assertions::assert_eq;

use common::{config, human, ts_ms};

fn zstd_decompress(path: &Path) -> String {
    let out = Command::new("zstd")
        .args(["-dc", "-q"])
        .arg(path)
        .output()
        .expect("the zstd binary is required for these tests");
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

fn seed(root: &Path) -> Archive {
    let archive = Archive::new(config(root));
    archive.append(human(
        "t1",
        "october needle one",
        "2026-10-05T01:00:00.000Z",
    ));
    archive.append(human("t2", "october two", "2026-10-06T01:00:00.000Z"));
    archive.append(human(
        "t3",
        "december still open",
        "2026-12-10T01:00:00.000Z",
    ));
    archive
}

#[test]
fn a_finished_month_becomes_a_verified_zst_and_the_original_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("archive");
    seed(&root);
    let now = ts_ms("2026-12-14T00:00:00.000Z") / 1000;
    let report = close_months(&config(&root), "host-a", now).unwrap();
    let closed = root.join("worker/2026-10.host-a.jsonl.zst");
    assert_eq!(report.closed, vec![closed.clone()]);
    assert!(!root.join("worker/2026-10.host-a.jsonl").exists());
    let text = zstd_decompress(&closed);
    assert_eq!(text.lines().count(), 2);
    assert!(text.contains("october needle one"));
    assert!(
        root.join("worker/2026-12.host-a.jsonl").exists(),
        "open month stays"
    );
}

#[test]
fn a_month_that_ended_less_than_seven_days_ago_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("archive");
    let archive = Archive::new(config(&root));
    archive.append(human("t1", "november", "2026-11-20T01:00:00.000Z"));
    let now = ts_ms("2026-12-04T00:00:00.000Z") / 1000;
    let report = close_months(&config(&root), "host-a", now).unwrap();
    assert!(report.closed.is_empty());
    assert!(root.join("worker/2026-11.host-a.jsonl").exists());
}

#[test]
fn a_late_row_is_a_second_frame_and_the_file_is_still_one_stream() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("archive");
    let archive = seed(&root);
    let now = ts_ms("2026-12-14T00:00:00.000Z") / 1000;
    close_months(&config(&root), "host-a", now).unwrap();
    let outcome = archive.append(human(
        "t9",
        "late october arrival",
        "2026-10-30T01:00:00.000Z",
    ));
    assert_eq!(outcome, agent_memory::Outcome::Written);
    let closed = root.join("worker/2026-10.host-a.jsonl.zst");
    assert!(!root.join("worker/2026-10.host-a.jsonl").exists());
    let text = zstd_decompress(&closed);
    assert_eq!(text.lines().count(), 3);
    assert!(text.contains("late october arrival"));
    let again = archive.append(human(
        "t9",
        "late october arrival",
        "2026-10-30T01:00:00.000Z",
    ));
    assert_eq!(again, agent_memory::Outcome::Duplicate);
}

#[test]
fn rg_searches_the_compressed_month() {
    if Command::new("rg").arg("--version").output().is_err() {
        eprintln!("rg not installed; the zstd round trip is covered above");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("archive");
    seed(&root);
    let now = ts_ms("2026-12-14T00:00:00.000Z") / 1000;
    close_months(&config(&root), "host-a", now).unwrap();
    let out = Command::new("rg")
        .args(["-z", "-c", "needle"])
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(":1"),
        "{out:?}"
    );
    let _ = fs::metadata(&root);
}

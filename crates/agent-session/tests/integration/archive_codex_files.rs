//! The places other than `sessions/` where Codex keeps the rollout of a thread.
//! Codex moves an archived thread to `archived_sessions/`, without date
//! directories, and can compress an old rollout.

use std::fs;
use std::path::PathBuf;

use pretty_assertions::assert_eq;
use serde_json::Value;

use super::archive_commands::{Host, tree};

const ARCHIVED: &str = "home/.codex/archived_sessions";

/// A session with one rollout of five rows.
fn host(role: &str) -> (Host, PathBuf) {
    let host = Host::new();
    host.record("codex-one", "codex", Some(role), "prov-codex-1");
    let rollout = host.codex("prov-codex-1");
    fs::create_dir_all(host.path(ARCHIVED)).unwrap();
    (host, rollout)
}

/// What Codex does when the user archives the thread.
fn archive_thread(host: &Host, rollout: &PathBuf) {
    let name = rollout.file_name().unwrap();
    fs::rename(rollout, host.path(ARCHIVED).join(name)).unwrap();
}

fn counts(report: &Value) -> (u64, u64, u64) {
    let field = |key: &str| report[key].as_u64().unwrap();
    (field("written"), field("skipped"), field("unattributed"))
}

#[test]
fn the_rollout_of_an_archived_thread_is_stored() {
    let (host, rollout) = host("builder");
    archive_thread(&host, &rollout);
    let codex = tree(&host.path("home/.codex"));

    assert_eq!(counts(&host.import(&["--dry-run"])), (5, 0, 0));
    assert_eq!(host.texts(), []);
    assert_eq!(counts(&host.import(&[])), (5, 0, 0));
    assert_eq!(counts(&host.reconcile(&[])), (0, 5, 0));
    let roles: Vec<_> = host.rows().into_iter().map(|(role, _)| role).collect();
    assert_eq!(roles, ["builder"; 5]);
    assert_eq!(tree(&host.path("home/.codex")), codex);
}

#[test]
fn an_archived_thread_follows_the_role_list() {
    let (host, rollout) = host("other");
    archive_thread(&host, &rollout);
    assert_eq!(counts(&host.import(&[])), (0, 0, 0));
    assert_eq!(counts(&host.reconcile(&[])), (0, 0, 0));
    assert_eq!(host.texts(), []);
}

#[test]
fn a_thread_that_is_archived_between_two_runs_adds_no_row() {
    let (host, rollout) = host("builder");
    assert_eq!(counts(&host.reconcile(&["--changed"])), (5, 0, 0));
    archive_thread(&host, &rollout);
    let stored = host.texts();
    assert_eq!(counts(&host.reconcile(&["--changed"])), (0, 5, 0));
    assert_eq!(counts(&host.import(&[])), (0, 5, 0));
    assert_eq!(host.texts(), stored);
}

#[test]
fn compressed_rollouts_are_counted_and_not_read() {
    let (host, rollout) = host("builder");
    let compressed = rollout.with_extension("jsonl.zst");
    fs::write(&compressed, b"not read").unwrap();
    fs::write(rollout.with_file_name("notes.jsonl.zst"), b"other").unwrap();
    fs::rename(&rollout, host.path("rollout")).unwrap();
    let name = "rollout-2026-12-01T08-00-00-prov-codex-2.jsonl.zst";
    fs::write(host.path(ARCHIVED).join(name), b"not read").unwrap();

    let report = host.import(&[]);
    assert_eq!(report["compressed_rollouts"], 2);
    assert_eq!(counts(&report), (0, 0, 0));
    assert_eq!(host.reconcile(&["--changed"])["compressed_rollouts"], 2);

    // Codex can still have the plain file. Its turns are then not missing.
    fs::rename(host.path("rollout"), &rollout).unwrap();
    let report = host.import(&[]);
    assert_eq!(report["compressed_rollouts"], 1);
    assert_eq!(counts(&report), (5, 0, 0));
}

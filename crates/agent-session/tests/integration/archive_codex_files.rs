//! The places other than `sessions/` where Codex keeps the rollout of a thread.
//! Codex moves an archived thread to `archived_sessions/`, without date
//! directories, and can compress an old rollout.

use std::fs;
use std::path::PathBuf;

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::archive_batch::zstd;
use super::archive_commands::{Host, succeeded, tree};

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
fn compressed_rollouts_in_both_roots_keep_the_owner_and_batch() {
    for archived in [false, true] {
        let (host, rollout) = host("builder");
        let bytes = zstd(&["-qc", "--no-check"], &rollout);
        let path = rollout.with_extension("jsonl.zst");
        fs::write(&path, bytes).unwrap();
        fs::remove_file(rollout).unwrap();
        if archived {
            archive_thread(&host, &path);
        }
        let before = tree(&host.path("home/.codex"));
        let dry = host.import(&["--dry-run"]);
        assert_eq!(counts(&dry), (5, 0, 0));
        assert_eq!(dry["compressed_rollouts"], 0);
        assert!(host.rows().is_empty());

        let report = if archived {
            host.reconcile(&["--session", "codex-one"])
        } else {
            host.import(&[])
        };
        assert_eq!(counts(&report), (5, 0, 0));
        let batch = report["batch"].as_str().unwrap();
        for (role, row) in host.rows() {
            assert_eq!(role, "builder");
            assert_eq!(row["session_id"], "codex-one");
            assert_eq!(row["batch"], batch);
        }
        assert_eq!(counts(&host.reconcile(&[])), (0, 5, 0));
        succeeded(&host.run_with(&["remove-batch", batch, "--execute"], &[]));
        assert!(host.rows().is_empty());
        assert_eq!(tree(&host.path("home/.codex")), before);
    }
}

#[test]
fn plain_wins_and_later_compression_does_not_duplicate_rows() {
    let (host, rollout) = host("builder");
    let path = rollout.with_extension("jsonl.zst");
    fs::write(&path, b"unfinished").unwrap();
    let report = host.reconcile(&["--changed"]);
    assert_eq!(counts(&report), (5, 0, 0));
    assert_eq!(report["compressed_rollouts"], 0);
    fs::write(path, zstd(&["-qc"], &rollout)).unwrap();
    assert_eq!(counts(&host.import(&[])), (0, 5, 0));
    fs::remove_file(rollout).unwrap();
    assert_eq!(counts(&host.reconcile(&["--changed"])), (0, 5, 0));
    assert_eq!(host.reconcile(&["--changed"])["unchanged"], 1);
    assert_eq!(host.rows().len(), 5);
}

#[test]
fn compressed_metadata_controls_roles_subagents_and_copied_turns() {
    let (host, rollout) = host("other");
    let original = fs::read_to_string(&rollout).unwrap();
    zstd(&["-q", "--rm"], &rollout);
    assert_eq!(counts(&host.import(&[])), (0, 0, 0));
    host.archived_roles("roles = [\"other\"]");
    let (_, turns) = original.split_once('\n').unwrap();
    let write = |name: &str, payload: Value| {
        let path = rollout.with_file_name(format!("rollout-{name}.jsonl"));
        let header = json!({"type": "session_meta", "payload": payload});
        let turns = turns.replace("codex ", &format!("{name} "));
        fs::write(&path, format!("{header}\n{turns}")).unwrap();
        zstd(&["-q", "--rm"], &path);
    };
    write("unknown", json!({"id":"unknown"}));
    write("child", json!({"id":"child", "source":{"subagent":{}}}));
    host.record("copy", "codex", Some("other"), "fork");
    write("fork", json!({"id":"fork", "forked_from_id":"parent"}));
    let report = host.reconcile(&[]);
    assert_eq!(report["unowned"], 5);
    assert_eq!(counts(&report), (5, 0, 2));
}

#[test]
fn broken_streams_discard_valid_prefixes_and_do_not_block_other_files() {
    let (host, rollout) = host("builder");
    let prefix = zstd(&["-qc"], &rollout);
    let padding = host.path("padding");
    fs::write(&padding, format!("{{}}{:>65533}\n", "").repeat(16)).unwrap();
    let frame = zstd(&["-qc"], &padding);
    fs::write(&padding, b"invalid JSON\n").unwrap();
    fs::remove_file(&rollout).unwrap();
    for (name, tail) in [
        ("truncated", frame[..frame.len() - 1].to_vec()),
        ("corrupt", b"invalid frame".to_vec()),
        ("malformed", zstd(&["-qc"], &padding)),
        ("oversized", frame.repeat(256)),
    ] {
        let path = rollout.with_file_name(format!("rollout-{name}.jsonl.zst"));
        fs::write(path, [prefix.as_slice(), &tail].concat()).unwrap();
    }
    fs::write(
        host.path(ARCHIVED).join("rollout-broken.jsonl.zst"),
        b"not zstd",
    )
    .unwrap();
    fs::write(rollout.with_file_name("notes.jsonl.zst"), b"other").unwrap();
    host.record("healthy", "claude", Some("builder"), "healthy");
    host.transcript("healthy", &[("ask", "QUESTION"), ("say", "ANSWER")]);
    let dry = host.import(&["--dry-run"]);
    assert_eq!(counts(&dry), (2, 0, 0));
    let report = host.reconcile(&["--changed"]);
    assert_eq!(counts(&report), (2, 0, 0));
    for result in [dry, report, host.reconcile(&["--changed"])] {
        assert_eq!(result["compressed_rollouts"], 5);
        assert_eq!(
            result["compressed_rollout_errors"],
            json!({"truncated": 1, "corrupt": 3, "oversized": 1})
        );
    }
    assert_eq!(host.rows().len(), 2);
}

//! Append-only writer behavior (acceptance 7 to 10).

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use agent_memory::read::{read_file, select_records};
use agent_memory::row::{Cls, Speaker};
use agent_memory::{Archive, Outcome};
use pretty_assertions::assert_eq;

use common::{all_on, config, final_row, human, row, rows_in};

const T: &str = "2026-12-14T03:04:05.678Z";

#[test]
fn rows_land_in_role_month_host_files_with_private_modes_and_utc_months() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("archive");
    let archive = Archive::new(config(&root));
    archive.append(human("t1", "late december", "2026-12-31T23:59:59.999Z"));
    archive.append(human("t2", "early january", "2027-01-01T00:00:00.000Z"));
    let december = root.join("worker/2026-12.host-a.jsonl");
    let january = root.join("worker/2027-01.host-a.jsonl");
    assert_eq!(fs::read_to_string(&december).unwrap().lines().count(), 1);
    assert_eq!(fs::read_to_string(&january).unwrap().lines().count(), 1);
    let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&december), 0o600);
    assert_eq!(mode(&root), 0o700);
    assert_eq!(mode(&root.join("worker")), 0o700);
}

#[test]
fn a_role_that_is_a_path_traversal_is_written_under_unassigned() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("archive");
    let archive = Archive::new(config(&root));
    let mut hostile = human("t1", "hello", T);
    hostile.role = "../escape".into();
    assert_eq!(archive.append(hostile), Outcome::Written);
    assert!(root.join("_unassigned/2026-12.host-a.jsonl").exists());
    assert!(!dir.path().join("escape").exists());
}

#[test]
fn concurrent_processes_lose_no_rows() {
    if let Ok(dir) = std::env::var("AM_CHILD_DIR") {
        let worker = std::env::var("AM_CHILD_ID").unwrap();
        let archive = Archive::new(config(std::path::Path::new(&dir)));
        for n in 0..5 {
            let outcome = archive.append(human(
                &format!("turn-{worker}-{n}"),
                &format!("row {worker} {n}"),
                T,
            ));
            assert_eq!(outcome, Outcome::Written);
        }
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("archive");
    let exe = std::env::current_exe().unwrap();
    let children: Vec<_> = (0..8)
        .map(|worker| {
            Command::new(&exe)
                .args([
                    "--exact",
                    "concurrent_processes_lose_no_rows",
                    "--nocapture",
                ])
                .env("AM_CHILD_DIR", &root)
                .env("AM_CHILD_ID", worker.to_string())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    let file = read_file(&root.join("worker/2026-12.host-a.jsonl")).unwrap();
    assert_eq!(file.rows.len(), 40);
    assert_eq!(file.corrupt, 0);
    let ids: std::collections::BTreeSet<String> = file
        .rows
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids.len(), 40);
}

#[test]
fn a_partial_last_line_is_repaired_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("archive");
    let archive = Archive::new(config(&root));
    archive.append(human("t1", "first", T));
    let path = root.join("worker/2026-12.host-a.jsonl");
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{\"v\":1,\"id\":\"cut");
    fs::write(&path, bytes).unwrap();
    assert_eq!(archive.append(human("t2", "second", T)), Outcome::Written);
    let file = read_file(&path).unwrap();
    assert_eq!(file.rows.len(), 2);
    assert_eq!(file.corrupt, 0);
    assert!(fs::read(&path).unwrap().ends_with(b"\n"));
}

/// Make the archive directories and the files in them read-only or writable.
fn set_access(root: &std::path::Path, dir_mode: u32, file_mode: u32) {
    let role = root.join("worker");
    for entry in fs::read_dir(&role).unwrap().flatten() {
        fs::set_permissions(entry.path(), fs::Permissions::from_mode(file_mode)).unwrap();
    }
    fs::set_permissions(&role, fs::Permissions::from_mode(dir_mode)).unwrap();
    fs::set_permissions(root, fs::Permissions::from_mode(dir_mode)).unwrap();
}

#[test]
fn an_unwritable_archive_spools_and_the_next_write_drains_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("archive");
    let archive = Archive::new(config(&root));
    assert_eq!(archive.append(human("t0", "seed", T)), Outcome::Written);
    set_access(&root, 0o500, 0o400);
    let outcome = archive.append(human("t1", "while locked out", T));
    assert_eq!(outcome, Outcome::Spooled);
    let spool = dir.path().join("archive.spool");
    assert_eq!(fs::read_dir(&spool).unwrap().count(), 1);

    set_access(&root, 0o700, 0o600);
    assert_eq!(archive.append(human("t2", "after", T)), Outcome::Written);
    let rows = rows_in(&root);
    assert_eq!(rows.len(), 3);
    assert_eq!(fs::read_dir(&spool).unwrap().count(), 0);
    assert_eq!(archive.drain_spool(), 0);
    assert_eq!(rows_in(&root).len(), 3);
}

#[test]
fn each_switch_off_silences_only_its_source_and_writes_no_spool() {
    type Make = fn() -> agent_memory::Row;
    let sources: [(&str, Make); 5] = [
        ("user", || human("t1", "prompt", T)),
        ("final", || final_row("t1", "answer", T)),
        ("mail_in", || {
            row(Cls::Peer, Speaker::User, "mail-1", "inbound", T)
        }),
        ("mail_out", || {
            row(Cls::Peer, Speaker::Agent, "mail-2", "outbound", T)
        }),
        ("notice", || {
            row(Cls::Notice, Speaker::User, "notice-1", "a notice", T)
        }),
    ];
    for (off, _) in &sources {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("archive");
        let mut config = all_on(&root);
        match *off {
            "user" => config.user = false,
            "final" => config.final_answer = false,
            "mail_in" => config.mail_in = false,
            "mail_out" => config.mail_out = false,
            _ => config.notice = false,
        }
        let archive = Archive::new(config);
        for (name, make) in &sources {
            let outcome = archive.append(make());
            if name == off {
                assert_eq!(outcome, Outcome::Disabled, "{name} is off");
            } else {
                assert_eq!(outcome, Outcome::Written, "{name} stays on");
            }
        }
        assert_eq!(rows_in(&root).len(), 4, "switch {off}");
        assert!(!dir.path().join("archive.spool").exists());
    }
}

#[test]
fn the_same_row_is_written_once_and_a_later_final_supersedes_an_earlier_one() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("archive");
    let archive = Archive::new(config(&root));
    assert_eq!(archive.append(human("t1", "hello", T)), Outcome::Written);
    assert_eq!(archive.append(human("t1", "hello", T)), Outcome::Duplicate);

    let mut empty = final_row("t1", "", "2026-12-14T03:10:00.000Z");
    empty.stop_reason = Some("cancelled".into());
    assert_eq!(archive.append(empty), Outcome::Written);
    let later = final_row("t1", "the real answer", "2026-12-14T03:10:04.000Z");
    assert_eq!(archive.append(later.clone()), Outcome::Written);
    assert_eq!(archive.append(later), Outcome::Duplicate);

    let picked = select_records(rows_in(&root));
    let answer = picked.iter().find(|r| r["cls"] == "final").unwrap();
    assert_eq!(answer["text"], "the real answer");
    assert_eq!(picked.len(), 2);
}

#[test]
fn text_over_one_mebibyte_is_cut_on_a_character_boundary_and_flagged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("archive");
    let archive = Archive::new(config(&root));
    let text = "é".repeat(600_000);
    assert_eq!(archive.append(human("t1", &text, T)), Outcome::Written);
    let rows = rows_in(&root);
    let stored = rows[0]["text"].as_str().unwrap();
    assert!(stored.len() <= 1_048_576 && !stored.is_empty());
    assert_eq!(rows[0]["truncated"], true);
}

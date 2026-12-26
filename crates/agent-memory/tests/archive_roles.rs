//! Only sessions whose role is on the configured list reach the archive.

use std::fs;
use std::path::Path;

use agent_memory::{Archive, ArchiveConfig, Outcome, Row, SessionContext, capture};
use pretty_assertions::assert_eq;
use serde_json::json;

const LISTED: &str = "[archive]\nroles = [\"role-a\", \"role-c\"]";

fn archive(dir: &Path, file: Option<&str>) -> Archive {
    Archive::new(ArchiveConfig::resolve(&|_| None, file, dir.join("archive")))
}

fn prompt(role: Option<&str>, turn: &str) -> Row {
    let ctx = SessionContext {
        role: role.map(str::to_owned),
        host: "example".into(),
        session_id: "session".into(),
        ..Default::default()
    };
    let payload = json!({"prompt_id": turn, "prompt": "prompt"});
    let mut rows = capture::claude_hook(&ctx, "UserPromptSubmit", &payload, 0);
    rows.pop().unwrap()
}

fn entries(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().count()
}

#[test]
fn only_a_role_on_the_list_is_stored() {
    let stored = |file: Option<&str>, role: Option<&str>| {
        let tmp = tempfile::tempdir().unwrap();
        let outcome = archive(tmp.path(), file).append(prompt(role, "turn"));
        assert_eq!(outcome == Outcome::Disabled, entries(tmp.path()) == 0);
        outcome == Outcome::Written
    };
    assert!(stored(Some(LISTED), Some("role-a")));
    assert!(stored(Some(LISTED), Some("role-c")));
    for role in [Some("role-b"), Some("role"), Some("ROLE-A"), Some(""), None] {
        assert!(!stored(Some(LISTED), role), "{role:?}");
    }
    for file in [
        None,
        Some("[archive]"),
        Some("[archive]\nroles = []"),
        Some("[archive]\nroles = \"role-a\""),
        Some("[archive]\nroles = [\"role-a\""),
        // The directory of a session without a role is not a role.
        Some("[archive]\nroles = [\"_unassigned\", \"\"]"),
    ] {
        for role in [Some("role-a"), None] {
            assert!(!stored(file, role), "{file:?} {role:?}");
        }
    }
}

/// Such a role has no directory of its own, whatever the list says.
#[test]
fn a_role_that_cannot_name_a_directory_is_never_on_the_list() {
    let tmp = tempfile::tempdir().unwrap();
    let list = |name: &str| (name == "AGENT_SESSION_ARCHIVE_ROLES").then(|| "role-a,,../x".into());
    let config = ArchiveConfig::resolve(&list, None, tmp.path().join("archive"));
    let archive = Archive::new(config);
    for role in [Some(""), Some("../x"), Some("_unassigned"), None] {
        assert_eq!(
            archive.append(prompt(role, "turn")),
            Outcome::Disabled,
            "{role:?}"
        );
    }
    assert_eq!(entries(tmp.path()), 0);
}

#[test]
fn a_role_that_is_not_on_the_list_leaves_no_spool_row() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("archive"), "").unwrap();
    let archive = archive(tmp.path(), Some(LISTED));
    assert_eq!(
        archive.append(prompt(Some("role-b"), "one")),
        Outcome::Disabled
    );
    assert_eq!(entries(tmp.path()), 1);
    assert_eq!(
        archive.append(prompt(Some("role-a"), "two")),
        Outcome::Spooled
    );
    assert_eq!(entries(&tmp.path().join("archive.spool")), 1);
}

#[test]
fn the_environment_replaces_the_list_of_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let env = |name: &str| (name == "AGENT_SESSION_ARCHIVE_ROLES").then(|| "role-b, role-d".into());
    let config = ArchiveConfig::resolve(&env, Some(LISTED), tmp.path().join("archive"));
    let enabled = |role| config.enabled(&prompt(Some(role), "turn"));
    assert_eq!(
        ["role-a", "role-b", "role-c", "role-d"].map(enabled),
        [false, true, false, true]
    );
}

#[test]
fn a_role_that_leaves_the_list_keeps_its_rows_and_adds_none() {
    let tmp = tempfile::tempdir().unwrap();
    let before = archive(tmp.path(), Some(LISTED));
    assert_eq!(
        before.append(prompt(Some("role-a"), "one")),
        Outcome::Written
    );
    let month = tmp.path().join("archive/role-a/1970-01.example.jsonl");
    let stored = fs::read(&month).unwrap();
    // A row that waits in the spool since the role was on the list.
    let spool = tmp.path().join("archive.spool");
    fs::create_dir_all(&spool).unwrap();
    let row = prompt(Some("role-a"), "two");
    let waiting = spool.join(format!("{}.json", row.id));
    fs::write(&waiting, serde_json::to_vec(&row).unwrap()).unwrap();

    let after = archive(tmp.path(), Some("[archive]\nroles = [\"role-c\"]"));
    assert_eq!(
        after.append(prompt(Some("role-a"), "three")),
        Outcome::Disabled
    );
    assert_eq!(after.drain_spool(), 0);
    let mut failures = Vec::new();
    let drained = after.drain_whole_spool(&mut failures);
    assert_eq!((drained.drained, drained.kept), (0, 1));
    assert_eq!(failures, Vec::<String>::new());
    assert!(waiting.exists());
    assert_eq!(fs::read(&month).unwrap(), stored);
}

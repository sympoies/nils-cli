//! `lineage migrate` converts v1 lineage records to v2 from the
//! `tests/fixtures/lineage-migrate` state, which holds one record per v1 shape.

use std::collections::BTreeMap;

use super::*;
use pretty_assertions::assert_eq;

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lineage-migrate")
}

/// Copy the fixture state into a private state directory.
fn migrate_state(fixture: &Fixture) {
    let source = fixture_dir().join("state/sessions");
    let sessions = Path::new(&fixture.state).join("sessions");
    for dir in [Path::new(&fixture.state), sessions.as_path()] {
        fs::create_dir_all(dir).expect("state dir");
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).expect("state mode");
    }
    for entry in fs::read_dir(&source).expect("fixture sessions") {
        let entry = entry.expect("fixture entry");
        let target = sessions.join(entry.file_name());
        fs::create_dir_all(&target).expect("session dir");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).expect("session mode");
        fs::copy(
            entry.path().join("session.json"),
            target.join("session.json"),
        )
        .expect("copy record");
    }
}

/// Every file under the state directory, by relative path.
fn state_files(fixture: &Fixture) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(root, &path, files);
            } else {
                let relative = path.strip_prefix(root).expect("relative").to_path_buf();
                files.insert(relative, fs::read(&path).expect("read file"));
            }
        }
    }
    let root = Path::new(&fixture.state);
    let mut files = BTreeMap::new();
    walk(root, root, &mut files);
    files
}

#[test]
fn lineage_migrate_dry_run_matches_the_fixture_and_writes_nothing() {
    let fixture = Fixture::new();
    migrate_state(&fixture);
    let before = state_files(&fixture);

    let output = fixture.operator(&["lineage", "migrate", "--dry-run"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let expected: Value = serde_json::from_slice(
        &fs::read(fixture_dir().join("expected-dry-run.json")).expect("expected output"),
    )
    .expect("expected json");
    assert_eq!(output.stdout_json()["data"], expected);
    assert_eq!(state_files(&fixture), before);
}

#[test]
fn lineage_migrate_backs_up_then_writes_and_a_second_run_changes_nothing() {
    let fixture = Fixture::new();
    migrate_state(&fixture);
    let before = state_files(&fixture);
    let record_path = |id: &str| PathBuf::from(format!("sessions/{id}/session.json"));

    let output = fixture.operator(&["lineage", "migrate"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let data = output.stdout_json()["data"].clone();
    assert_eq!(data["dry_run"], false);
    let migrated: Vec<&str> = data["migrated"]
        .as_array()
        .expect("migrated")
        .iter()
        .map(|entry| entry["session_id"].as_str().expect("id"))
        .collect();
    assert_eq!(migrated.len(), 6, "{data}");

    // Every changed file was copied, byte for byte, before it was rewritten.
    let backup = PathBuf::from(data["backup_dir"].as_str().expect("backup dir"));
    assert_eq!(
        fs::metadata(&backup)
            .expect("backup dir")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    for id in &migrated {
        assert_eq!(
            fs::read(backup.join(record_path(id))).expect("backup copy"),
            before[&record_path(id)],
            "{id}"
        );
    }
    let after = state_files(&fixture);
    for id in ["mig-legacy", "mig-legacy-adopted"] {
        assert_eq!(after[&record_path(id)], before[&record_path(id)], "{id}");
    }

    // The adopted child's steward is now its parent; its opener is the
    // session that started it.
    let adopted = fixture.record("mig-adopted");
    let reference = |id: &str| {
        json!({"machine": "fixture-host", "session_id": id,
            "session_created_at": "2030-01-01T00:00:00Z", "session_incarnation": format!("launch-{id}")})
    };
    assert_eq!(
        adopted["lineage"]["schema_version"],
        "agent-session.session-lineage.v2"
    );
    assert_eq!(adopted["lineage"]["parent"], reference("mig-steward"));
    assert_eq!(adopted["lineage"]["opener"], reference("mig-root"));
    assert_eq!(adopted["lineage"]["parent_revision"], 2);
    for key in ["root", "depth"] {
        assert!(adopted["lineage"].get(key).is_none(), "{key}");
    }
    assert!(adopted.get("lineage_adoption").is_none());
    // The converted records load again.
    let output = fixture.operator(&["list"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());

    let output = fixture.operator(&["lineage", "migrate"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let again = output.stdout_json()["data"].clone();
    assert_eq!(again["migrated"], json!([]));
    assert_eq!(again["backup_dir"], Value::Null);
    assert_eq!(state_files(&fixture), after);
}

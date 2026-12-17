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

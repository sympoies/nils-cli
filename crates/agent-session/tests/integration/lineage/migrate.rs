//! `lineage migrate` converts v1 lineage records to v2 from the
//! `tests/fixtures/lineage-migrate` state, which holds one record per v1 shape.

use std::collections::BTreeMap;

use super::*;
use pretty_assertions::{assert_eq, assert_ne};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lineage-migrate")
}

/// Copy the fixture state into a private state directory. The closed ledger
/// entry is stamped as closed now, so ledger retention keeps it.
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
    let board = Path::new(&fixture.state).join("board");
    fs::create_dir_all(&board).expect("board dir");
    fs::set_permissions(&board, fs::Permissions::from_mode(0o700)).expect("board mode");
    let mut ledger: Value = serde_json::from_slice(
        &fs::read(fixture_dir().join("state/board/closed-ledger.json")).expect("fixture ledger"),
    )
    .expect("ledger json");
    ledger["entries"][0]["record"]["closed_at"] = json!(jiff::Timestamp::now().to_string());
    let path = board.join("closed-ledger.json");
    fs::write(&path, serde_json::to_vec(&ledger).expect("ledger")).expect("write ledger");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("ledger mode");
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
    assert_eq!(migrated.len(), 7, "{data}");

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
    for id in ["mig-prelineage", "mig-prelineage-adopted"] {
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
    // A v1 child of a session that was already v2 joins the same tree.
    assert_eq!(
        fixture.record("mig-current-child")["lineage"]["parent"],
        reference("mig-current")
    );
    // The closed record keeps its adopting steward as its parent.
    let ledger_path = PathBuf::from("board/closed-ledger.json");
    assert_eq!(data["closed_ledger_migrated"], 1);
    assert_eq!(
        fs::read(backup.join(&ledger_path)).expect("ledger backup"),
        before[&ledger_path]
    );
    let ledger: Value = serde_json::from_slice(&after[&ledger_path]).expect("ledger json");
    let closed = &ledger["entries"][0]["record"]["lineage"];
    let bare = |id: &str| json!({"machine": "fixture-host", "session_id": id, "session_created_at": "2030-01-01T00:00:00Z"});
    assert_eq!(closed["parent"], bare("mig-steward"));
    assert_eq!(closed["opener"], bare("mig-root"));
    for key in ["effective_parent", "root", "depth"] {
        assert!(closed.get(key).is_none(), "{key}");
    }
    // The converted records load again.
    let output = fixture.operator(&["list"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());

    let output = fixture.operator(&["lineage", "migrate"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let again = output.stdout_json()["data"].clone();
    assert_eq!(again["migrated"], json!([]));
    assert_eq!(again["closed_ledger_migrated"], 0);
    assert_eq!(again["backup_dir"], Value::Null);
    assert_eq!(state_files(&fixture), after);
}

#[test]
fn lineage_migrate_stops_before_any_write_when_the_backup_fails() {
    let fixture = Fixture::new();
    migrate_state(&fixture);
    // A file where the backup directory belongs makes every backup fail.
    fs::write(
        Path::new(&fixture.state).join("lineage-migrate-backup"),
        b"blocker",
    )
    .expect("blocker");
    let before = state_files(&fixture);

    let output = fixture.operator(&["lineage", "migrate"]);
    assert_ne!(output.code, 0, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "lineage-migrate-backup-failed");
    assert_eq!(state_files(&fixture), before);
}

#[test]
fn lineage_migrate_converts_a_closed_ledger_left_behind_by_an_earlier_run() {
    let fixture = Fixture::new();
    migrate_state(&fixture);
    let ledger_path = Path::new(&fixture.state).join("board/closed-ledger.json");
    let v1_ledger = fs::read(&ledger_path).expect("ledger");
    let output = fixture.operator(&["lineage", "migrate"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());

    // Every record is v2; only the closed ledger is v1 again.
    fs::write(&ledger_path, &v1_ledger).expect("restore v1 ledger");
    let output = fixture.operator(&["lineage", "migrate"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let data = output.stdout_json()["data"].clone();
    assert_eq!(data["migrated"], json!([]));
    assert_eq!(data["closed_ledger_migrated"], 1);
    let backup = PathBuf::from(data["backup_dir"].as_str().expect("backup dir"));
    assert_eq!(
        fs::read(backup.join("board/closed-ledger.json")).expect("ledger backup"),
        v1_ledger
    );
    assert!(!backup.join("sessions").exists());
}

#[test]
fn lineage_migrate_fails_while_a_record_still_does_not_load() {
    let fixture = Fixture::new();
    migrate_state(&fixture);
    let path = Path::new(&fixture.state).join("sessions/mig-child/session.json");
    let mut record: Value =
        serde_json::from_slice(&fs::read(&path).expect("record")).expect("json");
    record["lineage"]["schema_version"] = json!("agent-session.session-lineage.v0");
    fs::write(&path, serde_json::to_vec_pretty(&record).expect("json")).expect("record");

    for args in [
        vec!["lineage", "migrate", "--dry-run"],
        vec!["lineage", "migrate"],
    ] {
        let output = fixture.operator(&args);
        assert_eq!(output.code, 65, "{args:?}: stdout={}", output.stdout_text());
        assert_eq!(error_code(&output), "lineage-migrate-incomplete");
        assert_eq!(
            output.stdout_json()["error"]["details"]["skipped"],
            json!([
                {"session_id": "mig-child", "reason": "unknown-lineage-schema"},
                {"session_id": "mig-prelineage-adopted", "reason": "adoption-without-lineage"},
            ])
        );
    }
    // The run still converted every record it could.
    assert_eq!(
        fixture.record("mig-root")["lineage"]["schema_version"],
        "agent-session.session-lineage.v2"
    );
}

#[test]
fn lineage_migrate_refuses_live_conversions_before_any_writes() {
    let fixture = Fixture::new();
    migrate_state(&fixture);
    for id in ["mig-root", "mig-child", "mig-current"] {
        let dir = Path::new(&fixture.state).join("sessions").join(id);
        let mut record = fixture.record(id);
        record["runtime"] = json!({
            "kind": "tmux", "tmux_session": format!("agent-{id}"), "generation": 1,
            "started_at": "2030-01-01T00:00:00Z", "launch_id": format!("launch-{id}")
        });
        fs::write(dir.join("session.json"), record.to_string()).expect("record");
        fs::create_dir(dir.join("coordination")).expect("coordination");
        let beat = dir.join("coordination/heartbeat");
        fs::write(
            &beat,
            format!("launch-{id}:{}", jiff::Timestamp::now().as_second()),
        )
        .expect("heartbeat");
        fs::set_permissions(beat, fs::Permissions::from_mode(0o600)).expect("private beat");
    }
    let before = state_files(&fixture);
    for args in [
        &["lineage", "migrate"][..],
        &["lineage", "migrate", "--dry-run"],
    ] {
        let output = fixture.operator(args);
        assert_ne!(output.code, 0, "live sessions must block migration");
        assert_eq!(error_code(&output), "lineage-migrate-live-sessions");
        let result = output.stdout_json();
        assert_eq!(
            result["error"]["details"]["live_sessions"],
            json!(["mig-child", "mig-root"])
        );
        let message = result["error"]["message"].as_str().expect("error message");
        assert!(message.contains("mig-child, mig-root"), "{message}");
        assert_eq!(state_files(&fixture), before);
    }
}

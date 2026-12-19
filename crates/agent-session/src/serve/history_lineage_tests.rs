//! History resume keeps the archived session's parent, opener and role.

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::CliContext;

fn reference(id: &str) -> Value {
    json!({"machine": "fixture-host", "session_id": id, "session_created_at": "2030-01-01T00:00:00Z"})
}

#[test]
fn an_archive_keeps_the_parent_opener_and_role() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = CliContext {
        state_dir: tmp.path().join("state"),
        host: None,
    };
    let record: crate::SessionRecord = serde_json::from_value(json!({
        "schema_version": "agent-session.session.v1", "id": "archived-child", "agent": "codex",
        "mode": "interactive", "title": null, "cwd": "/w", "tmux_session": "agent-archived-child",
        "prompt_file": null, "log_file": null,
        "created_at": "2030-01-01T00:00:00Z", "updated_at": "2030-01-01T00:00:00Z",
        "role": "reviewer",
        "provider_resume": {"provider": "codex", "session_id": "00000000-0000-4000-8000-000000000042",
            "captured_at": "2030-01-01T00:00:00Z", "capture_method": "fixture", "resume_args": []},
        "lineage": {
            "schema_version": crate::lineage::LINEAGE_SCHEMA, "machine": "fixture-host",
            "opener": reference("opener"), "parent": reference("steward"), "parent_revision": 2,
            "starter": {"kind": "session", "via": "cli"}
        }
    }))
    .unwrap();
    std::fs::create_dir_all(crate::session_dir(&context, &record.id)).unwrap();

    let archive = crate::prepare_session_archive(&context, &record)
        .unwrap()
        .commit();
    let archived = serde_json::to_value(&archive).unwrap();
    assert_eq!(
        archived["lineage"],
        json!({"opener": reference("opener"), "parent": reference("steward")})
    );
    assert_eq!(archived["role"], "reviewer");

    // The resumed session keeps them.
    let restored = archive.hierarchy.restore("resume-host").unwrap();
    assert_eq!(restored.role.as_deref(), Some("reviewer"));
    let lineage = serde_json::to_value(restored.seed.finalize()).unwrap();
    assert_eq!(lineage["parent"], reference("steward"));
    assert_eq!(lineage["opener"], reference("opener"));
    assert_eq!(lineage["machine"], "resume-host");

    // A coordinator still never has a parent.
    let mut coordinator = record.clone();
    coordinator.role = Some("coordinator".into());
    let error = crate::lineage::ArchivedLineage::of(&coordinator)
        .restore("resume-host")
        .unwrap_err()
        .into_inner();
    assert_eq!(error.code, "role-requires-root");
}

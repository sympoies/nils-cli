//! `archive import` for a session that switched back to an earlier conversation.

use std::fs;

use pretty_assertions::assert_eq;
use serde_json::json;

use super::archive_commands::{Host, succeeded};

#[test]
fn a_conversation_whose_links_were_dropped_still_belongs_to_its_session() {
    let host = Host::new();
    // The record after the conversations A, B and C, and back to B.
    let mut record = host.record("codex-one", "codex", Some("builder"), "conversation-b");
    record["provider_continuity"] = json!({
        "schema_version": "agent-session.provider-continuity.v1", "provider": "codex",
        "links": [{"kind": "clear", "from_incarnation": "codex-one-launch",
            "to_incarnation": "codex-one-launch", "from_conversation": "conversation-c",
            "to_conversation": "conversation-b", "at_epoch": 1_796_000_000}],
    });
    record["provider_continuity_dropped"] = json!(["prov-codex-1"]);
    let path = host.path("state/sessions/codex-one/session.json");
    fs::write(path, record.to_string()).unwrap();
    host.codex("prov-codex-1");

    let args = ["import", "--since", "2026-12-01"];
    let report = succeeded(&host.run_with(&args, &[]));

    assert_eq!(report["unowned_transcripts"], 0);
    let rows = host.rows();
    assert!(!rows.is_empty());
    assert!(
        rows.iter()
            .all(|(role, row)| role == "builder" && row["session_id"] == "codex-one")
    );
}

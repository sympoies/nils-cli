use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

#[path = "attempt_late_tests.rs"]
mod late_evidence;

#[test]
fn recovery_deadline_uses_terminal_budget_without_elapsed_waits() {
    let record: SessionRecord = serde_json::from_value(json!({
        "schema_version": "agent-session.session.v1", "id": "guarded",
        "agent": "codex", "mode": "interactive", "cwd": "/workspace",
        "tmux_session": "guarded", "created_at": "2000-01-01T00:00:00Z",
        "updated_at": "2000-01-01T00:00:00Z",
        "runtime": {"kind": "codex_app_server", "tmux_session": "guarded", "generation": 1,
            "launch_id": "runtime", "started_at": "2000-01-01T00:00:00Z",
            "codex_app_server_protocol": "v2", "codex_app_server_socket": "/socket",
            "codex_app_server_proxy": "/proxy", "codex_app_server_thread_handoff": "/handoff",
            "codex_app_server_thread_attached": "/attached"}
    }))
    .unwrap();
    assert_eq!(
        super::super::guarded_hold_budget(&record, false),
        crate::send_submit::HOLD_BUDGET
    );
    let start = Instant::now();
    assert_eq!(
        recovery_deadline(&record, start) - start,
        Duration::from_secs(15)
    );
}

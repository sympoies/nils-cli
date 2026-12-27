use super::*;
use serde_json::json;

const WINDOW: i64 = 120;

fn receipt(state: &str, started_at_epoch: i64) -> recovery::Receipt {
    serde_json::from_value(json!({
        "schema_version": "agent-session.auth-recovery.v1",
        "operation_id": "op",
        "state": state,
        "started_at_epoch": started_at_epoch,
        "deadline_epoch": started_at_epoch + WINDOW,
        "polls": 0,
        "last_reason": null,
        "provider_session_id": "p",
        "baseline": null,
        "replacement": null,
        "new_runtime_incarnation": null,
        "new_runtime_generation": null,
        "reread": "unsupported",
        "unknown_in_flight_effects": [],
        "unknown_operation_count": 0,
        "untracked_effects": "none",
        "replayed": false,
    }))
    .unwrap()
}

#[test]
fn a_recent_active_recovery_blocks_a_recheck() {
    assert!(recovery_blocks_recheck(
        &receipt("deferred_until_idle", 1_000),
        1_000 + WINDOW - 1
    ));
}

#[test]
fn a_deferred_recovery_past_its_deadline_no_longer_blocks_a_recheck() {
    assert!(!recovery_blocks_recheck(
        &receipt("deferred_until_idle", 1_000),
        1_000 + WINDOW
    ));
}

#[test]
fn a_settled_recovery_never_blocks_a_recheck() {
    assert!(!recovery_blocks_recheck(&receipt("blocked", 1_000), 1_000));
}

#[test]
fn only_a_deferred_recovery_expires_every_other_active_state_keeps_blocking() {
    for state in [
        "waiting_generation",
        "verifying",
        "stopping",
        "stopped",
        "resuming",
        "awaiting_ready",
    ] {
        assert!(
            recovery_blocks_recheck(&receipt(state, 1_000), 1_000 + 10 * WINDOW),
            "{state} must keep blocking"
        );
    }
}

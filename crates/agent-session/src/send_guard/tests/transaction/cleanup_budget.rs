//! The wrapped-header notice cleanup with an already-expired budget, driven
//! directly against the real cleanup path.
//!
//! The subprocess form of this scenario asserted a wall-clock elapsed floor
//! and flaked under host load: one slow tmux call can trip the per-call
//! observation timeout, cleanup aborts early, and the run finishes below the
//! floor even though the paste is still preserved. Driving `clear_pasted_until`
//! with an already-expired deadline pins the budget-expiry receipt
//! deterministically: the production cleanup path refuses before issuing any
//! key, at any host load. The sibling integration test keeps the slow
//! end-to-end coverage.
use super::*;

use crate::SessionRecord;
use crate::send_guard::{Admission, GuardArgs};
use pretty_assertions::assert_eq;
use std::time::Instant;

/// The wrapped notice the cleanup must preserve, mirroring the `hard_break =
/// false` case of `wrapped_notice_fixture` in `tests/guarded_send/codex_notice.rs`.
const WRAPPED_NOTICE: &str = concat!(
    "<!-- agent-notice:v1 kind=schedule.tick source=scheduler id=Example-1 -->",
    "\n\nSynthetic first line.\nSynthetic second line."
);
const NOTICE_BODY: &str = "Synthetic first line.\nSynthetic second line.";

#[test]
fn codex_notice_cleanup_with_expired_budget_preserves_paste() {
    let fixture = Fixture::new("codex");
    fs::write(fixture.root().join("notice-mode"), "").unwrap();
    // Seed the pasted wrapped notice and the captured Codex layout the notice
    // proof reads, exactly as the guarded send would leave them, so the
    // mutation check drives the real cleanup path.
    fs::write(fixture.root().join("notice-body"), NOTICE_BODY).unwrap();
    fs::write(fixture.root().join("composer"), WRAPPED_NOTICE).unwrap();
    let pane = format!(
        "{}› <!-- agent-notice:v1 kind=schedule.tick source=scheduler\n  id=Example-1 -->\n \n  Synthetic first line.\n  Synthetic second line.\n \n  status\n",
        "\n".repeat(9)
    );
    let snapshot = json!({
        "input": WRAPPED_NOTICE, "pane": pane, "start": [2, 9], "prefix_end": [24, 13],
        "cursor_positions": {
            "0": [2, 9], "56": [58, 9], "73": [18, 10],
            "74": [2, 11], "75": [2, 12], "96": [23, 12],
            "97": [2, 13], "119": [24, 13]
        }
    });
    fs::write(
        fixture.root().join("captured-layout"),
        serde_json::to_vec(&snapshot).unwrap(),
    )
    .unwrap();

    let context = crate::CliContext {
        state_dir: fixture.root().join("state"),
        host: None,
    };
    let record: SessionRecord = crate::load_session_record(&context, "guarded").unwrap();
    let args = GuardArgs {
        notice_envelope: true,
        ..GuardArgs::default()
    };
    let tmux = fixture.root().join("tmux");
    let admission = Admission {
        stopped_idle: &Default::default(),
        context: &context,
        record: &record,
        args: &args,
        tmux_bin: &tmux,
        verify_composer: true,
        deadline: Instant::now() + Duration::from_secs(60),
    };
    // The cleanup budget expired mid-cleanup: the deadline is already in the
    // past, so the production path must refuse before issuing any key.
    let expired = Admission {
        deadline: Instant::now() - Duration::from_secs(1),
        ..admission
    };
    let receipt = expired.clear_pasted_until(
        WRAPPED_NOTICE,
        true,
        Instant::now() - Duration::from_secs(1),
        &mut false,
    );
    assert_eq!(receipt, (None, false));

    let refusal = crate::CliError::runtime("send-session-not-idle", "session is working", None);
    let error = expired.report_cleared_input(refusal, WRAPPED_NOTICE, true, receipt);
    let details = error.details().expect("refusal carries paste details");
    assert_eq!(details["cleared"], false);
    assert_eq!(details["pasted"], true);
    assert_eq!(details["remaining_input"], "unobservable");
    assert_eq!(
        fs::read_to_string(fixture.root().join("composer")).unwrap(),
        WRAPPED_NOTICE
    );
    assert!(!fixture.root().join("submissions").exists());
    assert!(fixture.calls().iter().all(|call| {
        call[0] != "send-keys"
            || call
                .last()
                .is_none_or(|key| !matches!(key.as_str(), "BSpace" | "DC" | "Enter"))
    }));
}

/// A pane that answers in time but that this cleanup cannot handle is final.
/// Reading it again would only delay the placeholder cleanup that follows.
#[test]
fn claude_cleanup_reads_a_pane_it_cannot_handle_once() {
    for (pasted, composer, collapsed) in [
        ("x".repeat(801), "[Pasted text #1]", true),
        (
            "first line\nsecond line".into(),
            "first line\nsecond line",
            false,
        ),
    ] {
        let fixture = Fixture::new("claude");
        fs::write(fixture.root().join("composer"), composer).unwrap();
        if collapsed {
            fs::write(fixture.root().join("collapsed-label"), composer).unwrap();
        }
        let context = crate::CliContext {
            state_dir: fixture.root().join("state"),
            host: None,
        };
        let record: SessionRecord = crate::load_session_record(&context, "guarded").unwrap();
        let args = GuardArgs {
            require_empty_composer: true,
            ..GuardArgs::default()
        };
        let tmux = fixture.root().join("tmux");
        let admission = Admission {
            stopped_idle: &Default::default(),
            context: &context,
            record: &record,
            args: &args,
            tmux_bin: &tmux,
            verify_composer: true,
            deadline: Instant::now() + Duration::from_secs(60),
        };
        let receipt = admission.clear_pasted(&pasted, true, &mut false);
        let calls = fixture.calls();
        let captures = calls.iter().filter(|call| call[0] == "capture-pane");
        assert_eq!(
            (receipt, captures.count()),
            ((None, false), 1),
            "{composer:?}: {calls:?}"
        );
        assert!(calls.iter().all(|call| call[0] != "send-keys"));
    }
}

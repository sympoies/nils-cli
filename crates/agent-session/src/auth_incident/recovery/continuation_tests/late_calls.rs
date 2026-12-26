//! Hooks that arrive after the failure without a new prompt. The reducer opens
//! the failed turn again for them, and a background subagent's hooks carry the
//! session's current prompt ID, so neither shows that the main thread works.
use super::*;
use pretty_assertions::assert_eq;

impl Fixture {
    /// One tool hook. `subagent` marks it as fired inside a subagent.
    fn call(&self, event: &str, turn: &str, subagent: bool) {
        let mut payload = json!({"hook_event_name": event, "prompt_id": turn,
            "tool_name": "Bash", "tool_use_id": "late-call",
            "tool_input": {"command": "true"}});
        if subagent {
            payload["agent_id"] = json!("synthetic-subagent");
        }
        self.hook(payload);
    }

    fn stop_beside_background_work(&self, turn: &str) {
        self.hook(json!({"hook_event_name": "Stop", "prompt_id": turn,
            "stop_hook_active": false, "background_tasks": [{"id": "synthetic"}]}));
    }

    fn idle_prompt(&self, turn: &str) {
        self.hook(json!({"hook_event_name": "Notification",
            "notification_type": "idle_prompt", "prompt_id": turn}));
    }

    /// The incident, its alert and the input refusal outlast the late event and
    /// the next observation. A prompt the main thread answers still ends them.
    fn assert_quarantined_until_a_new_prompt_works(&self) {
        for _ in 0..2 {
            let incident = self.incident(0);
            assert_eq!(incident["status"], "auth_failed", "{incident}");
            assert!(ensure_input_allowed(&self.context, &self.record).is_err());
            assert_eq!(
                self.pending_alerts(),
                [("incident".to_owned(), "authentication".to_owned())]
            );
            self.observe();
        }
        self.start_turn("turn-3");
        self.call("PreToolUse", "turn-3", false);
        assert_eq!(self.incident(0)["recovery_result"], "healthy");
        assert!(ensure_input_allowed(&self.context, &self.record).is_ok());
    }
}

/// A failed `turn-1` whose incident the daemon has already observed.
fn failed() -> Fixture {
    let fixture = Fixture::new();
    fixture.observe();
    fixture
}

#[test]
fn a_late_call_of_the_failed_turn_keeps_the_quarantine() {
    let fixture = failed();
    fixture.call("PreToolUse", "turn-1", false);
    fixture.assert_quarantined_until_a_new_prompt_works();
}

#[test]
fn a_subagent_call_under_the_failed_prompt_keeps_the_quarantine() {
    let fixture = failed();
    fixture.call("PreToolUse", "turn-1", true);
    fixture.assert_quarantined_until_a_new_prompt_works();
}

#[test]
fn a_late_result_and_stop_of_the_failed_turn_keep_the_quarantine() {
    let fixture = failed();
    fixture.call("PostToolUse", "turn-1", false);
    fixture.stop_beside_background_work("turn-1");
    fixture.assert_quarantined_until_a_new_prompt_works();
}

#[test]
fn a_reopened_turn_that_completes_keeps_the_quarantine() {
    let fixture = failed();
    fixture.call("PostToolUse", "turn-1", true);
    fixture.idle_prompt("turn-1");
    fixture.assert_quarantined_until_a_new_prompt_works();
}

#[test]
fn a_subagent_call_under_a_newer_prompt_keeps_the_quarantine() {
    let fixture = failed();
    fixture.start_turn("turn-2");
    fixture.call("PreToolUse", "turn-2", true);
    fixture.assert_quarantined_until_a_new_prompt_works();
}

#[test]
fn a_late_call_does_not_end_a_verified_recovery() {
    for ending in ["idle_prompt", "failed_wake"] {
        let fixture = Fixture::new();
        fs::write(fixture.root.join("screen"), DRAFT).unwrap();
        fixture.publish(2);
        fixture.observe();
        let receipt = fixture.receipt();
        assert_eq!(receipt["state"], "deferred_until_idle", "{receipt}");
        assert!(receipt["continuation"].is_null(), "{receipt}");

        fixture.call("PreToolUse", "turn-1", true);
        fs::write(fixture.root.join("screen"), EMPTY).unwrap();
        fixture.observe();
        fixture.call("PostToolUse", "turn-1", true);
        fixture.observe();
        // The reopened turn holds the message back but settles nothing.
        assert_eq!(fixture.incident(0)["status"], "auth_failed", "{ending}");
        assert_eq!(fixture.receipt()["state"], "deferred_until_idle");
        assert_eq!(fixture.submissions().len(), 0, "{ending}");

        // The provider closes that turn, or wakes the parent with a new prompt
        // that fails like the first one.
        if ending == "idle_prompt" {
            fixture.idle_prompt("turn-1");
        } else {
            fixture.fail_turn("turn-2");
        }
        for _ in 0..2 {
            fixture.observe();
            let receipt = fixture.receipt();
            assert_eq!(receipt["state"], "deferred_until_idle", "{receipt}");
            assert_eq!(receipt["continuation"], "submitted", "{receipt}");
            assert_eq!(fixture.submissions().len(), 1, "{ending}");
        }
        assert!(ensure_input_allowed(&fixture.context, &fixture.record).is_err());
        fixture.assert_untouched(ending);
    }
}

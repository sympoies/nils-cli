//! The cases that a deferred or impossible recovery left open: a tool call that
//! can no longer finish, the end of the wait, a session that works again, and a
//! broker without the publication capability next to an external recheck.
use super::*;
use crate::auth_incident::{TerminalObservation, alert_delivery, recheck};
use pretty_assertions::assert_eq;

const WINDOW: i64 = 120;

impl Fixture {
    /// The turn failed on authentication while the provider record still has
    /// one unfinished tool call. `status` is what the provider reports now.
    pub(super) fn with_tool_left_open(status: &str) -> Self {
        let fixture = Self::started();
        fixture.start_turn("turn-1");
        fixture.start_tool("turn-1");
        fixture.stop_failure("turn-1");
        fixture.native(json!({"status": status}));
        fixture
    }

    /// One whole daemon observation of the session's current record.
    pub(super) fn observe(&self) {
        let record = crate::load_session_record(&self.context, ID).unwrap();
        crate::auth_incident::tick(
            &self.context,
            &record,
            &self.tmux,
            "fixture",
            &mut TerminalObservation::Absent,
        )
        .unwrap();
    }

    fn edit(&self, change: impl FnOnce(&mut Value)) {
        let path = session_dir(&self.context, ID).join(FILE);
        let mut store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        change(&mut store["incidents"][0]);
        fs::write(&path, store.to_string()).unwrap();
    }

    /// Let `seconds` pass for the incident, without waiting for them.
    fn age(&self, seconds: i64) {
        self.edit(|incident| {
            let observed: jiff::Timestamp =
                incident["observed_at"].as_str().unwrap().parse().unwrap();
            incident["observed_at"] = json!(
                jiff::Timestamp::from_second(observed.as_second() - seconds)
                    .unwrap()
                    .to_string()
            );
            for (receipt, field) in [
                ("same_account_recovery", "started_at_epoch"),
                ("same_account_recovery", "deadline_epoch"),
                ("auto_settle", "started_at_epoch"),
            ] {
                if let Some(at) = incident[receipt][field].as_i64() {
                    incident[receipt][field] = json!(at - seconds);
                }
            }
        });
    }

    pub(super) fn pending_alerts(&self) -> Vec<(String, String)> {
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        alert_delivery::list(&self.context, 100).unwrap()["alerts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|alert| alert["state"] == "pending")
            .map(|alert| (text(&alert["phase"]), text(&alert["result"])))
            .collect()
    }

    fn recorded_results(&self) -> Vec<String> {
        alert_delivery::list(&self.context, 100).unwrap()["alerts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|alert| alert["result"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The operator or supervisor asks for the account it is already bound to.
    fn external_recheck(&self, incarnation: Option<&str>) -> Result<(), CliError> {
        crate::session_account::switch_unjournaled(
            &self.context,
            ID,
            "alpha",
            incarnation,
            &self.tmux,
        )
        .map(|_| ())
    }

    fn evaluate(&self) -> Result<recheck::Outcome, CliError> {
        recheck::evaluate(&self.context, &self.record, "alpha")
    }

    /// Another party restarted the session on the same account.
    fn replace_runtime(&self) {
        let mut record = crate::load_session_record(&self.context, ID).unwrap();
        let runtime = record.runtime.as_mut().unwrap();
        runtime.launch_id = "replacement-incarnation".into();
        runtime.generation += 1;
        record.extra.get_mut("claude_account_binding").unwrap()["applied_runtime_id"] =
            json!("replacement-incarnation");
        crate::write_session_record(&self.context, &record).unwrap();
        crate::activity::activate_runtime(&self.context, &record).unwrap();
    }

    /// Nothing stopped, started or typed into a runtime.
    fn assert_no_lifecycle(&self, case: &str) {
        let log = fs::read_to_string(self.root.join("tmux.log")).unwrap_or_default();
        for effect in ["kill-session", "new-session", "send-keys", "paste-buffer"] {
            assert!(!log.contains(effect), "{case}: {effect}\n{log}");
        }
    }
}

/// The broker offers account failover, and its policy refuses this one.
fn deny_failover(root: &Path) {
    let schema = "agent-session.account-broker.v2";
    fs::write(
        root.join("inventory.json"),
        json!({"schema_version": schema, "provider": "claude",
            "capabilities": ["credential_state_v1", "auth_failover_v1"],
            "selection_strategies": ["next_with_capacity"],
            "accounts": [{"account": "alpha"}, {"account": "beta"}]})
        .to_string(),
    )
    .unwrap();
    fs::write(
        root.join("selection.json"),
        json!({"schema_version": schema, "provider": "claude", "account": null,
            "auth_failover": {"policy_allowed": false, "capacity_confirmed": false,
                "checked_at_epoch": 0, "expires_at_epoch": 0}})
        .to_string(),
    )
    .unwrap();
}

fn reason(error: &CliError) -> Value {
    error.details().unwrap()["reason"].clone()
}

fn refusal(result: Result<recheck::Outcome, CliError>) -> Option<Value> {
    result.err().as_ref().map(reason)
}

#[test]
fn a_tool_call_left_by_the_failed_turn_gets_one_continuation() {
    let fixture = Fixture::with_tool_left_open("idle");
    fixture.publish(2);
    fixture.observe();
    assert_eq!(fixture.submissions().len(), 1, "{}", fixture.receipt());
    let receipt = fixture.receipt();
    assert_eq!(receipt["continuation"], "submitted", "{receipt}");
    fixture.assert_untouched("continued");

    // A crash between the send and the receipt lost the receipt's evidence.
    fixture.edit(|incident| {
        incident["same_account_recovery"]
            .as_object_mut()
            .unwrap()
            .remove("continuation");
    });
    fixture.observe();
    assert_eq!(fixture.submissions().len(), 1);
    assert_eq!(fixture.receipt()["continuation"], "unknown");
}

#[test]
fn a_tool_that_still_runs_or_a_draft_gets_no_continuation() {
    for (case, status) in [
        ("running", "busy"),
        ("maybe_background", "shell"),
        ("draft", "idle"),
    ] {
        let fixture = Fixture::with_tool_left_open(status);
        if case == "draft" {
            fs::write(fixture.root.join("screen"), DRAFT).unwrap();
        }
        fixture.publish(2);
        fixture.observe();
        fixture.age(WINDOW + 1);
        fixture.observe();
        let receipt = fixture.receipt();
        assert_eq!(receipt["last_reason"], "provider-tool-pending", "{case}");
        assert!(receipt["continuation"].is_null(), "{case}: {receipt}");
        assert_eq!(fixture.submissions().len(), 0, "{case}");
        fixture.assert_untouched(case);
    }
}

#[test]
fn a_left_tool_call_does_not_hold_the_guarded_restart_once_no_message_is_left() {
    for case in ["continued_before", "no_notice_module"] {
        let fixture = Fixture::with_tool_left_open("idle");
        fixture.publish(2);
        if case == "continued_before" {
            fixture.tick(100);
            assert_eq!(fixture.submissions().len(), 1, "{}", fixture.receipt());
            fixture.fail_turn("turn-2");
        } else {
            let dir = runtime::module_dir(&fixture.root, &fixture.record).unwrap();
            fs::remove_file(dir.join("ready.json")).unwrap();
        }
        let sent = fixture.submissions().len();
        fixture.tick(115);
        // The restart path owns the session. This pane cannot prove a stop, so
        // it refuses there instead of deferring.
        let receipt = fixture.receipt();
        assert_eq!(receipt["state"], "blocked", "{case}: {receipt}");
        assert_eq!(receipt["last_reason"], "session-termination-failed");
        assert_eq!(fixture.submissions().len(), sent, "{case}");
    }
}

#[test]
fn a_deferral_past_the_deadline_ends_in_an_explicit_result() {
    let fixture = Fixture::new();
    fixture.start_turn("turn-2");
    fixture.publish(2);
    fixture.observe();
    assert_eq!(fixture.receipt()["last_reason"], "working");
    assert_eq!(fixture.incident(0)["recovery_result"], Value::Null);
    let early = fixture.external_recheck(None).unwrap_err();
    assert_eq!(reason(&early), "recovery_in_progress");

    fixture.age(WINDOW + 1);
    fixture.observe();
    let incident = fixture.incident(0);
    assert_eq!(incident["status"], "auth_failed");
    assert_eq!(incident["recovery_result"], "recovery_deadline");
    assert_eq!(fixture.receipt()["last_reason"], "working");
    let alerts = alert_delivery::list(&fixture.context, 100).unwrap();
    let alert = alerts["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|alert| alert["result"] == "recovery_deadline")
        .unwrap();
    assert_eq!(alert["recovery_action"], "restart_same_account");

    // The switch now names the condition instead of an operation in progress.
    let late = fixture.external_recheck(None).unwrap_err();
    let details = late.details().unwrap();
    assert_eq!(details["state"], "restart_deferred", "{details}");
    assert_eq!(details["blocking_reason"], "turn_busy");
    fixture.assert_untouched("past the deadline");
}

#[test]
fn a_session_that_works_again_settles_its_incident_and_alert() {
    for evidence in ["tool", "stop_beside_background_work"] {
        let fixture = Fixture::new();
        fixture.observe();
        for offset in [121, 600, 0, 0] {
            fixture.age(offset);
            fixture.observe();
        }
        let exhausted = fixture.incident(0);
        assert_eq!(exhausted["recovery_result"], "recheck_exhausted");
        assert!(!fixture.pending_alerts().is_empty());

        // A submitted prompt alone proves nothing about the provider.
        fixture.start_turn("turn-2");
        assert_eq!(fixture.incident(0)["status"], "auth_failed", "{evidence}");
        if evidence == "tool" {
            fixture.start_tool("turn-2");
        } else {
            fixture.hook(json!({"hook_event_name": "Stop", "prompt_id": "turn-2",
                "stop_hook_active": false, "background_tasks": [{"id": "synthetic"}]}));
        }
        let settled = fixture.incident(0);
        assert_eq!(settled["status"], "recovered", "{evidence}: {settled}");
        assert_eq!(settled["recovery_result"], "healthy");
        assert_eq!(fixture.pending_alerts(), vec![], "{evidence}");
        assert!(ensure_input_allowed(&fixture.context, &fixture.record).is_ok());
        fixture.observe();
        assert_eq!(fixture.pending_alerts(), vec![], "{evidence}");
        fixture.assert_untouched(evidence);
    }
}

#[test]
fn events_of_an_older_turn_or_an_interrupt_do_not_settle_the_incident() {
    let fixture = Fixture::new();
    fixture.observe();
    fixture.start_turn("turn-2");
    // A late call of the failed turn, and a person who pressed Escape.
    fixture.start_tool("turn-1");
    fixture.hook(json!({"hook_event_name": "Interrupt", "prompt_id": "turn-2"}));
    assert_eq!(fixture.incident(0)["status"], "auth_failed");
    assert!(ensure_input_allowed(&fixture.context, &fixture.record).is_err());

    // Idle confirms the interruption without proving that the model answered.
    fixture.hook(json!({"hook_event_name": "Notification",
        "notification_type": "idle_prompt", "prompt_id": "turn-2"}));
    let state = crate::activity::state_for_view(&fixture.context, &fixture.record).unwrap();
    assert_eq!(state.last_turn.unwrap().outcome, "interrupted");
    fixture.observe();
    assert_eq!(fixture.incident(0)["status"], "auth_failed");
    assert!(ensure_input_allowed(&fixture.context, &fixture.record).is_err());
}

#[test]
fn a_missing_capability_waits_for_the_revocation_window() {
    for ending in ["healthy", "runtime_replaced"] {
        let fixture = Fixture::new();
        inventory(&fixture.root, &[]);
        fixture.observe();
        let receipt = fixture.receipt();
        assert_eq!(receipt["state"], "waiting_generation", "{receipt}");
        assert_eq!(receipt["last_reason"], "capability_missing");
        assert_eq!(
            receipt["deadline_epoch"].as_i64().unwrap()
                - receipt["started_at_epoch"].as_i64().unwrap(),
            WINDOW
        );
        fixture.age(WINDOW - 10);
        fixture.observe();
        let incident = fixture.incident(0);
        assert!(incident["failover"].is_null(), "{incident}");
        assert_eq!(incident["recovery_result"], Value::Null);

        if ending == "healthy" {
            fixture.start_turn("turn-2");
            fixture.hook(json!({"hook_event_name": "Notification",
                "notification_type": "idle_prompt", "prompt_id": "turn-2"}));
        } else {
            fixture.replace_runtime();
        }
        fixture.observe();
        fixture.observe();
        assert_eq!(fixture.incident(0)["recovery_result"], ending);
        assert_eq!(fixture.pending_alerts(), vec![], "{ending}");
        assert_eq!(fixture.recorded_results(), ["authentication", ending]);
        assert_eq!(fixture.submissions().len(), 0, "{ending}");
        fixture.assert_no_lifecycle(ending);
    }
}

#[test]
fn a_missing_capability_and_a_missing_credential_have_separate_results() {
    for (capabilities, receipt_reason, result) in [
        (vec![], "capability_missing", "blocked_capability_missing"),
        (
            vec!["credential_state_v1"],
            "publication_deadline",
            "blocked_no_credential",
        ),
    ] {
        let fixture = Fixture::new();
        inventory(&fixture.root, &capabilities);
        fixture.observe();
        fixture.age(WINDOW + 1);
        fixture.observe();
        assert_eq!(fixture.receipt()["last_reason"], receipt_reason);
        let incident = fixture.incident(0);
        assert_eq!(incident["recovery_result"], result, "{incident}");
        assert!(fixture.recorded_results().contains(&result.to_owned()));
        fixture.assert_untouched(result);
    }
}

#[test]
fn an_external_recheck_that_acts_first_leaves_the_controller_nothing_to_do() {
    let fixture = Fixture::new();
    inventory(&fixture.root, &[]);
    fixture.observe();
    // Waiting for the capability alone never refuses the recheck as busy.
    assert_ne!(
        refusal(fixture.evaluate()),
        Some(json!("recovery_in_progress"))
    );
    inventory(&fixture.root, &["credential_state_v1"]);
    fixture.publish(2);
    assert!(matches!(
        fixture.evaluate(),
        Ok(recheck::Outcome::RestartRequired { .. })
    ));
    fixture.replace_runtime();
    fixture.native(json!({"status": "idle"}));
    for _ in 0..3 {
        fixture.observe();
    }
    let incident = fixture.incident(0);
    assert_eq!(incident["status"], "runtime_replaced", "{incident}");
    assert!(incident["failover"].is_null(), "{incident}");
    assert_eq!(fixture.pending_alerts(), vec![]);
    assert_eq!(fixture.submissions().len(), 0);
    fixture.assert_no_lifecycle("external first");
}

#[test]
fn an_external_recheck_that_acts_second_is_refused() {
    let fixture = Fixture::new();
    inventory(&fixture.root, &[]);
    fixture.observe();
    assert_eq!(fixture.receipt()["state"], "waiting_generation");
    inventory(&fixture.root, &["credential_state_v1"]);
    fixture.publish(2);
    fixture.observe();
    assert_eq!(fixture.submissions().len(), 1, "{}", fixture.receipt());
    let busy = fixture.external_recheck(None).unwrap_err();
    assert_eq!(reason(&busy), "recovery_in_progress");
    fixture.assert_untouched("controller first");

    // The controller restarted meanwhile: the caller still names the old one.
    fixture.replace_runtime();
    let replaced = fixture.external_recheck(Some(LAUNCH)).unwrap_err();
    assert_eq!(
        replaced.code(),
        "claude-account-session-incarnation-conflict"
    );
    fixture.assert_no_lifecycle("after the replacement");
}

#[test]
fn without_a_verified_publication_recovery_has_no_effect() {
    for case in ["unpublished", "no_capability", "rejected", "policy_denied"] {
        let fixture = Fixture::with_tool_left_open("idle");
        match case {
            "no_capability" => inventory(&fixture.root, &[]),
            "rejected" => {
                fixture.publish(2);
                executable(&fixture.root.join("claude-cli"), "#!/bin/sh\nexit 1\n");
            }
            "policy_denied" => deny_failover(&fixture.root),
            _ => {}
        }
        fixture.observe();
        fixture.age(WINDOW + 1);
        fixture.observe();
        fixture.observe();
        assert_eq!(fixture.submissions().len(), 0, "{case}");
        fixture.assert_untouched(case);
        assert!(ensure_input_allowed(&fixture.context, &fixture.record).is_err());
        if case == "policy_denied" {
            let failover = fixture.incident(0)["failover"].clone();
            assert_eq!(failover["reason"], "policy_denied", "{failover}");
            assert!(failover["target_account"].is_null());
        }
    }
}

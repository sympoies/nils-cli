use super::*;
use pretty_assertions::assert_eq;
use test_clock::TestClock;

fn observe(context: &CliContext, record: &SessionRecord, hook: &str, turn: &str, call: &str) {
    let raw = json!({
        "hook_event_name": hook, "session_id": "session-1", "prompt_id": turn,
        "tool_name": "Bash", "tool_use_id": call, "tool_input": {"command":"private-command"},
        "tool_response": "private-result", "error": "private-error"
    });
    let runtime = &record.runtime.as_ref().unwrap().launch_id;
    let event = normalize_provider_hook(AgentKind::Claude, None, runtime, &raw)
        .unwrap()
        .unwrap();
    ingest_event(context, &record.id, event).unwrap();
}

#[track_caller]
pub(super) fn check(context: &CliContext, record: &SessionRecord, expected: Option<&str>) -> Value {
    let status = activity_status(context, &record.id).unwrap();
    let view = json!({
        "id":record.id, "agent":record.agent, "status":"running",
        "created_at":record.created_at, "updated_at":record.updated_at,
        "turn_state":status.turn_state
    });
    let board = crate::board::project_record(&view, "local", None, false).unwrap();
    let expected = expected.map(|started_at| json!({"started_at":started_at}));
    for output in [&view, &board] {
        assert_eq!(
            output["turn_state"]["current_turn"].get("in_flight_tool"),
            expected.as_ref()
        );
        assert!(!output.to_string().contains("private-"));
    }
    view["turn_state"]["current_turn"].clone()
}

#[test]
fn finished_calls_ignore_repeated_and_late_starts() {
    for result in ["PostToolUse", "PostToolUseFailure"] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
        let record = &created.record;
        activate_runtime(&context, record).unwrap();
        let clock = TestClock::freeze();
        let send = |hook, call| observe(&context, record, hook, "one", call);
        send("UserPromptSubmit", "");
        send("PreToolUse", "private-a");
        send(result, "private-a");
        clock.advance(Duration::from_secs(3));
        send("PreToolUse", "private-a");
        check(&context, record, None);
        send(result, "private-late");
        send("PreToolUse", "private-late");
        check(&context, record, None);

        state_view::claude_quiet::fixture::hook(
            &context,
            record,
            json!({"hook_event_name":"PreToolUse","agent_id":"worker","prompt_id":"one",
                "tool_name":"Bash","tool_use_id":"private-a","tool_input":{"command":"private-command"}}),
        );
        check(&context, record, Some(&now()));
        state_view::claude_quiet::fixture::hook(
            &context,
            record,
            json!({"hook_event_name":"PostToolUse","agent_id":"worker","prompt_id":"one",
                "tool_name":"Bash","tool_use_id":"private-a"}),
        );
        check(&context, record, None);
        observe(&context, record, "UserPromptSubmit", "two", "");
        let path = session_dir(&context, &record.id).join(ACTIVITY_FILE);
        let stored: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert!(stored.get("finished_tool_calls").is_none());
        observe(&context, record, "PreToolUse", "two", "private-a");
        check(&context, record, Some(&now()));
    }
}

#[test]
fn finished_replay_preserves_the_other_calls_start_and_approval() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    let record = &created.record;
    activate_runtime(&context, record).unwrap();
    let clock = TestClock::freeze();
    let send = |hook, call| observe(&context, record, hook, "one", call);
    send("UserPromptSubmit", "");
    send("PreToolUse", "private-a");
    clock.advance(Duration::from_secs(2));
    send("PreToolUse", "private-b");
    let second = now();
    send("PostToolUse", "private-a");
    send("PermissionRequest", "");
    let approval = check(&context, record, Some(&second))["attention"].clone();
    assert_eq!(approval["certainty"], json!("exact"));
    clock.advance(Duration::from_secs(3));
    send("PreToolUse", "private-a");
    assert_eq!(
        check(&context, record, Some(&second))["attention"],
        approval
    );
    send("PostToolUse", "private-b");
    assert!(check(&context, record, None).get("attention").is_none());
}

#[test]
fn finished_history_evicts_oldest_without_losing_tracking() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    let record = &created.record;
    activate_runtime(&context, record).unwrap();
    let _clock = TestClock::freeze();
    let send = |hook, call: &str| observe(&context, record, hook, "one", call);
    send("UserPromptSubmit", "");
    for n in 0..=64 {
        let call = format!("private-{n}");
        send("PreToolUse", &call);
        send("PostToolUse", &call);
    }
    send("PreToolUse", "private-1");
    check(&context, record, None);
    send("PreToolUse", "private-0");
    check(&context, record, Some(&now()));
    send("PostToolUse", "private-0");
    send("PreToolUse", "private-new");
    check(&context, record, Some(&now()));
}

#[test]
fn oldest_unfinished_call_keeps_its_receipt_time_in_both_completion_orders() {
    for oldest_first in [true, false] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
        let record = &created.record;
        activate_runtime(&context, record).unwrap();
        let clock = TestClock::freeze();
        let send = |hook, call| observe(&context, record, hook, "turn-a", call);
        send("UserPromptSubmit", "");
        send("PreToolUse", "private-a");
        let first = now();
        clock.advance(Duration::from_secs(301));
        let current = check(&context, record, Some(&first));
        assert_eq!(current["last_progress_at"], json!(first));
        send("PreToolUse", "private-b");
        let second = now();
        clock.advance(Duration::from_secs(3));
        send("PreToolUse", "private-a");
        send("PostToolUse", "private-other");
        observe(&context, record, "PostToolUse", "other-turn", "private-a");
        let current = check(&context, record, Some(&first));
        assert_eq!(current["last_progress_at"], json!(now()));
        let (done, remaining, at) = if oldest_first {
            ("private-a", "private-b", &second)
        } else {
            ("private-b", "private-a", &first)
        };
        send("PostToolUse", done);
        check(&context, record, Some(at));
        send("PostToolUseFailure", remaining);
        check(&context, record, None);
        for file in [ACTIVITY_FILE, ACTIVITY_JOURNAL_FILE] {
            let stored = fs::read_to_string(session_dir(&context, &record.id).join(file)).unwrap();
            assert!(!stored.contains("private-"));
        }
    }
}

#[test]
fn approvals_retries_and_reopened_turns_do_not_invent_starts() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    let record = &created.record;
    activate_runtime(&context, record).unwrap();
    let clock = TestClock::freeze();
    let send = |hook, turn, call| observe(&context, record, hook, turn, call);
    send("UserPromptSubmit", "one", "");
    send("PermissionRequest", "one", "");
    send("PreToolUse", "one", "");
    check(&context, record, None);
    send("UserPromptSubmit", "two", "");
    send("PreToolUse", "two", "private-call");
    let first = now();
    send("PermissionRequest", "two", "");
    clock.advance(Duration::from_secs(3));
    send("PreToolUse", "two", "private-call");
    let current = check(&context, record, Some(&first));
    assert_eq!(current["attention"]["certainty"], json!("exact"));
    send("PostToolUse", "two", "private-call");
    assert!(check(&context, record, None).get("attention").is_none());
    send("PreToolUse", "two", "private-lost");
    send("Stop", "two", "");
    check(&context, record, Some(&now()));
    send("StopFailure", "two", "");
    check(&context, record, None);
    send("PostToolUse", "two", "private-other");
    check(&context, record, None);
    // An unrelated result reopened the same prompt without reviving the
    // retained call. Settle that guard before testing a fresh turn.
    send("PostToolUse", "two", "private-lost");
    send("UserPromptSubmit", "three", "");
    send("PreToolUse", "three", "private-new");
    check(&context, record, Some(&now()));
    send("UserPromptSubmit", "four", "");
    check(&context, record, None);
}

#[test]
fn incomplete_call_tracking_cannot_report_an_oldest_start() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    let record = &created.record;
    activate_runtime(&context, record).unwrap();
    let _clock = TestClock::freeze();
    observe(&context, record, "UserPromptSubmit", "one", "");
    for n in 0..64 {
        observe(
            &context,
            record,
            "PreToolUse",
            "one",
            &format!("private-{n}"),
        );
    }
    check(&context, record, Some(&now()));
    observe(&context, record, "PreToolUse", "one", "private-overflow");
    check(&context, record, None);
}

#[test]
fn subagent_results_and_runtime_replacement_respect_identity() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    let mut record = created.record.clone();
    activate_runtime(&context, &record).unwrap();
    let clock = TestClock::freeze();
    observe(&context, &record, "UserPromptSubmit", "one", "");
    observe(&context, &record, "PreToolUse", "one", "private-shared");
    let first = now();
    clock.advance(Duration::from_secs(3));
    let raw = json!({"hook_event_name":"PostToolUse","agent_id":"worker","session_id":"session-1",
        "prompt_id":"one","tool_name":"Bash","tool_use_id":"private-shared"});
    let result = normalize_provider_hook(
        AgentKind::Claude,
        None,
        &record.runtime.as_ref().unwrap().launch_id,
        &raw,
    )
    .unwrap()
    .unwrap();
    ingest_event(&context, &record.id, result.clone()).unwrap();
    check(&context, &record, Some(&first));
    let runtime = record.runtime.as_mut().unwrap();
    runtime.launch_id = "replacement".into();
    runtime.generation += 1;
    write_session_record(&context, &record).unwrap();
    activate_runtime(&context, &record).unwrap();
    assert!(ingest_event(&context, &record.id, result).is_err());
    let path = session_dir(&context, &record.id).join(ACTIVITY_FILE);
    let stored: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(stored.get("finished_tool_calls").is_none());
    check(&context, &record, None);
}

#[test]
fn a_private_command_cannot_enter_through_generic_activity_ingress() {
    use agent_hook::tool_call::{ToolCallEvidence, ToolCallPhase};
    let mut forged = event(TurnEventKind::Progress, "forged");
    forged.tool_call = Some(ToolCallEvidence {
        phase: ToolCallPhase::Started,
        call_id: Some(format!("local:v1:{}", "a".repeat(64))),
        subagent: false,
        input_digest: None,
        tool_name: None,
    });
    assert_eq!(
        validate_event(&forged, EventAdmission::Generic)
            .unwrap_err()
            .code(),
        "activity-tool-call-invalid"
    );
}

#[test]
fn conflicting_reuse_of_one_call_id_cannot_claim_an_exact_start_or_approval() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    let record = &created.record;
    activate_runtime(&context, record).unwrap();
    observe(&context, record, "UserPromptSubmit", "one", "");
    observe(&context, record, "PreToolUse", "one", "private-call");
    observe(&context, record, "PermissionRequest", "one", "");
    state_view::claude_quiet::fixture::hook(
        &context,
        record,
        json!({
            "hook_event_name":"PreToolUse","prompt_id":"one","tool_use_id":"private-call",
            "tool_name":"Bash","tool_input":{"command":"different"}
        }),
    );
    let current = check(&context, record, None);
    assert_eq!(current["attention"]["certainty"], json!("conservative"));
}

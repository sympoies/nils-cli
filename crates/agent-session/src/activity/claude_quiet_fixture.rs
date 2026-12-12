use super::*;
use std::time::Duration;

pub(crate) use crate::activity::tests::test_clock::TestClock;

pub(crate) fn hook(context: &CliContext, record: &SessionRecord, mut raw: Value) {
    let runtime_id = &record.runtime.as_ref().unwrap().launch_id;
    raw["session_id"] = json!(record.provider_resume.as_ref().unwrap().session_id);
    if raw.get("prompt_id").is_none() {
        raw["prompt_id"] = json!("blocking-stop-turn");
    }
    let input = normalize_provider_hook(AgentKind::Claude, None, runtime_id, &raw)
        .unwrap()
        .unwrap();
    ingest_event(context, &record.id, input).unwrap();
}

pub(crate) fn blocking_stop(
    context: &CliContext,
    record: &SessionRecord,
    clock: &TestClock,
    pending_tool: bool,
) {
    let ingest = |raw| hook(context, record, raw);
    ingest(json!({"hook_event_name": "UserPromptSubmit"}));
    // Another Stop hook blocks once, then stays silent on the continuation.
    ingest(json!({
        "hook_event_name": "Stop", "stop_hook_active": false, "background_tasks": []
    }));
    clock.advance(Duration::from_secs(2));
    ingest(json!({
        "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "call-1",
        "tool_input": {"command": "true"}
    }));
    if !pending_tool {
        ingest(json!({
            "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "call-1"
        }));
    }
    clock.advance(Duration::from_secs(2));
    ingest(json!({
        "hook_event_name": "Stop", "stop_hook_active": true, "background_tasks": []
    }));
}

pub(crate) fn quiet_blocking_stop(
    context: &CliContext,
    record: &SessionRecord,
    pending_tool: bool,
) {
    let before = Timestamp::now()
        .checked_sub(jiff::SignedDuration::from_secs(305))
        .unwrap();
    let clock = TestClock::freeze_at(&before.to_string());
    blocking_stop(context, record, &clock, pending_tool);
}

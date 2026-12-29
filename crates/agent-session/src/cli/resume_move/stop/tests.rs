use super::*;
use crate::cli::AgentKind;
use crate::send::input_origin;
use pretty_assertions::assert_eq;

fn completed_claude_turn(root: &Path, tasks: Value) -> (CliContext, SessionRecord) {
    let context = crate::tests::test_context(root);
    let id = crate::tests::create_test_record_id(&context, AgentKind::Claude, None, Some("source"));
    let mut record = crate::load_session_record(&context, &id).unwrap();
    record.provider_resume = Some(crate::ProviderResume {
        provider: "claude".into(),
        session_id: "conversation".into(),
        captured_at: jiff::Timestamp::now().to_string(),
        capture_method: "fixture".into(),
        resume_args: vec!["resume".into(), "conversation".into()],
        extra: Default::default(),
    });
    crate::write_session_record(&context, &record).unwrap();
    activity::activate_runtime(&context, &record).unwrap();
    for mut event in [
        json!({"hook_event_name":"UserPromptSubmit", "prompt":"synthetic"}),
        json!({"hook_event_name":"Stop", "stop_hook_active":false, "background_tasks":tasks}),
        json!({"hook_event_name":"Notification", "notification_type":"idle_prompt"}),
    ] {
        event["session_id"] = json!("conversation");
        event["prompt_id"] = json!("turn-a");
        let input = activity::ProviderHookInput {
            id: &id,
            runtime_id: &record.runtime.as_ref().unwrap().launch_id,
            payload: &serde_json::to_vec(&event).unwrap(),
            attention_authority: None,
        };
        assert!(
            activity::ingest_provider_hook_input(&context, AgentKind::Claude, None, input).unwrap()
        );
    }
    let state = activity::state_for_view(&context, &record).unwrap();
    assert_eq!(state.phase, TurnPhase::Waiting);
    assert_eq!(state.last_turn.unwrap().outcome, "completed");
    (context, record)
}

#[test]
fn delivered_prompt_blocks_stop_before_its_hook() {
    let root = tempfile::tempdir().unwrap();
    let (context, record) = completed_claude_turn(root.path(), json!([]));
    require_waiting(&context, &record).unwrap();
    input_origin::record(&context, &record, "next prompt", input_origin::Kind::Send).unwrap();
    assert_eq!(
        require_waiting(&context, &record)
            .as_ref()
            .map_err(CliError::code),
        Err("resume-move-source-busy")
    );
}

#[test]
fn background_tasks_block_stop_after_idle_prompt() {
    let root = tempfile::tempdir().unwrap();
    let (context, record) = completed_claude_turn(root.path(), json!([{"id":"task"}]));
    assert_eq!(
        require_waiting(&context, &record)
            .as_ref()
            .map_err(CliError::code),
        Err("resume-move-source-busy")
    );
}

#[test]
fn unavailable_observation_blocks_stop_at_the_same_revision() {
    let root = tempfile::tempdir().unwrap();
    let (context, record) = completed_claude_turn(root.path(), json!([]));
    let runtime = record.runtime.as_ref().unwrap();
    let state = activity::state_for_view(&context, &record).unwrap();
    let sample = json!({
        "schema_version":"agent-session.activity-shadow.v1",
        "runtime_id":runtime.launch_id, "runtime_generation":runtime.generation,
        "activity_revision":state.revision,
        "observation":{"observer_version":"claude-agents.v1","rule_id":"claude_agents_unavailable",
            "observed_at":jiff::Timestamp::now().to_string(),"projection":"unknown","disagrees":false}
    });
    std::fs::write(
        crate::session_dir(&context, &record.id).join(activity::shadow::SHADOW_FILE),
        sample.to_string(),
    )
    .unwrap();
    assert_eq!(
        activity::state_for_view(&context, &record).unwrap().phase,
        TurnPhase::Unknown
    );
    assert_eq!(
        require_waiting(&context, &record)
            .as_ref()
            .map_err(CliError::code),
        Err("resume-source-unknown")
    );
}

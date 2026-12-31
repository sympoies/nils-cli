use super::*;
use pretty_assertions::assert_eq;

#[test]
fn claude_permission_latch_preserves_parallel_requests_and_wrong_turn() {
    for parallel_tool in ["Bash", "Read"] {
        let mut document = document();
        let hook = |name: &str, tool: &str, turn: &str| {
            normalize_provider_hook(AgentKind::Claude, None, "runtime-1", &json!({
                "hook_event_name": name, "session_id": "session-1", "prompt_id": turn, "tool_name": tool,
            })).unwrap().unwrap()
        };
        for event in [
            hook("UserPromptSubmit", "Bash", "turn-1"),
            hook("PermissionRequest", "Bash", "turn-1"),
            hook("PermissionRequest", parallel_tool, "turn-1"),
            hook("PostToolUse", "Bash", "turn-1"),
        ] {
            reduce(&mut document, &event, "2026-10-07T00:00:00Z");
        }
        assert_eq!(document.state.phase, TurnPhase::NeedsInput);
        assert_eq!(document.pending_attention.len(), 2);
        let public = serde_json::to_string(&document.state).unwrap();
        assert!(!public.contains("permission_tool_id"));
    }
    let mut document = document();
    for raw in [
        json!({"hook_event_name": "UserPromptSubmit", "prompt_id": "turn-1"}),
        json!({"hook_event_name": "PermissionRequest", "prompt_id": "turn-1", "tool_name": "Bash"}),
        json!({"hook_event_name": "PostToolUse", "prompt_id": "other-turn", "tool_name": "Bash"}),
    ] {
        let event = normalize_provider_hook(AgentKind::Claude, None, "runtime-1", &raw)
            .unwrap()
            .unwrap();
        reduce(&mut document, &event, "2026-10-07T00:00:00Z");
    }
    assert_eq!(document.state.phase, TurnPhase::NeedsInput);
}

#[test]
fn claude_permission_latch_waits_for_same_turn_stop() {
    for (event_name, tool, expected) in [
        ("PostToolUse", "Bash", TurnPhase::NeedsInput),
        ("PostToolUseFailure", "Bash", TurnPhase::NeedsInput),
        ("PreToolUse", "Bash", TurnPhase::NeedsInput),
        ("PermissionDenied", "Bash", TurnPhase::NeedsInput),
        ("PostToolUse", "Read", TurnPhase::NeedsInput),
        ("Stop", "Bash", TurnPhase::Working),
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
        activate_runtime(&context, &created.record).unwrap();
        let runtime = &created.record.runtime.as_ref().unwrap().launch_id;
        for (name, tool) in [
            ("UserPromptSubmit", "Bash"),
            ("PermissionRequest", "Bash"),
            (event_name, tool),
        ] {
            let raw = json!({"hook_event_name": name, "session_id": "session-1", "prompt_id": "turn-1", "tool_name": tool});
            if let Some(event) =
                normalize_provider_hook(AgentKind::Claude, None, runtime, &raw).unwrap()
            {
                ingest_event(&context, &created.record.id, event).unwrap();
            }
        }
        assert_eq!(
            state_for_view(&context, &created.record).unwrap().phase,
            expected,
            "{event_name}/{tool}"
        );
    }
}

#[test]
fn claude_permission_stop_preserves_uncorrelated_and_nonapproval_attention() {
    for mode in ["wrong-turn", "missing-turn", "clarification", "overflow"] {
        let mut document = document();
        for raw in [
            json!({"hook_event_name":"UserPromptSubmit", "prompt_id":"turn-1"}),
            json!({"hook_event_name":"PermissionRequest", "prompt_id":"turn-1", "tool_name":"Bash"}),
        ] {
            let event = normalize_provider_hook(AgentKind::Claude, None, "runtime-1", &raw)
                .unwrap()
                .unwrap();
            reduce(&mut document, &event, "2026-10-07T00:00:00Z");
        }
        let mut raw = json!({"hook_event_name":"Stop", "prompt_id":"turn-1"});
        match mode {
            "wrong-turn" => raw["prompt_id"] = json!("other-turn"),
            "missing-turn" => {
                raw.as_object_mut().unwrap().remove("prompt_id");
            }
            "clarification" => document.pending_attention[0].kind = "clarification".into(),
            "overflow" => {
                document.overflow_attention = Some(
                    serde_json::from_value(json!({
                        "kind":"approval", "requested_at":"2026-10-07T00:00:00Z", "count":1
                    }))
                    .unwrap(),
                )
            }
            _ => unreachable!(),
        }
        let event = normalize_provider_hook(AgentKind::Claude, None, "runtime-1", &raw)
            .unwrap()
            .unwrap();
        reduce(&mut document, &event, "2026-10-07T00:00:01Z");
        assert_eq!(document.state.phase, TurnPhase::NeedsInput, "{mode}");
        assert!(
            document
                .state
                .current_turn
                .as_ref()
                .unwrap()
                .attention
                .is_some(),
            "{mode}"
        );
    }
    let malformed = normalize_provider_hook(
        AgentKind::Claude,
        None,
        "runtime-1",
        &json!({
            "hook_event_name":"PostToolUse", "prompt_id":"turn-1", "tool_name":{"unexpected":true}
        }),
    );
    assert!(
        malformed.is_ok(),
        "optional tool metadata invalidated a progress event"
    );
}

struct Approval {
    context: CliContext,
    record: SessionRecord,
    transcript: PathBuf,
}

impl Approval {
    fn open(tmp: &tempfile::TempDir) -> Self {
        let (context, mut created) = test_session_for_agent(tmp, AgentKind::Claude);
        let config = tmp.path().join("provider");
        let project = config.join("projects/fixture");
        fs::create_dir_all(&project).unwrap();
        created.record.runtime.as_mut().unwrap().extra.insert(
            crate::AGENT_PROFILE_PROVIDER_CONFIG_DIR_RUNTIME_KEY.into(),
            json!(config),
        );
        write_session_record(&context, &created.record).unwrap();
        activate_runtime(&context, &created.record).unwrap();
        let fixture = Self {
            context,
            record: created.record.clone(),
            transcript: project.join("session-1.jsonl"),
        };
        fixture.ingest(json!({"hook_event_name":"UserPromptSubmit"}));
        fixture.ingest(json!({"hook_event_name":"PreToolUse","tool_name":"Bash",
            "tool_use_id":"long","tool_input":{"command":"sleep 65"}}));
        let state = fixture.ingest(json!({"hook_event_name":"PermissionRequest",
            "tool_name":"Bash","tool_input":{"command":"sleep 65"}}));
        assert_eq!(state.phase, TurnPhase::NeedsInput);
        assert_eq!(
            state.current_turn.unwrap().attention.unwrap().certainty,
            AttentionCertainty::Exact
        );
        fixture
    }

    fn ingest(&self, mut raw: Value) -> TurnState {
        raw["session_id"] = json!("session-1");
        raw["prompt_id"] = json!("prompt-1");
        let runtime = self.record.runtime.as_ref().unwrap();
        let event = normalize_provider_hook(AgentKind::Claude, None, &runtime.launch_id, &raw)
            .unwrap()
            .unwrap();
        ingest_event(&self.context, &self.record.id, event)
            .unwrap()
            .turn_state
    }

    fn sample(&self, rule: &str, projection: &str) -> TurnState {
        let runtime = self.record.runtime.as_ref().unwrap();
        let state = controller_state_for_record(&self.context, &self.record).unwrap();
        let sidecar = json!({
            "schema_version":"agent-session.activity-shadow.v1",
            "runtime_id":runtime.launch_id,"runtime_generation":runtime.generation,
            "activity_revision":state.revision,
            "observation":{"observer_version":"claude-agents.v1","rule_id":rule,
                "observed_at":now(),"projection":projection,"disagrees":false}
        });
        fs::write(
            session_dir(&self.context, &self.record.id).join(shadow::SHADOW_FILE),
            serde_json::to_vec(&sidecar).unwrap(),
        )
        .unwrap();
        state_for_view(&self.context, &self.record).unwrap()
    }

    fn denied_result(&self, call: &str) -> Value {
        json!({"type":"user","sessionId":"session-1","promptId":"prompt-1",
            "cwd":self.record.cwd,"isSidechain":false,"toolDenialKind":"user-rejected",
            "message":{"role":"user","content":[{"type":"tool_result",
            "tool_use_id":call,"is_error":true}]}})
    }
}

#[test]
fn claude_answered_approval_shows_work_before_the_long_tool_result() {
    let tmp = tempfile::TempDir::new().unwrap();
    let clock = test_clock::TestClock::freeze();
    let fixture = Approval::open(&tmp);
    clock.advance(Duration::from_secs(2));
    let view = fixture.sample("claude_agents_busy", "working");
    assert_eq!(view.phase, TurnPhase::Working);
    assert_eq!(view.source.kind, SourceKind::ConsoleObservation);
    assert!(view.current_turn.unwrap().attention.is_some());
    assert!(claude_attention::has_permission(&fixture.context, &fixture.record).unwrap());
    assert_eq!(
        controller_state_for_record(&fixture.context, &fixture.record)
            .unwrap()
            .phase,
        TurnPhase::NeedsInput
    );
}

#[test]
fn claude_answered_denial_releases_the_guard_on_continuation() {
    let tmp = tempfile::TempDir::new().unwrap();
    let fixture = Approval::open(&tmp);
    fs::write(
        &fixture.transcript,
        format!("{}\n", fixture.denied_result("long")),
    )
    .unwrap();
    let state = fixture.ingest(json!({"hook_event_name":"PreToolUse","tool_name":"Read",
        "tool_use_id":"next","tool_input":{"file_path":"example"}}));
    assert_eq!(state.phase, TurnPhase::Working);
    assert!(state.current_turn.unwrap().attention.is_none());
    assert!(!claude_attention::has_permission(&fixture.context, &fixture.record).unwrap());
    fixture
        .ingest(json!({"hook_event_name":"PostToolUse","tool_name":"Read","tool_use_id":"next"}));
    fixture.ingest(json!({"hook_event_name":"PreToolUse","tool_name":"Bash",
        "tool_use_id":"long","tool_input":{"command":"sleep 65"}}));
    super::in_flight_tool::check(&fixture.context, &fixture.record, None);
}

#[test]
fn open_dialog_survives_a_cached_busy_sample_and_a_live_permission_wait() {
    let tmp = tempfile::TempDir::new().unwrap();
    let clock = test_clock::TestClock::freeze();
    let fixture = Approval::open(&tmp);
    // A listing cached at request time cannot report a later decision.
    assert_eq!(
        fixture.sample("claude_agents_busy", "working").phase,
        TurnPhase::NeedsInput
    );
    clock.advance(Duration::from_secs(16));
    let view = fixture.sample("claude_agents_waiting_permission_prompt", "needs_input");
    assert_eq!(view.phase, TurnPhase::NeedsInput);
    assert!(claude_attention::has_permission(&fixture.context, &fixture.record).unwrap());
}

#[test]
fn parallel_results_and_foreign_transcript_rows_do_not_release_a_dialog() {
    let tmp = tempfile::TempDir::new().unwrap();
    let fixture = Approval::open(&tmp);
    let mut other_turn = fixture.denied_result("long");
    other_turn["promptId"] = json!("earlier");
    let mut child = fixture.denied_result("long");
    child["isSidechain"] = json!(true);
    let mut other_session = fixture.denied_result("long");
    other_session["sessionId"] = json!("other");
    fs::write(
        &fixture.transcript,
        format!(
            "{}\n{other_turn}\n{child}\n{other_session}\n{}",
            fixture.denied_result("parallel"),
            fixture.denied_result("long")
        ),
    )
    .unwrap();
    for hook in ["PreToolUse", "PostToolUseFailure"] {
        let state = fixture.ingest(json!({"hook_event_name":hook,"tool_name":"Bash",
            "tool_use_id":"parallel","tool_input":{"command":"pwd"}}));
        assert_eq!(state.phase, TurnPhase::NeedsInput);
        assert!(claude_attention::has_permission(&fixture.context, &fixture.record).unwrap());
    }
}

#[test]
fn subagent_result_cannot_settle_the_parent_call_or_hide_its_result() {
    let tmp = tempfile::TempDir::new().unwrap();
    let _clock = test_clock::TestClock::freeze();
    let fixture = Approval::open(&tmp);
    let mut result = json!({"hook_event_name":"PostToolUse","tool_name":"Bash",
        "agent_id":"child","tool_use_id":"long"});
    let child = fixture.ingest(result.clone());
    assert_eq!(child.phase, TurnPhase::NeedsInput);
    assert!(claude_attention::has_permission(&fixture.context, &fixture.record).unwrap());
    result.as_object_mut().unwrap().remove("agent_id");
    assert_eq!(fixture.ingest(result).phase, TurnPhase::Working);
}

#[test]
fn late_error_result_requires_main_thread_progress_and_preserves_other_approvals() {
    let tmp = tempfile::TempDir::new().unwrap();
    let fixture = Approval::open(&tmp);
    fixture.ingest(json!({"hook_event_name":"PreToolUse","tool_name":"Write",
        "tool_use_id":"second","tool_input":{"file_path":"example"}}));
    fixture.ingest(
        json!({"hook_event_name":"PermissionRequest","tool_name":"Write",
        "tool_input":{"file_path":"example"}}),
    );
    let started = fixture.ingest(json!({"hook_event_name":"PreToolUse","tool_name":"Read",
        "tool_use_id":"next","tool_input":{"file_path":"example"}}));
    assert_eq!(
        started
            .current_turn
            .unwrap()
            .attention
            .unwrap()
            .pending_count,
        2
    );
    fs::write(
        &fixture.transcript,
        format!("{}\n", fixture.denied_result("long")),
    )
    .unwrap();
    let child = fixture.ingest(json!({"hook_event_name":"PostToolUse","tool_name":"Read",
        "tool_use_id":"child-call","agent_id":"child"}));
    assert_eq!(
        child.current_turn.unwrap().attention.unwrap().pending_count,
        2
    );
    let next = fixture.ingest(json!({"hook_event_name":"PostToolUse","tool_name":"Read",
        "tool_use_id":"next"}));
    assert_eq!(next.phase, TurnPhase::NeedsInput);
    let remaining = next.current_turn.unwrap().attention.unwrap();
    assert_eq!(remaining.pending_count, 1);
    assert_eq!(remaining.extra["tool_name"], "Write");
    assert!(claude_attention::has_permission(&fixture.context, &fixture.record).unwrap());
}

#[test]
fn busy_approval_view_does_not_change_interrupt_settlement() {
    let tmp = tempfile::TempDir::new().unwrap();
    let clock = test_clock::TestClock::freeze();
    let fixture = Approval::open(&tmp);
    clock.advance(Duration::from_secs(2));
    assert_eq!(
        fixture.sample("claude_agents_busy", "working").phase,
        TurnPhase::Working
    );
    let stopped =
        fixture.ingest(json!({"hook_event_name":"Interrupt","reason":"permission_denied"}));
    assert!(stopped.current_turn.unwrap().attention.is_none());
    assert!(stopped.last_turn.is_none());
    let settled =
        fixture.ingest(json!({"hook_event_name":"Notification","notification_type":"idle_prompt"}));
    assert_eq!(settled.phase, TurnPhase::Waiting);
    assert_eq!(settled.last_turn.unwrap().outcome, "interrupted");
}

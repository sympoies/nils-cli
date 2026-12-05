use super::*;
use pretty_assertions::{assert_eq, assert_ne};

fn ingest_turn(
    context: &CliContext,
    record: &SessionRecord,
    kind: TurnEventKind,
    turn: &str,
    id: &str,
) -> ActivityResult {
    let mut input = event(kind, id);
    input.runtime_id = record.runtime.as_ref().unwrap().launch_id.clone();
    input.provider = record.agent.clone();
    input.provider_turn_id = Some(turn.to_string());
    ingest_event(context, &record.id, input).expect("ingest turn evidence")
}

fn stopped_turn(context: &CliContext, record: &SessionRecord, turn: &str) -> TurnState {
    ingest_turn(context, record, TurnEventKind::TurnStarted, turn, "start");
    ingest_turn(context, record, TurnEventKind::Progress, turn, "progress");
    ingest_turn(context, record, TurnEventKind::StopObserved, turn, "stop").turn_state
}

#[test]
fn unmatched_completion_preserves_stop_presentation_until_accepted_work() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session(&tmp);
    activate_runtime(&context, &created.record).unwrap();
    let stopped = stopped_turn(&context, &created.record, "A");
    let projected_a = stopped
        .current_turn
        .as_ref()
        .unwrap()
        .provider_turn_id
        .clone();
    assert!(projected_a.is_some());
    assert_ne!(projected_a.as_deref(), Some("A"));
    assert_eq!(
        stopped.semantic_event.as_ref().unwrap().kind,
        "stop_observed"
    );
    assert_eq!(
        stopped.diagnostic.as_ref().unwrap().reason,
        "completion_evidence_pending"
    );
    let mut late = event(TurnEventKind::TurnCompleted, "late-B");
    late.runtime_id = created.record.runtime.as_ref().unwrap().launch_id.clone();
    late.provider_turn_id = Some("B".to_string());
    let received = ingest_event(&context, &created.record.id, late.clone()).unwrap();
    let mut expected = stopped.clone();
    expected
        .extra
        .insert("ignored_non_open_completions".into(), json!(1));
    assert_eq!(received.turn_state, expected);
    let accepted =
        read_document(&session_dir(&context, &created.record.id).join(ACTIVITY_FILE)).unwrap();
    assert_eq!(
        accepted.last_provider_event_kind,
        Some(TurnEventKind::StopObserved)
    );
    assert_eq!(accepted.last_provider_event_turn_id, projected_a);
    assert_eq!(
        accepted.last_event_at.as_deref(),
        Some(
            stopped
                .semantic_event
                .as_ref()
                .unwrap()
                .observed_at
                .as_str()
        )
    );
    let duplicate = ingest_event(&context, &created.record.id, late).unwrap();
    assert!(duplicate.duplicate);
    assert_eq!(duplicate.turn_state, expected);
    let journal =
        fs::read_to_string(session_dir(&context, &created.record.id).join(ACTIVITY_JOURNAL_FILE))
            .unwrap();
    assert!(
        journal.contains("late-B"),
        "unapplied receipt stays journaled"
    );

    let progress = ingest_turn(
        &context,
        &created.record,
        TurnEventKind::Progress,
        "A",
        "fresh-progress",
    );
    assert_eq!(progress.turn_state.phase, TurnPhase::Working);
    assert!(progress.turn_state.diagnostic.is_none());
    assert_eq!(progress.turn_state.semantic_event.unwrap().kind, "progress");
    let completed = ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnCompleted,
        "A",
        "matching-completion",
    );
    assert_eq!(completed.turn_state.phase, TurnPhase::Waiting);
    assert!(completed.turn_state.current_turn.is_none());
}

#[test]
fn late_old_completion_preserves_newer_work_and_stop_candidate() {
    for provider in [AgentKind::Codex, AgentKind::Claude] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, created) = test_session_for_agent(&tmp, provider);
        activate_runtime(&context, &created.record).unwrap();
        ingest_turn(
            &context,
            &created.record,
            TurnEventKind::TurnStarted,
            "A",
            "start-A",
        );
        // Starting B closes A as interrupted; a late A cannot close B.
        let working = ingest_turn(
            &context,
            &created.record,
            TurnEventKind::TurnStarted,
            "B",
            "start-B",
        )
        .turn_state;
        let late = ingest_turn(
            &context,
            &created.record,
            TurnEventKind::TurnCompleted,
            "A",
            "late-A-working",
        );
        let mut expected = working.clone();
        expected
            .extra
            .insert("ignored_non_open_completions".into(), json!(1));
        assert_eq!(late.turn_state, expected);
        let mut stop = event(TurnEventKind::StopObserved, "stop-B");
        stop.runtime_id = created.record.runtime.as_ref().unwrap().launch_id.clone();
        stop.provider = created.record.agent.clone();
        stop.provider_turn_id = Some("B".to_string());
        stop.completion_candidate = provider == AgentKind::Claude;
        let stopped = ingest_event(&context, &created.record.id, stop)
            .unwrap()
            .turn_state;
        let path = session_dir(&context, &created.record.id).join(ACTIVITY_FILE);
        let mut snapshot = read_document(&path).unwrap();
        if let Some(pending) = snapshot.pending_completion.as_mut() {
            // Hold the quiet window open so this tests rejection, not elapsed time.
            pending.received_at = "2099-01-01T00:00:00Z".to_string();
            write_document(&path, &mut snapshot).unwrap();
        }
        let pending = snapshot.pending_completion;
        let late = ingest_turn(
            &context,
            &created.record,
            TurnEventKind::TurnCompleted,
            "A",
            "late-A-stopped",
        );
        let mut expected = stopped.clone();
        expected
            .extra
            .insert("ignored_non_open_completions".into(), json!(2));
        assert_eq!(late.turn_state, expected);
        assert_eq!(
            serde_json::to_value(read_document(&path).unwrap().pending_completion).unwrap(),
            serde_json::to_value(pending).unwrap()
        );
    }
}

#[test]
fn claude_idle_after_stop_reconciles_changed_prompt_without_new_start() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    activate_runtime(&context, &created.record).unwrap();
    stopped_turn(&context, &created.record, "A");
    let mut stop = event(TurnEventKind::StopObserved, "qualifying-stop");
    stop.runtime_id = created.record.runtime.as_ref().unwrap().launch_id.clone();
    stop.provider = "claude".to_string();
    stop.provider_turn_id = Some("A".to_string());
    stop.completion_candidate = true;
    let stopped = ingest_event(&context, &created.record.id, stop)
        .unwrap()
        .turn_state;
    let path = session_dir(&context, &created.record.id).join(ACTIVITY_FILE);
    let mut document = read_document(&path).unwrap();
    document.pending_completion.as_mut().unwrap().received_at = "2099-01-01T00:00:00Z".to_string();
    write_document(&path, &mut document).unwrap();
    let projected_a = stopped
        .current_turn
        .as_ref()
        .unwrap()
        .provider_turn_id
        .clone();
    assert!(projected_a.is_some());
    assert_ne!(projected_a.as_deref(), Some("A"));
    // Metadata projected from Stop(A), then idle_prompt(B) after local /compact.
    // No transcript, command content, or synthetic turn_started(B) is required.
    let completed = ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnCompleted,
        "B",
        "idle-B",
    );
    assert_eq!(completed.turn_state.phase, TurnPhase::Waiting);
    assert!(completed.turn_state.current_turn.is_none());
    let last = completed.turn_state.last_turn.as_ref().unwrap();
    assert_eq!(last.provider_turn_id, projected_a);
    assert_ne!(last.provider_turn_id.as_deref(), Some("B"));
    assert_eq!(last.outcome, "completed");
    assert!(completed.turn_state.diagnostic.is_none());
    assert_eq!(
        state_for_view(&context, &created.record).unwrap().phase,
        TurnPhase::Waiting
    );
}

#[test]
fn claude_changed_prompt_completion_requires_stop_without_new_work_or_attention() {
    for boundary in ["no-stop", "progress", "new-start", "attention"] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
        activate_runtime(&context, &created.record).unwrap();
        ingest_turn(
            &context,
            &created.record,
            TurnEventKind::TurnStarted,
            "A",
            "start",
        );
        if boundary != "no-stop" {
            ingest_turn(
                &context,
                &created.record,
                TurnEventKind::StopObserved,
                "A",
                "stop",
            );
        }
        match boundary {
            "progress" => {
                ingest_turn(
                    &context,
                    &created.record,
                    TurnEventKind::Progress,
                    "A",
                    "continued",
                );
            }
            "new-start" => {
                ingest_turn(
                    &context,
                    &created.record,
                    TurnEventKind::TurnStarted,
                    "C",
                    "start-C",
                );
            }
            "attention" => {
                let mut attention = event(TurnEventKind::AttentionRequested, "attention");
                attention.runtime_id = created.record.runtime.as_ref().unwrap().launch_id.clone();
                attention.provider = "claude".to_string();
                attention.provider_turn_id = Some("A".to_string());
                attention.attention_id = Some("pending".to_string());
                attention.attention_kind = Some("approval".to_string());
                ingest_event(&context, &created.record.id, attention).unwrap();
                ingest_turn(
                    &context,
                    &created.record,
                    TurnEventKind::StopObserved,
                    "A",
                    "stop-with-attention",
                );
            }
            _ => {}
        }
        let before = activity_status(&context, &created.record.id)
            .unwrap()
            .turn_state;
        let late = ingest_turn(
            &context,
            &created.record,
            TurnEventKind::TurnCompleted,
            "B",
            "idle-B",
        );
        let mut expected = before;
        expected
            .extra
            .insert("ignored_non_open_completions".into(), json!(1));
        assert_eq!(late.turn_state, expected, "{boundary}");
    }
}

#[test]
fn claude_changed_prompt_completion_retains_runtime_and_conversation_fences() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    activate_runtime(&context, &created.record).unwrap();
    let stopped = stopped_turn(&context, &created.record, "A");
    for boundary in ["runtime", "conversation", "missing-conversation"] {
        let mut late = event(TurnEventKind::TurnCompleted, boundary);
        late.runtime_id = created.record.runtime.as_ref().unwrap().launch_id.clone();
        late.provider = "claude".to_string();
        late.provider_turn_id = Some("B".to_string());
        match boundary {
            "runtime" => late.runtime_id = "previous-runtime".to_string(),
            "conversation" => late.provider_session_id = Some("another-conversation".to_string()),
            _ => late.provider_session_id = None,
        }
        assert!(
            ingest_event(&context, &created.record.id, late).is_err(),
            "{boundary}"
        );
        assert_eq!(
            activity_status(&context, &created.record.id)
                .unwrap()
                .turn_state,
            stopped
        );
    }
}

#[test]
fn claude_unannounced_later_turn_completes_after_stale_stop() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    activate_runtime(&context, &created.record).unwrap();
    ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnStarted,
        "A",
        "start-A",
    );
    let mut stop = event(TurnEventKind::StopObserved, "stop-A");
    stop.runtime_id = created.record.runtime.as_ref().unwrap().launch_id.clone();
    stop.provider = "claude".into();
    stop.provider_turn_id = Some("A".into());
    stop.completion_candidate = true;
    ingest_event(&context, &created.record.id, stop).unwrap();
    let working = ingest_turn(
        &context,
        &created.record,
        TurnEventKind::Progress,
        "B",
        "progress-B",
    );
    assert_eq!(working.turn_state.phase, TurnPhase::Working);
    ingest_turn(
        &context,
        &created.record,
        TurnEventKind::StopObserved,
        "B",
        "stop-B",
    );
    let completed = ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnCompleted,
        "B",
        "complete-B",
    );
    assert_eq!(completed.turn_state.phase, TurnPhase::Waiting);
    let args = crate::send_guard::GuardArgs {
        require_idle: true,
        ..Default::default()
    };
    let proof = std::cell::RefCell::new(None);
    let guard = crate::send_guard::Admission {
        stopped_idle: &proof,
        context: &context,
        record: &created.record,
        args: &args,
        tmux_bin: Path::new("unused"),
        verify_composer: false,
        deadline: std::time::Instant::now() + Duration::from_secs(60),
    };
    guard
        .idle_at("admission", jiff::Timestamp::now())
        .expect("guard admits completed turn");
}

#[test]
fn claude_later_progress_or_resumed_open_turn_stays_working() {
    for resumed in [false, true] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
        activate_runtime(&context, &created.record).unwrap();
        stopped_turn(&context, &created.record, "A");
        let later = ingest_turn(
            &context,
            &created.record,
            TurnEventKind::Progress,
            "B",
            "later",
        );
        assert_eq!(later.turn_state.phase, TurnPhase::Working);
        if resumed {
            ingest_turn(
                &context,
                &created.record,
                TurnEventKind::Progress,
                "A",
                "resumed-A",
            );
            let late = ingest_turn(
                &context,
                &created.record,
                TurnEventKind::TurnCompleted,
                "B",
                "late-B",
            );
            assert_eq!(late.turn_state.phase, TurnPhase::Working);
            assert_eq!(
                serde_json::to_value(activity_status(&context, &created.record.id).unwrap())
                    .unwrap()["turn_state"]["ignored_non_open_completions"],
                1
            );
        }
    }
}

#[test]
fn claude_previously_seen_turn_cannot_close_stopped_open_turn() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    activate_runtime(&context, &created.record).unwrap();
    ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnStarted,
        "B",
        "old-B",
    );
    ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnStarted,
        "A",
        "start-A",
    );
    ingest_turn(
        &context,
        &created.record,
        TurnEventKind::StopObserved,
        "A",
        "stop-A",
    );
    // Simulate the bounded journal rotating out B while last_turn retains it.
    let journal = session_dir(&context, &created.record.id).join(ACTIVITY_JOURNAL_FILE);
    let retained: Vec<_> = fs::read_to_string(&journal)
        .unwrap()
        .lines()
        .filter(|line| !line.contains("old-B"))
        .map(str::to_owned)
        .collect();
    fs::write(&journal, format!("{}\n", retained.join("\n"))).unwrap();
    ingest_turn(
        &context,
        &created.record,
        TurnEventKind::Progress,
        "B",
        "late-progress-B",
    );
    let late = ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnCompleted,
        "B",
        "late-completion-B",
    );
    assert_eq!(late.turn_state.phase, TurnPhase::Working);
}

#[test]
fn claude_unannounced_turn_without_progress_completes_after_stop() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    activate_runtime(&context, &created.record).unwrap();
    ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnStarted,
        "A",
        "start-A",
    );
    ingest_turn(
        &context,
        &created.record,
        TurnEventKind::StopObserved,
        "A",
        "stop-A",
    );
    ingest_turn(
        &context,
        &created.record,
        TurnEventKind::StopObserved,
        "B",
        "stop-B",
    );
    let completed = ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnCompleted,
        "B",
        "complete-B",
    );
    assert_eq!(completed.turn_state.phase, TurnPhase::Waiting);
}

#[test]
fn claude_two_unannounced_turns_complete_after_stops() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    activate_runtime(&context, &created.record).unwrap();
    for (kind, turn, key) in [
        (TurnEventKind::TurnStarted, "A", "start-A"),
        (TurnEventKind::StopObserved, "A", "stop-A"),
        (TurnEventKind::Progress, "B", "progress-B"),
        (TurnEventKind::StopObserved, "B", "stop-B"),
        (TurnEventKind::Progress, "C", "progress-C"),
        (TurnEventKind::StopObserved, "C", "stop-C"),
    ] {
        ingest_turn(&context, &created.record, kind, turn, key);
    }
    let completed = ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnCompleted,
        "C",
        "complete-C",
    );
    assert_eq!(completed.turn_state.phase, TurnPhase::Waiting);
}

#[test]
fn claude_later_turn_cannot_bypass_attention_or_other_stop() {
    for boundary in ["attention", "no-stop", "other-stop"] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
        activate_runtime(&context, &created.record).unwrap();
        ingest_turn(
            &context,
            &created.record,
            TurnEventKind::TurnStarted,
            "A",
            "start-A",
        );
        if boundary == "attention" {
            let mut attention = event(TurnEventKind::AttentionRequested, "question");
            attention.runtime_id = created.record.runtime.as_ref().unwrap().launch_id.clone();
            attention.provider = "claude".into();
            attention.provider_turn_id = Some("A".into());
            attention.attention_id = Some("question".into());
            attention.attention_kind = Some("clarification".into());
            ingest_event(&context, &created.record.id, attention).unwrap();
            ingest_turn(
                &context,
                &created.record,
                TurnEventKind::StopObserved,
                "A",
                "stop-A",
            );
        } else if boundary == "other-stop" {
            ingest_turn(
                &context,
                &created.record,
                TurnEventKind::StopObserved,
                "X",
                "stop-X",
            );
        }
        ingest_turn(
            &context,
            &created.record,
            TurnEventKind::Progress,
            "B",
            "progress-B",
        );
        let result = ingest_turn(
            &context,
            &created.record,
            TurnEventKind::TurnCompleted,
            "B",
            "complete-B",
        );
        assert_ne!(result.turn_state.phase, TurnPhase::Waiting, "{boundary}");
        assert!(result.turn_state.current_turn.is_some(), "{boundary}");
    }
}

#[test]
fn claude_turnless_stop_does_not_authorize_later_completion() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    activate_runtime(&context, &created.record).unwrap();
    ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnStarted,
        "A",
        "start-A",
    );
    let mut stop = event(TurnEventKind::StopObserved, "turnless-stop");
    stop.runtime_id = created.record.runtime.as_ref().unwrap().launch_id.clone();
    stop.provider = "claude".into();
    stop.provider_turn_id = None;
    ingest_event(&context, &created.record.id, stop).unwrap();
    ingest_turn(
        &context,
        &created.record,
        TurnEventKind::Progress,
        "B",
        "progress-B",
    );
    let result = ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnCompleted,
        "B",
        "complete-B",
    );
    assert_eq!(result.turn_state.phase, TurnPhase::Working);
}

#[test]
fn claude_retained_older_turn_cannot_close_stopped_open_turn() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    activate_runtime(&context, &created.record).unwrap();
    for (kind, turn, key) in [
        (TurnEventKind::TurnStarted, "Z", "start-Z"),
        (TurnEventKind::TurnStarted, "Y", "start-Y"),
        (TurnEventKind::TurnStarted, "A", "start-A"),
        (TurnEventKind::StopObserved, "A", "stop-A"),
        (TurnEventKind::Progress, "Z", "late-progress-Z"),
    ] {
        ingest_turn(&context, &created.record, kind, turn, key);
    }
    let result = ingest_turn(
        &context,
        &created.record,
        TurnEventKind::TurnCompleted,
        "Z",
        "late-completion-Z",
    );
    assert_eq!(result.turn_state.phase, TurnPhase::Working);
}

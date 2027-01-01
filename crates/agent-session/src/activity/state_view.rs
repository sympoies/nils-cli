use super::*;
#[path = "claude_quiet.rs"]
pub(crate) mod claude_quiet;
#[path = "completion_uncertainty.rs"]
pub(crate) mod completion_uncertainty;
#[path = "runtime_stopped.rs"]
pub(super) mod runtime_stopped;
#[path = "session_ready.rs"]
mod session_ready;
pub(crate) use session_ready::{
    settle_resumed_starting, settle_starting, settle_starting_observed,
};

pub fn state_for_view(context: &CliContext, record: &SessionRecord) -> Option<TurnState> {
    read_state(context, record, true)
}

/// Runtime activation carries last_turn but clears the semantic event.
/// After a later event, only the original applied receipt proves the source.
pub(crate) fn has_auth_failure(
    context: &CliContext,
    record: &SessionRecord,
    state: &TurnState,
    observed_at: &[&str],
) -> bool {
    let (Some(runtime), Some(event)) = (&record.runtime, &state.semantic_event) else {
        return false;
    };
    if event.kind == "turn_failed"
        && observed_at.contains(&event.observed_at.as_str())
        && state.last_turn.as_ref().is_some_and(|last| {
            last.completed_at == event.observed_at
                && last.provider_failure_kind() == Some("authentication")
        })
    {
        return true;
    }
    let path = session_dir(context, &record.id).join(ACTIVITY_JOURNAL_FILE);
    completion_receipts::retained_entries(&path).is_some_and(|entries| {
        entries.iter().any(|entry| {
            entry.applied == Some(true)
                && entry.event.runtime_id == runtime.launch_id
                && entry.event.provider == record.agent
                && entry.event.source_kind == SourceKind::ProviderHook
                && entry.event.kind == TurnEventKind::TurnFailed
                && matches!(
                    entry.event.failure_reason.as_deref(),
                    Some("authentication" | agent_hook::claude_failure::OAUTH_REVOKED_REASON)
                )
                && observed_at.contains(&entry.received_at.as_str())
        })
    })
}

/// Quiet presentation uncertainty must not deny active tools or expire leases.
pub(crate) fn controller_state_for_record(
    context: &CliContext,
    record: &SessionRecord,
) -> Option<TurnState> {
    read_state(context, record, false)
}

/// Archive intake can run even when activity admission fails. Check both
/// sources of provider identity without requiring a healthy activity journal.
pub(crate) fn archive_provider_matches(
    context: &CliContext,
    record: &SessionRecord,
    agent: AgentKind,
    observed: Option<&str>,
) -> bool {
    let Some(runtime) = &record.runtime else {
        return false;
    };
    if let Some(resume) = &record.provider_resume {
        return resume.provider == agent.as_str() && Some(resume.session_id.as_str()) == observed;
    }
    if agent == AgentKind::Codex
        && let Some(id) = observed
        && crate::codex_app_server::system_ephemeral_raw_session_is_registered(context, record, id)
            .unwrap_or(true)
    {
        return false;
    }
    let path = session_dir(context, &record.id).join(ACTIVITY_FILE);
    if let Ok(document) = read_document(&path)
        && activity_matches_runtime(&document, record)
        && let Some(expected) = document.provider_session_id
    {
        return observed.is_some_and(|id| {
            projected_provider_identifier(&runtime.launch_id, agent, "session", id)
                .is_ok_and(|actual| actual == expected)
        });
    }
    true
}

/// SessionStart settles readiness without appending a turn event. The journal
/// survives runtime changes, even if a later activity snapshot was rebuilt.
pub(crate) fn claude_before_first_turn(context: &CliContext, record: &SessionRecord) -> bool {
    let dir = session_dir(context, &record.id);
    match fs::symlink_metadata(dir.join(ACTIVITY_JOURNAL_FILE)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Ok(meta) if meta.is_file() && meta.len() == 0 => {}
        _ => return false,
    }
    bound_claude_state(context, record).is_some_and(|state| {
        state.current_turn.is_none()
            && state.last_turn.is_none()
            && (matches!(state.phase, TurnPhase::Starting | TurnPhase::Waiting)
                || state
                    .diagnostic
                    .as_ref()
                    .is_some_and(|d| d.reason == "claude_runtime_stopped"))
    })
}

/// Queued terminal admission requires activity bound to the exact Claude conversation.
pub(crate) fn bound_claude_state(
    context: &CliContext,
    record: &SessionRecord,
) -> Option<TurnState> {
    if record.agent != "claude" {
        return None;
    }
    bound_provider_state(context, record)
}

/// Read only evidence bound to the exact runtime and provider conversation.
pub(crate) fn bound_provider_state(
    context: &CliContext,
    record: &SessionRecord,
) -> Option<TurnState> {
    let runtime = record.runtime.as_ref()?;
    let expected = provider_session_for_runtime(record, &runtime.launch_id).ok()??;
    let dir = session_dir(context, &record.id);
    let document = read_document(&dir.join(ACTIVITY_FILE)).ok()?;
    if !activity_matches_runtime(&document, record)
        || document.provider_session_id.as_deref() != Some(expected.as_str())
    {
        return None;
    }
    controller_state_for_record(context, record)
}

fn read_state(context: &CliContext, record: &SessionRecord, quiet: bool) -> Option<TurnState> {
    let dir = session_dir(context, &record.id);
    if let Some(runtime) = record.runtime.as_ref() {
        match runtime_unhealthy_marker(&dir, &runtime.launch_id, runtime.generation) {
            RuntimeUnhealthyStatus::Matching(state) => return Some(*state),
            RuntimeUnhealthyStatus::Pending(marked_at) => {
                return Some(marker_state_from_snapshot(
                    &dir,
                    record,
                    &runtime.launch_id,
                    runtime.generation,
                    &marked_at,
                ));
            }
            RuntimeUnhealthyStatus::Invalid => {
                return Some(marker_state_from_snapshot(
                    &dir,
                    record,
                    &runtime.launch_id,
                    runtime.generation,
                    &runtime.started_at,
                ));
            }
            RuntimeUnhealthyStatus::Absent => {}
        }
    }
    let path = dir.join(ACTIVITY_FILE);
    if !path.is_file() {
        return None;
    }
    match read_document(&path) {
        Ok(mut document)
            if activity_matches_runtime(&document, record)
                && replay_matches_document(&dir, &document) =>
        {
            if crate::claude_structured::is_ours(record) {
                return Some(document.state);
            }
            super::claude_completion::settle_claude_completion(context, record, &mut document);
            super::codex_completion::recover_completed_snapshot(
                &dir.join(ACTIVITY_JOURNAL_FILE),
                &mut document,
            );
            if quiet {
                let at = now();
                if let Some(window) = at.parse().ok().and_then(|at| {
                    claude_quiet::resolution(context, record, &document, &document.state, at)
                }) {
                    window.apply(
                        &mut document.state,
                        TurnPhase::Waiting,
                        claude_quiet::RESOLVED,
                    );
                    document.state.current_turn = None;
                } else {
                    session_ready::project_unverified(record, &mut document.state, &at);
                    completion_uncertainty::project(&mut document.state, &at);
                    super::codex_quiet::project(record, &mut document.state, &at);
                    crate::send_guard::response::project(context, record, &mut document.state);
                    super::shadow::project_claude_observation(context, record, &mut document.state);
                }
            }
            runtime_stopped::project(context, record, &mut document.state);
            if quiet {
                super::in_flight_tool::project(context, record, &mut document);
            }
            Some(document.state)
        }
        Ok(_) | Err(_) => Some(unknown_state_with_reason(
            record,
            "activity_state_unavailable",
        )),
    }
}

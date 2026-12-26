//! Shared idle gate and verified restart for queued Claude account intents.

use std::path::Path;

use crate::claude_account::ClaudeAccountView;
use crate::{CliContext, CliError, SessionRecord, load_session_record, write_session_record};

pub(super) fn blocking_reason(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
    may_restart: bool,
    now: jiff::Timestamp,
) -> Option<&'static str> {
    if !may_restart {
        return Some("self_restart_deferred");
    }
    if let Some(reason) = turn_blocking_reason(context, record, now) {
        return Some(reason);
    }
    match crate::session_status(context, tmux, record).as_str() {
        "running" => None,
        "stopped" => Some("session_stopped"),
        _ => Some("session_status_unknown"),
    }
}

fn turn_blocking_reason(
    context: &CliContext,
    record: &SessionRecord,
    now: jiff::Timestamp,
) -> Option<&'static str> {
    use crate::activity::TurnPhase;
    // A restart would open the bound conversation, not the one shown.
    if crate::conversation::unfollowed::is_unfollowed(context, record) {
        return Some("conversation_switch_unfollowed");
    }
    let Some(state) = crate::activity::state_for_view(context, record)
        .filter(|state| !crate::activity::state_view::claude_quiet::is_resolved(state))
    else {
        return Some("turn_state_unavailable");
    };
    match state.phase {
        TurnPhase::Waiting => pending_work_reason(context, record, state.last_turn.as_ref(), now),
        TurnPhase::Working => Some("turn_busy"),
        TurnPhase::NeedsInput => Some("turn_needs_input"),
        TurnPhase::Starting => Some("turn_starting"),
        TurnPhase::Unknown | TurnPhase::Unresponsive => Some("turn_state_unavailable"),
    }
}

/// Work an idle phase does not show but a restart would drop: a prompt Claude
/// has not reported yet, and background tasks that outlive a completed or interrupted turn.
/// After a failed turn the tasks do not hold the switch, because the current
/// account may be unable to handle their result.
fn pending_work_reason(
    context: &CliContext,
    record: &SessionRecord,
    last: Option<&crate::activity::LastTurn>,
    now: jiff::Timestamp,
) -> Option<&'static str> {
    let turn = last.and_then(|last| last.provider_turn_id.as_deref());
    if crate::send::input_origin::unacknowledged(context, record, turn, now) {
        return Some("input_unacknowledged");
    }
    last.is_some_and(|last| {
        matches!(last.outcome.as_str(), "completed" | "interrupted") && last.has_background_tasks()
    })
    .then_some("background_tasks_running")
}

fn store_reason(
    context: &CliContext,
    record: &mut SessionRecord,
    reason: Option<&str>,
) -> Result<(), CliError> {
    if crate::claude_account::set_next_blocking_reason(record, reason)? {
        write_session_record(context, record)?;
    }
    Ok(())
}

/// Re-read under the record lock instead of re-queuing a discovered nickname:
/// cancellation, replacement and a newer account choice must win over a tick.
pub(crate) fn apply_queued(context: &CliContext, id: &str, tmux: &Path) -> Result<(), CliError> {
    apply_queued_at(context, id, tmux, jiff::Timestamp::now())
}

pub(crate) fn apply_queued_at(
    context: &CliContext,
    id: &str,
    tmux: &Path,
    now: jiff::Timestamp,
) -> Result<(), CliError> {
    // Match the auth-recovery and failover controllers' lock order. A tick
    // that waited for a restart must re-read the intent on the new runtime.
    let _operation =
        crate::coordination::lock_private_store(context, &format!("auth-recovery-{id}.lock"))?;
    let _lock = crate::acquire_session_record_lock(context, id)?;
    let mut record = load_session_record(context, id)?;
    if record.agent != "claude" || !crate::claude_account::has_queued_next(&record) {
        return Ok(());
    }
    crate::session_config_dir::local_claude::ensure_switch_allowed(&record)?;
    if let Some(reason) = blocking_reason(context, &record, tmux, true, now) {
        return store_reason(context, &mut record, Some(reason));
    }
    if crate::claude_account::next_retry_is_deferred(&record, now) {
        return Ok(());
    }
    let prior_reason = crate::claude_account::queued_blocking_reason(&record);
    let attempt = crate::claude_account::preflight_next(&record)
        .and_then(|()| restart_locked(context, &mut record, tmux, now).map(|_| ()));
    if let Err(error) = attempt {
        let reason = error
            .details()
            .and_then(|details| details["cause"].as_str())
            .unwrap_or(error.code());
        // Restart may have persisted stop evidence or a failed resume. Only
        // queued intents retry; retain the current record's lifecycle state.
        let mut current = load_session_record(context, id)?;
        if crate::claude_account::has_queued_next(&current) {
            crate::claude_account::defer_next_retry(&mut current, reason, now)?;
            write_session_record(context, &current)?;
            if prior_reason.as_deref() == Some(reason) {
                return Ok(()); // The daemon warns only when the reason changes.
            }
        }
        return Err(error);
    }
    Ok(())
}

pub(super) fn restart_locked(
    context: &CliContext,
    record: &mut SessionRecord,
    tmux: &Path,
    now: jiff::Timestamp,
) -> Result<(Option<String>, Option<ClaudeAccountView>), CliError> {
    // Credential materialization can take long enough for a new provider
    // turn to start. Never stop based only on the preflight's idle snapshot.
    if let Some(reason) = turn_blocking_reason(context, record, now) {
        store_reason(context, record, Some(reason))?;
        return Ok((
            record
                .runtime
                .as_ref()
                .map(|runtime| runtime.launch_id.clone()),
            crate::claude_account::view_for_record(record),
        ));
    }
    let unanswered = crate::send::input_origin::unanswered(context, record);
    if crate::claude_account::set_next_unanswered_input(record, unanswered)? {
        write_session_record(context, record)?;
    }
    let stopping_at = jiff::Timestamp::now().to_string();
    let result = crate::validate_resume_metadata(record)
        .map(|_| ())
        .and_then(|()| crate::restart::ensure_relaunchable(context, record, tmux))
        .and_then(|()| {
            crate::auto_resume::cancel_for_account_switch_locked(context, &record.id, &stopping_at)
        })
        .and_then(|()| crate::stop_session_runtime_locked(context, record, tmux));
    if let Err(error) = result {
        // Stop may have persisted termination evidence. Retain that evidence
        // when adding the reason, rather than writing the pre-stop snapshot.
        let mut current = load_session_record(context, &record.id)?;
        store_reason(context, &mut current, Some(error.code()))?;
        return Err(error);
    }
    super::resume_after_switch_stop(context, &record.id, tmux)
}

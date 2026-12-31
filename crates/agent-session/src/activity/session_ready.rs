//! Startup readiness shared by provider hooks and observed Codex idle probes.
use std::time::Duration;

use super::*;

/// Only an unchanged startup can settle; no turn completion is invented and
/// the preceding runtime's turn outcome remains intact. Native probes supply the
/// revision they observed before I/O; Claude's SessionStart is itself the event.
pub(crate) fn settle_starting(
    context: &CliContext,
    record: &SessionRecord,
    expected_revision: Option<u64>,
) -> Result<bool, CliError> {
    settle_starting_inner(context, record, expected_revision, None, None)
}

/// Resume recovery must not wait indefinitely behind an activity writer.
pub(crate) fn settle_resumed_starting(
    context: &CliContext,
    record: &SessionRecord,
    expected_revision: u64,
) -> Result<bool, CliError> {
    settle_starting_inner(
        context,
        record,
        Some(expected_revision),
        Some(Duration::from_millis(250)),
        None,
    )
}

/// An observation made outside the lock can go stale while the settle waits
/// behind the activity lock: the acquisition is bounded by the remaining
/// window, and [`revalidate`] re-reads the observation under the lock — taking
/// its own mutexes only briefly — so neither a closed source nor an expired
/// window ever receives the authoritative write. A lock timeout is not a
/// failure here: the caller simply tries again until its window ends.
pub(crate) fn settle_starting_observed(
    context: &CliContext,
    record: &SessionRecord,
    expected_revision: u64,
    window_remaining: Duration,
    revalidate: &dyn Fn() -> bool,
) -> Result<bool, CliError> {
    match settle_starting_inner(
        context,
        record,
        Some(expected_revision),
        Some(window_remaining),
        Some(revalidate),
    ) {
        Err(error) if error.code() == "activity-lock-timeout" => Ok(false),
        outcome => outcome,
    }
}

fn settle_starting_inner(
    context: &CliContext,
    record: &SessionRecord,
    expected_revision: Option<u64>,
    lock_timeout: Option<Duration>,
    revalidate: Option<&dyn Fn() -> bool>,
) -> Result<bool, CliError> {
    let Some(runtime) = record.runtime.as_ref() else {
        return Ok(false);
    };
    let dir = session_dir(context, &record.id);
    let _lock = match lock_timeout {
        Some(timeout) => acquire_lock_with_timeout(&dir, timeout)?,
        None => acquire_lock(&dir)?,
    };
    // The lock wait can outlive the observation: revalidate under the lock
    // before any guard or write reads the document.
    if let Some(revalidate) = revalidate
        && !revalidate()
    {
        return Ok(false);
    }
    if !matches!(
        runtime_unhealthy_marker(&dir, &runtime.launch_id, runtime.generation),
        RuntimeUnhealthyStatus::Absent
    ) {
        return Ok(false);
    }
    let path = dir.join(ACTIVITY_FILE);
    let Ok(mut document) = read_document(&path) else {
        return Ok(false);
    };
    if document.runtime_id != runtime.launch_id
        || document.runtime_generation != runtime.generation
        || !replay_matches_document(&dir, &document)
        || document.state.phase != TurnPhase::Starting
        || document.state.current_turn.is_some()
        || !document.pending_attention.is_empty()
        || document.overflow_attention.is_some()
        || document.pending_journal.is_some()
        || document.pending_completion.is_some()
        || expected_revision.is_some_and(|revision| document.state.revision != revision)
        || (expected_revision.is_some() && pending::event_pending(context, &record.id)?)
    {
        return Ok(false);
    }
    // A fresh, exact-runtime Claude readiness observation supersedes only the
    // carried predecessor's activity quarantine. An auth failure on this
    // runtime already left Starting and cannot enter this transition. Retain
    // the original incident/journal; readiness never claims provider health.
    if record.agent == "claude"
        && let Some(last) = document.state.last_turn.as_mut()
        && last.provider_failure_kind() == Some("authentication")
    {
        last.clear_authentication_failure();
    }
    if let Some(last) = document.state.last_turn.as_mut() {
        last.clear_background_tasks();
    }
    document.state.phase = TurnPhase::Waiting;
    document.state.phase_changed_at = now();
    document.state.revision = document.state.revision.saturating_add(1);
    document.state.source = TurnSource {
        kind: SourceKind::ProviderHook,
        provider: Some(record.agent.clone()),
        confidence: Confidence::Authoritative,
        extra: Map::new(),
    };
    document.state.diagnostic = None;
    write_document(&path, &mut document)?;
    Ok(true)
}

/// Age makes missing provider evidence explicit; it never authorizes input or
/// changes durable history. A later primary idle observation can still settle.
pub(super) fn project_unverified(record: &SessionRecord, state: &mut TurnState, at: &str) {
    if record.agent != "codex"
        || record
            .runtime
            .as_ref()
            .is_none_or(|runtime| runtime.kind != "codex_app_server")
        || state.phase != TurnPhase::Starting
        || state.current_turn.is_some()
        || state.diagnostic.is_some()
    {
        return;
    }
    let (Ok(since), Ok(at)) = (
        state.phase_changed_at.parse::<jiff::Timestamp>(),
        at.parse::<jiff::Timestamp>(),
    ) else {
        return;
    };
    let Ok(deadline) = since.checked_add(jiff::SignedDuration::from_secs(30)) else {
        return;
    };
    if at < deadline {
        return;
    }
    state.phase = TurnPhase::Unknown;
    state.source.confidence = Confidence::Inferred;
    state.diagnostic = Some(ActivityDiagnosticView {
        reason: "codex_startup_idle_unverified".into(),
        extra: Map::new(),
    });
}

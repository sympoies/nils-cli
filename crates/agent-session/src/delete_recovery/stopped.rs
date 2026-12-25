//! Positive proof that one exact session incarnation has stopped. Conditional
//! delete and mailbox transfer share it; callers hold the session record lock.
use super::*;

pub(crate) fn verify_stopped_runtime(
    context: &CliContext,
    record: &SessionRecord,
    expected_incarnation: &str,
    tmux_bin: &Path,
) -> Result<(), CliError> {
    let actual = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.as_str())
        .filter(|incarnation| !incarnation.is_empty());
    if actual != Some(expected_incarnation) {
        return Err(CliError::data(
            "session-incarnation-conflict",
            "session runtime changed before conditional delete",
            Some(json!({
                "id": record.id,
                "expected_session_incarnation": expected_incarnation,
                "actual_session_incarnation": actual,
            })),
        ));
    }

    match session_status(context, tmux_bin, record).as_str() {
        "stopped" => {}
        "running" => return Err(conditional_state_mismatch(record, "running")),
        _ => return Err(conditional_status_unknown(record)),
    }
    ensure_session_deletion_supported(record)?;
    if persisted_tmux_termination_state(record)
        .map_err(|_| conditional_status_unknown(record))?
        .is_some()
    {
        return Err(CliError::runtime(
            "session-termination-in-progress",
            "conditional deletion must recover interrupted termination before removing session state",
            Some(json!({"id": record.id, "action": "retry-delete", "retryable": true})),
        ));
    }
    let prior = persisted_prior_tmux_runtime_identities(record)
        .map_err(|_| conditional_status_unknown(record))?;
    match persisted_tmux_runtime_identity(record).map_err(|_| conditional_status_unknown(record))? {
        Some(identity) => match verify_stopped_tmux_runtime(
            tmux_bin,
            &record.tmux_session,
            &identity,
            DELETE_TERMINATION_VERIFY_TIMEOUT,
        ) {
            Ok(()) => {}
            Err(
                SessionTerminationFailure::StillRunning
                | SessionTerminationFailure::ObservedTmuxRunning(_),
            ) => {
                return Err(conditional_state_mismatch(record, "running"));
            }
            Err(
                SessionTerminationFailure::ProcessStillRunning
                | SessionTerminationFailure::ObservedProcessRunning(_),
            ) => {
                return Err(conditional_state_mismatch(record, "working"));
            }
            Err(_) => return Err(conditional_status_unknown(record)),
        },
        None if runtime_is_proven_never_launched(record) && prior.is_empty() => {}
        None => return Err(conditional_status_unknown(record)),
    }
    if verify_stopped_process_runtimes(&prior, DELETE_TERMINATION_VERIFY_TIMEOUT).is_err() {
        return Err(conditional_status_unknown(record));
    }
    let scan = associated_processes(record, Some(context));
    if !scan.processes.is_empty() {
        return Err(conditional_state_mismatch(record, "working"));
    }
    Ok(())
}

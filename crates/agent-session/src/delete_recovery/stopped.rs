//! Positive proof that one exact session incarnation has stopped. Conditional
//! delete and mailbox transfer share it; callers hold the session record lock.
use super::*;

/// Only a launched runtime can supply these boundaries. Keep construction
/// private so persisted identities alone cannot stand in for verified exit.
pub(crate) struct VerifiedStoppedRuntime {
    current: TmuxRuntimeIdentity,
    prior: Vec<TmuxRuntimeIdentity>,
}

impl From<VerifiedStoppedRuntime> for (TmuxRuntimeIdentity, Vec<TmuxRuntimeIdentity>) {
    fn from(verified: VerifiedStoppedRuntime) -> Self {
        (verified.current, verified.prior)
    }
}

pub(crate) fn verify_stopped_runtime(
    context: &CliContext,
    record: &SessionRecord,
    expected_incarnation: &str,
    tmux_bin: &Path,
) -> Result<(), CliError> {
    observe_stopped_runtime(context, record, expected_incarnation, tmux_bin).map(drop)
}

/// Call under the record lock. A proven failed launch satisfies the existing
/// quiescence check but yields no evidence of a runtime having exited.
pub(crate) fn observe_stopped_runtime(
    context: &CliContext,
    record: &SessionRecord,
    expected_incarnation: &str,
    tmux_bin: &Path,
) -> Result<Option<VerifiedStoppedRuntime>, CliError> {
    let actual = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.as_str())
        .filter(|incarnation| !incarnation.is_empty());
    if actual != Some(expected_incarnation) {
        return Err(CliError::data(
            "session-incarnation-conflict",
            "session runtime does not match the expected incarnation",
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
            "an interrupted termination must be recovered by retrying delete first",
            Some(json!({"id": record.id, "action": "retry-delete", "retryable": true})),
        ));
    }
    let prior = persisted_prior_tmux_runtime_identities(record)
        .map_err(|_| conditional_status_unknown(record))?;
    let current =
        persisted_tmux_runtime_identity(record).map_err(|_| conditional_status_unknown(record))?;
    let never_launched = runtime_is_proven_never_launched(record);
    match &current {
        Some(identity) => match verify_stopped_tmux_runtime(
            tmux_bin,
            &record.tmux_session,
            identity,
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
        None if never_launched && prior.is_empty() => {}
        None => return Err(conditional_status_unknown(record)),
    }
    if verify_stopped_process_runtimes(&prior, DELETE_TERMINATION_VERIFY_TIMEOUT).is_err() {
        return Err(conditional_status_unknown(record));
    }
    let scan = associated_processes(record, Some(context));
    if !scan.processes.is_empty() {
        return Err(conditional_state_mismatch(record, "working"));
    }
    // Failed-launch cleanup can persist an identity before marking the launch
    // failed. Its boundaries still need every check above.
    if never_launched {
        return Ok(None);
    }
    Ok(current.map(|current| VerifiedStoppedRuntime { current, prior }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{TestProcessGroup, create_test_record_id, test_context};
    use pretty_assertions::assert_eq;

    #[test]
    fn only_a_verified_exit_supplies_current_and_prior_identities() {
        let tmp = tempfile::tempdir().unwrap();
        let context = test_context(tmp.path());
        let id = create_test_record_id(&context, AgentKind::Codex, None, None);
        let _lock = acquire_session_record_lock(&context, &id).unwrap();
        let mut record = load_session_record(&context, &id).unwrap();
        let launch = record.runtime.as_ref().unwrap().launch_id.clone();
        let stub = nils_test_support::StubBinDir::new();
        stub.write_exe(
            "tmux",
            "#!/bin/sh\necho \"can't find session: fixture\" >&2\nexit 1\n",
        );
        let tmux = stub.path().join("tmux");
        let observe =
            |record: &SessionRecord| observe_stopped_runtime(&context, record, &launch, &tmux);
        mark_tmux_runtime_never_launched(&mut record);
        assert!(observe(&record).unwrap().is_none());
        record.extra.remove(TMUX_RUNTIME_NEVER_LAUNCHED_KEY);
        assert!(observe(&record).is_err());

        let reaped = || {
            let pane = TestProcessGroup::spawn();
            serde_json::from_value::<TmuxRuntimeIdentity>(json!({
                "launch_id": launch, "session_id": "$7", "pane_id": "%7",
                "pane_pid": pane.pid(), "process_group_id": pane.pid()
            }))
            .unwrap()
        };
        let current = reaped();
        persist_tmux_runtime_identity(&mut record, &current).unwrap();
        mark_tmux_runtime_never_launched(&mut record);
        assert!(observe(&record).unwrap().is_none());
        record.extra.remove(TMUX_RUNTIME_NEVER_LAUNCHED_KEY);

        let prior = vec![reaped()];
        persist_tmux_runtime_identities(&mut record, &current, &prior).unwrap();
        let identities: (_, _) = observe(&record).unwrap().unwrap().into();
        assert_eq!(identities, (current, prior));
    }
}

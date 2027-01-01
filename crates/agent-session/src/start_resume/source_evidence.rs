//! Local Claude and Codex admission and relaunch. A stop step can be stale, a writer cannot.
use super::*;

pub(crate) type StopGaps = std::collections::BTreeSet<&'static str>;
const GAPS: [&str; 5] = [
    "broker-active",
    "freeze-pending",
    "identity-missing",
    "identity-unreadable",
    "pending",
];

pub(crate) fn valid_stop_gaps(value: &Value) -> bool {
    value.as_array().is_some_and(|items| {
        !items.is_empty()
            && items.len() <= GAPS.len()
            && items.iter().enumerate().all(|(i, v)| {
                v.as_str().is_some_and(|s| GAPS.contains(&s)) && !items[..i].contains(v)
            })
    })
}

pub(super) fn report_gaps(data: &mut Value, gaps: &StopGaps) {
    if !gaps.is_empty() {
        data["stop_gaps"] = json!(gaps);
    }
}

pub(super) fn gap_text(data: &Value) -> String {
    match data["stop_gaps"].as_array() {
        Some(gaps) => format!(
            "Incomplete source stop steps (observed only) {}\n",
            gaps.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        None => String::new(),
    }
}

fn unknown() -> CliError {
    refusal("resume-source-unknown")
}

pub(super) fn check_prior(prior: &[TmuxRuntimeIdentity]) -> Result<(), CliError> {
    // The batch verifier spends its budget waiting for exit. Admission
    // only observes each boundary once and never waits out a live writer.
    let started = Instant::now();
    for identity in prior {
        if started.elapsed() >= Duration::from_secs(2) {
            return Err(unknown());
        }
        verify_stopped_process_runtime(identity, Duration::ZERO).map_err(|_| unknown())?;
    }
    Ok(())
}

pub(super) fn observe_sources(
    context: &CliContext,
    records: &[SessionRecord],
    tmux: &Path,
    cwd: &Path,
) -> Result<StopGaps, CliError> {
    let mut gaps = StopGaps::new();
    let cwd = fs::canonicalize(cwd).map_err(|_| unknown())?;
    for record in records {
        if fs::canonicalize(&record.cwd).map_err(|_| unknown())? != cwd {
            return Err(unknown());
        }
        if runtime_is_proven_never_launched(record) {
            prove_stopped(context, record, tmux)?;
            continue;
        }
        match restart::resume_tmux_status(tmux, record) {
            restart::ResumeStatus::Running => return Err(refusal("resume-source-live")),
            restart::ResumeStatus::Unknown { .. } => return Err(unknown()),
            restart::ResumeStatus::Stopped => {}
        }
        let prior = persisted_prior_tmux_runtime_identities(record).map_err(|_| unknown())?;
        check_prior(&prior)?;
        coordination::auth_effects::check_resume_source(context, record, |broker| {
            if broker.session_id != record.id || broker.incarnation.is_empty() {
                return Err(unknown());
            }
            if broker.state != "stopped" {
                if !matches!(broker.state.as_str(), "ready" | "degraded")
                    || coordination::broker::heartbeat_fresh(
                        context,
                        &record.id,
                        &broker.incarnation,
                        broker.heartbeat_epoch,
                    )
                {
                    return Err(refusal("resume-source-live"));
                }
                gaps.insert("broker-active");
            }
            let identity = current_identity(context, record, broker, &mut gaps)?;
            if identity.process_group_id.is_none() && !runtime_is_from_prior_boot(&identity) {
                return Err(unknown());
            }
            verify_stopped_tmux_runtime(tmux, &record.tmux_session, &identity, Duration::ZERO)
                .map_err(|_| unknown())
        })?;
        match persisted_tmux_termination_state(record).map_err(|_| unknown())? {
            Some(TmuxTerminationState::Pending { .. }) => {
                gaps.insert("pending");
            }
            Some(TmuxTerminationState::FreezePending { .. }) => {
                gaps.insert("freeze-pending");
            }
            _ => {}
        }
        auth_incident::recovery::ensure_input_allowed(context, record).map_err(|_| unknown())?;
    }
    Ok(gaps)
}

// A missing identity is never exit evidence. Recover only the private broker's
// exact launch identity, using the same parser and digest as broker enrollment.
fn current_identity(
    context: &CliContext,
    record: &SessionRecord,
    broker: &coordination::BrokerRecord,
    gaps: &mut StopGaps,
) -> Result<TmuxRuntimeIdentity, CliError> {
    let stored = record.extra.get(DELETE_TMUX_IDENTITY_KEY);
    let identity = match persisted_tmux_runtime_identity(record) {
        Ok(Some(identity)) => Some(identity),
        Ok(None) if stored.is_some() => return Err(unknown()), // different launch
        _ => None,
    };
    let Some(value) = &broker.runtime_identity else {
        return identity.ok_or_else(unknown);
    };
    let mut snapshot = record.clone();
    snapshot
        .extra
        .insert(DELETE_TMUX_IDENTITY_KEY.into(), value.clone());
    let proof = coordination_runtime_evidence(context, &snapshot).map_err(|_| unknown())?;
    if proof.identity != *value
        || proof.identity_digest != broker.runtime_identity_digest
        || matches!(proof.status, CoordinationRuntimeStatus::Running)
    {
        return Err(unknown());
    }
    let captured: TmuxRuntimeIdentity =
        serde_json::from_value(proof.identity).map_err(|_| unknown())?;
    if let Some(current) = identity {
        if current != captured {
            // A pending stop may have pinned additional process members since launch.
            if !current.same_runtime_target(&captured)
                || !current.same_process_identity(&captured)
                || captured.process_group_id.is_none() && !runtime_is_from_prior_boot(&captured)
            {
                return Err(unknown());
            }
            verify_stopped_process_runtime(&captured, Duration::ZERO).map_err(|_| unknown())?;
        }
        return Ok(current);
    }
    if let Some(raw) = stored {
        // Partial identity fields must not contradict the independent copy.
        if raw
            .as_object()
            .is_some_and(|fields| fields.iter().any(|(key, v)| value.get(key) != Some(v)))
        {
            return Err(unknown());
        }
        gaps.insert("identity-unreadable");
    } else {
        gaps.insert("identity-missing");
    }
    Ok(captured)
}

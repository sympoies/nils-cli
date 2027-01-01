//! Local participant checks. All record guards stay live through prepare.
use super::*;
use crate::resume_session::evidence::starting::{self, Endpoint, Expected, NotProved};

fn changed() -> CliError {
    CliError::data(
        "session-incarnation-conflict",
        "The requested session changed",
        None,
    )
}
fn unsettled(source: bool) -> CliError {
    let text = if source {
        "Resolve any pending resume. Resume the predecessor successfully and stop it again."
    } else {
        "Resolve any pending resume and verify the successor is running with a matching ready broker."
    };
    CliError::unavailable(
        "handover-evidence-unavailable",
        text,
        Some(serde_json::json!({"cause":"endpoint-unsettled"})),
    )
}
fn order() -> CliError {
    CliError::data(
        "handover-order-invalid",
        "Automatic recovery must be disabled and idle",
        None,
    )
}

pub(super) fn root(record: &SessionRecord) -> Result<(), CliError> {
    if record
        .lineage
        .as_ref()
        .ok_or_else(unavailable)?
        .parent
        .is_some()
    {
        return Err(CliError::usage(
            "role-requires-root",
            "A handover endpoint must be a root",
            None,
        ));
    }
    Ok(())
}

fn automation(p: &Participant<'_>, record: &SessionRecord) -> Result<(), CliError> {
    if !crate::claude_account::queue_is_valid(record) {
        return Err(unavailable());
    }
    if !p.boot_disabled && !p.boot_excluded.contains(&record.id)
        || crate::runtime_environment::boot_recovery::shutdown_mark_armed(record)
        || crate::restart::ensure_not_restarting(p.context, record).is_err()
        || !crate::auto_resume::handover_idle(p.context, record).map_err(|_| unavailable())?
        || !crate::auth_incident::handover_idle(p.context, record).map_err(|_| unavailable())?
        || crate::claude_account::has_queued_next(record)
    {
        return Err(order());
    }
    use crate::codex_account::NextTransitionState;
    match crate::codex_account::next_transition_state(record) {
        NextTransitionState::Invalid => Err(unavailable()),
        NextTransitionState::Pending => Err(order()),
        _ => Ok(()),
    }
}

pub(super) fn starting(
    p: &Participant<'_>,
    op: &Operation,
    locked: &[LockedSessionAuthority],
    bound: bool,
) -> Result<Vec<Endpoint>, CliError> {
    let mut samples = vec![];
    for identity in op
        .endpoints()
        .into_iter()
        .filter(|i| i.machine == p.machine)
    {
        let source = identity == &op.source;
        let authority = locked
            .iter()
            .find(|a| a.record.id == identity.session_id)
            .ok_or_else(unavailable)?;
        let record = &authority.record;
        if record.role.as_deref() != Some("domain-coordinator") {
            return Err(CliError::data(
                "handover-role-invalid",
                "Both endpoints must be domain coordinators",
                None,
            ));
        }
        root(record)?;
        automation(p, record)?;
        let expected = Expected {
            machine: &p.machine,
            session_id: &identity.session_id,
            session_created_at: &identity.session_created_at,
            session_incarnation: &identity.session_incarnation,
        };
        let endpoint =
            starting::check(p.context, authority, &expected).map_err(|reason| match reason {
                NotProved::IdentityMismatch => changed(),
                NotProved::RegistryUnavailable => unavailable(),
                NotProved::RegistryBusy => {
                    CliError::unavailable("coordination-lock-timeout", "The registry is busy", None)
                }
                NotProved::EvidenceMissing | NotProved::EvidenceGap if bound => CliError::unavailable(
                    "handover-evidence-unavailable",
                    "Launch evidence is missing. Both sessions remain locked. Nothing was deleted. Manual reactivation is unavailable.",
                    Some(serde_json::json!({"cause":"missing-evidence"})),
                ),
                _ if bound => unavailable(),
                _ => unsettled(source),
            })?;
        if source {
            crate::delete_recovery::stopped::verify_stopped_runtime(
                p.context,
                record,
                &identity.session_incarnation,
                p.tmux,
            )?;
        }
        samples.push(endpoint);
    }
    Ok(samples)
}

pub(super) fn sample(
    p: &Participant<'_>,
    op: &Operation,
    locked: &[LockedSessionAuthority],
    registry: &coordination::LockedRegistry,
    token: Option<&str>,
    samples: &[Endpoint],
) -> Result<Vec<Runtime>, CliError> {
    if op.source.machine == p.machine
        && let Some(row) = &op.row
        && !row.matches(
            &registry.registry,
            &op.source,
            Some(coordination::now_epoch()),
        )
    {
        return Err(CliError::with_exit_code(
            "lifecycle-changed",
            "The selected source row changed",
            None,
            75,
        ));
    }
    let mut endpoints = samples.iter();
    let mut result = vec![];
    for identity in op.local(&p.machine) {
        let authority = locked
            .iter()
            .find(|a| a.record.id == identity.session_id)
            .ok_or_else(unavailable)?;
        let record = &authority.record;
        let runtime = record.runtime.as_ref().ok_or_else(changed)?;
        if record.created_at != identity.session_created_at
            || runtime.launch_id != identity.session_incarnation
            || runtime.generation == 0
        {
            return Err(changed());
        }
        let source = identity == &op.source;
        let endpoint = source || identity == &op.destination;
        if identity == &op.caller
            && origin(
                p.context,
                &p.machine,
                authority,
                registry,
                token.ok_or_else(super::super::unauthorized)?,
            )? != op.caller
        {
            return Err(super::super::unauthorized());
        }
        let mut sequence = None;
        if endpoint {
            let observed = endpoints.next().ok_or_else(unavailable)?;
            let broker = registry
                .registry
                .brokers
                .get(&record.id)
                .ok_or_else(|| unsettled(source))?;
            if broker.session_id != record.id
                || broker.incarnation != runtime.launch_id
                || broker.generation != runtime.generation
                || broker.resume_evidence.as_ref().map(|l| l.sequence)
                    != Some(observed.carry_sequence)
            {
                return Err(unsettled(source));
            }
            if source {
                if broker.state != "stopped" || !broker.capability_digest.is_empty() {
                    return Err(unsettled(true));
                }
            } else {
                let live = crate::coordination_runtime_evidence(p.context, record)
                    .map_err(|_| unsettled(false))?;
                if live.status != crate::CoordinationRuntimeStatus::Running
                    || broker.runtime_identity.as_ref() != Some(&live.identity)
                    || broker.runtime_identity_digest != live.identity_digest
                    || coordination::mailbox_transfer::require_live(
                        p.context,
                        &registry.registry,
                        record,
                        &runtime.launch_id,
                    )
                    .is_err()
                {
                    return Err(unsettled(false));
                }
            }
            sequence = Some(observed.carry_sequence);
        }
        if let Some(child) = op.child.as_ref().filter(|c| &c.identity == identity) {
            if child.runtime_generation != runtime.generation {
                return Err(changed());
            }
            let l = record.lineage.as_ref().ok_or_else(unavailable)?;
            if !l.parent.as_ref().is_some_and(|a| {
                a.session_id == op.source.session_id
                    && a.session_created_at == op.source.session_created_at
            }) {
                return Err(CliError::data(
                    "lineage-set-parent-forbidden",
                    "The child does not belong to the source",
                    None,
                ));
            }
            if l.parent_revision != child.if_revision {
                return Err(CliError::data(
                    "lineage-revision-conflict",
                    "The child revision changed",
                    Some(serde_json::json!({"current_revision":l.parent_revision})),
                ));
            }
        }
        let (stopped, ready) = if endpoint || identity == &op.caller {
            (
                source,
                identity == &op.destination || identity == &op.caller,
            )
        } else {
            let unknown = || {
                CliError::unavailable(
                    "session-status-unknown",
                    "The child runtime cannot be verified",
                    None,
                )
            };
            let evidence =
                crate::coordination_runtime_evidence(p.context, record).map_err(|_| unknown())?;
            match evidence.status {
                crate::CoordinationRuntimeStatus::Unknown => return Err(unknown()),
                crate::CoordinationRuntimeStatus::Stopped => (true, false),
                crate::CoordinationRuntimeStatus::Running => {
                    let ready = registry.registry.brokers.get(&record.id).is_some_and(|b| {
                        b.generation == runtime.generation
                            && b.runtime_identity.as_ref() == Some(&evidence.identity)
                            && b.runtime_identity_digest == evidence.identity_digest
                    }) && coordination::mailbox_transfer::require_live(
                        p.context,
                        &registry.registry,
                        record,
                        &runtime.launch_id,
                    )
                    .is_ok();
                    (false, ready)
                }
            }
        };
        result.push(Runtime {
            identity: identity.clone(),
            runtime_generation: runtime.generation,
            role: record.role.clone(),
            lifecycle_managed: record
                .extra
                .get("lifecycle_managed")
                .and_then(serde_json::Value::as_bool),
            display_revision: crate::display_metadata::revision(record),
            stopped,
            ready,
            carry_sequence: sequence,
        });
    }
    Ok(result)
}

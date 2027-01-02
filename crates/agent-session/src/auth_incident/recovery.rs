//! Same-account Claude recovery, durably fenced by incident and runtime.
//! A committed `resuming` attempt is never blindly repeated after a crash.
use super::*;
use crate::claude_account::generation::{self, Publication};
use crate::cli::SpecialKey;
use crate::coordination::auth_effects::UnknownOperation;
use crate::delete_recovery::idle;

mod continuation;
#[cfg(test)]
mod continuation_tests;
pub(super) mod deadline;
pub(crate) mod report;
mod verification;
use continuation::Admission;
use verification::{Failure, Verification};

const WAIT_SECONDS: i64 = 30;
const REVOKED_WAIT_SECONDS: i64 = 120;
/// The broker does not offer the publication state this recovery needs.
const CAPABILITY_MISSING: &str = "capability_missing";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    pub schema_version: String,
    pub operation_id: String,
    pub state: String,
    pub started_at_epoch: i64,
    pub deadline_epoch: i64,
    pub polls: u32,
    pub last_reason: Option<String>,
    pub provider_session_id: String,
    pub baseline: Option<Publication>,
    pub replacement: Option<Publication>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verification: Option<Verification>,
    pub new_runtime_incarnation: Option<String>,
    pub new_runtime_generation: Option<u64>,
    pub reread: String,
    pub unknown_in_flight_effects: Vec<UnknownOperation>,
    pub unknown_operation_count: usize,
    pub untracked_effects: String,
    pub replayed: bool,
    /// `submitted`, or `unknown` when a claimed send has no confirmed outcome.
    /// Either value ends this operation's right to send another message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<String>,
}

pub(super) fn active(receipt: &Receipt) -> bool {
    matches!(
        receipt.state.as_str(),
        "waiting_generation"
            | "verifying"
            | "deferred_until_idle"
            | "stopping"
            | "stopped"
            | "resuming"
            | "awaiting_ready"
    )
}

/// After a successful verification, wait for the restart even if the old
/// process finishes the turn that was already in flight at the failure. A turn
/// that began after the incident heals instead (`restart_blocks_health`).
pub(super) fn verified_restart_pending(receipt: &Receipt) -> bool {
    receipt.verification == Some(Verification::Verified) && receipt.state == "deferred_until_idle"
}

/// Whether a verified recovery that waits for its restart still holds back
/// observed health. Only a turn that began after the incident, on the same
/// account with no switch pending, proves the running process is healthy; a
/// turn already in flight at the failure says nothing about it.
pub(super) fn restart_blocks_health(
    incident: &AuthIncident,
    record: &SessionRecord,
    started_at: Option<&str>,
) -> bool {
    if !incident
        .same_account_recovery
        .as_ref()
        .is_some_and(verified_restart_pending)
    {
        return false;
    }
    // Observed health of another runtime says nothing about this recovery.
    if !same_runtime(incident, record) {
        return true;
    }
    // The same check the recovery tick makes, so an incident never settles
    // while its receipt would then end blocked on `binding_or_conversation_changed`.
    let same_account = account_matches(
        record,
        incident.account_nickname.as_deref().unwrap_or_default(),
    );
    !(started_at.is_some_and(|at| began_after(incident, at)) && same_account)
}

/// Still inside the wait window, with nothing to do until the broker offers the
/// publication capability.
pub(super) fn waits_for_capability(receipt: &Receipt) -> bool {
    receipt.state == "waiting_generation"
        && receipt.last_reason.as_deref() == Some(CAPABILITY_MISSING)
}

/// The wait ended while the broker still lacked the publication capability.
pub(super) fn capability_missing(receipt: &Receipt) -> bool {
    receipt.state == "blocked" && receipt.last_reason.as_deref() == Some(CAPABILITY_MISSING)
}

/// A receipt that no longer fences the replacement runtime.
pub(super) fn settled(receipt: &Receipt) -> bool {
    matches!(
        receipt.state.as_str(),
        "runtime_resumed" | "credentials_refreshed"
    )
}

pub(super) fn settle_receipt(receipt: &mut Receipt) {
    if !settled(receipt) {
        receipt.state = "credentials_refreshed".into();
    }
}

/// Whether this incident's same-account recovery receipt fences the runtime.
pub(super) fn fences(incident: &AuthIncident, record: &SessionRecord) -> bool {
    incident.same_account_recovery.as_ref().is_some_and(|r| {
        !settled(r)
            && r.new_runtime_incarnation.as_deref()
                == record.runtime.as_ref().map(|r| r.launch_id.as_str())
            || matches!(r.state.as_str(), "resuming" | "awaiting_ready")
                && record.runtime.as_ref().is_some_and(|runtime| {
                    runtime.generation == incident.runtime_generation.saturating_add(1)
                })
    })
}

/// A later settlement of this runtime's incident, by refreshed credentials or a
/// working turn, supersedes the failed turn it followed, never a newer failure.
fn failure_settled(store: &Store, record: &SessionRecord, completed_at: &str) -> bool {
    let Ok(failed_at) = completed_at.parse::<jiff::Timestamp>() else {
        return false;
    };
    store.incidents.iter().any(|i| {
        same_runtime(i, record)
            && i.status == "recovered"
            && matches!(
                i.recovery_result.as_deref(),
                Some("credentials_refreshed" | "healthy")
            )
            && i.recovery_observed_at
                .as_deref()
                .and_then(|at| at.parse::<jiff::Timestamp>().ok())
                .is_some_and(|at| at >= failed_at)
    })
}

/// The caller holds the session lock through input. Incident observation uses
/// that same lock, so quarantine starts at the committed failure boundary.
pub(crate) fn ensure_input_allowed(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<(), CliError> {
    super::failover::ensure_input_allowed(context, record)?;
    if record.agent != "claude" {
        return Ok(());
    }
    let store = read(context, record)?;
    let failed = store
        .incidents
        .iter()
        .any(|i| same_runtime(i, record) && i.status == "auth_failed");
    let pending = store.incidents.iter().any(|i| fences(i, record));
    let failed_activity = crate::activity::state_for_view(context, record).is_some_and(|s| {
        s.last_turn.is_some_and(|t| {
            t.provider_failure_kind() == Some("authentication")
                && !failure_settled(&store, record, &t.completed_at)
        })
    });
    if failed || pending || failed_activity {
        return Err(CliError::runtime(
            "auth-quarantined",
            "the Claude runtime is quarantined after authentication failure",
            Some(serde_json::json!({"id":record.id,"retryable":false,
                "stage":"admission","pasted":false,"submitted":false,
                "reason":"auth_failed","exit":["restart","switch_account"]})),
        ));
    }
    Ok(())
}

pub(crate) fn guard_input(
    context: &CliContext,
    record: &SessionRecord,
    text: Option<&str>,
    keys: &[SpecialKey],
) -> Result<(), CliError> {
    if text.is_some()
        || keys
            .iter()
            .any(|k| matches!(k, SpecialKey::Enter | SpecialKey::Printable(_)))
    {
        ensure_input_allowed(context, record)?;
    }
    Ok(())
}

fn save_receipt(
    context: &CliContext,
    record: &SessionRecord,
    store: &mut Store,
    index: usize,
    receipt: &Receipt,
) -> Result<(), CliError> {
    let previous = &mut store.incidents[index].same_account_recovery;
    if previous.as_ref().is_some_and(|previous| {
        serde_json::to_value(previous).ok() == serde_json::to_value(receipt).ok()
    }) {
        return Ok(());
    }
    *previous = Some(receipt.clone());
    save(context, record, store)
}

fn blocked(receipt: &mut Receipt, reason: &str) {
    receipt.state = "blocked".into();
    receipt.last_reason = Some(reason.into());
}

fn defer_until_idle(receipt: &mut Receipt, cause: &CliError) {
    receipt.state = "deferred_until_idle".into();
    receipt.last_reason = Some(
        cause
            .details()
            .and_then(|details| details["state"].as_str())
            .unwrap_or(cause.code())
            .into(),
    );
}

pub(super) fn account_matches(record: &SessionRecord, account: &str) -> bool {
    crate::claude_account::config_dir_for_runtime(record).is_some()
        && !record.extra.contains_key("claude_account_next")
        && crate::claude_account::view_for_record(record)
            .and_then(|v| v.selected_account)
            .as_deref()
            == Some(account)
}

fn conversation(record: &SessionRecord) -> Option<&str> {
    record
        .provider_resume
        .as_ref()
        .filter(|p| p.provider == "claude")
        .map(|p| p.session_id.as_str())
}

pub(crate) fn tick(
    context: &CliContext,
    expected: &SessionRecord,
    tmux: &Path,
    now: i64,
) -> Result<(), CliError> {
    if expected.agent != "claude" || crate::claude_structured::is_ours(expected) {
        return Ok(());
    }
    // A second daemon can observe the same incident, but cannot own its effects.
    let _operation_lock = crate::coordination::lock_private_store(
        context,
        &format!("auth-recovery-{}.lock", expected.id),
    )?;
    let mut record_lock = Some(crate::acquire_session_record_lock_timed(
        context,
        &expected.id,
        Duration::from_millis(250),
    )?);
    let mut record = crate::load_session_record(context, &expected.id)?;
    crate::ensure_same_session_identity(expected, &record)?;
    crate::coordination::handover::participant::unreserved(context, &record.id)?;
    let mut store = read(context, &record)?;
    // The body below serves only the last matching incident. A newer incident
    // (for example one opened by a failover during a verification read) must
    // not orphan an earlier receipt still waiting on a verdict that may never
    // land, so settle any other interrupted verification the same way the
    // selected one settles below. An in-flight failover still owns its own
    // receipt; its next tick settles it, and this pass follows. A health
    // observation during the read can settle the older incident as recovered
    // before the verdict lands, so the healthy outcome is preserved exactly
    // as the selected path preserves it.
    let selected = store.incidents.iter().rposition(|i| {
        same_runtime(i, &record) && i.status == "auth_failed"
            || i.same_account_recovery.as_ref().is_some_and(active)
    });
    let mut settled_orphan = false;
    for (position, incident) in store.incidents.iter_mut().enumerate() {
        if Some(position) == selected {
            continue;
        }
        let healthy = same_runtime(incident, &record)
            && incident.status == "recovered"
            && incident.recovery_result.as_deref() == Some("healthy");
        let in_flight = incident
            .failover
            .as_ref()
            .is_some_and(failover::Receipt::in_flight);
        let Some(receipt) = incident.same_account_recovery.as_mut() else {
            continue;
        };
        if receipt.state == "verifying"
            && receipt.verification == Some(Verification::Started)
            && !in_flight
        {
            if healthy {
                receipt.state = "recovered_in_place".into();
                receipt.last_reason = None;
            } else {
                receipt.verification = Some(Verification::Failed(Failure::VerificationInterrupted));
                blocked(receipt, Failure::VerificationInterrupted.code());
            }
            settled_orphan = true;
        }
    }
    if settled_orphan {
        save(context, &record, &store)?;
    }
    let Some(mut index) = store.incidents.iter().rposition(|i| {
        same_runtime(i, &record) && i.status == "auth_failed"
            || i.same_account_recovery.as_ref().is_some_and(active)
    }) else {
        return Ok(());
    };
    let incident = store.incidents[index].clone();
    let mut receipt = incident
        .same_account_recovery
        .clone()
        .unwrap_or_else(|| Receipt {
            schema_version: "agent-session.claude-auth-recovery.v1".into(),
            operation_id: uuid::Uuid::new_v4().to_string(),
            state: "waiting_generation".into(),
            started_at_epoch: now,
            deadline_epoch: now.saturating_add(if incident.oauth_revoked {
                REVOKED_WAIT_SECONDS
            } else {
                WAIT_SECONDS
            }),
            polls: 0,
            last_reason: None,
            provider_session_id: conversation(&record).unwrap_or_default().into(),
            baseline: generation::baseline(&record),
            replacement: None,
            verification: None,
            new_runtime_incarnation: None,
            new_runtime_generation: None,
            reread: "unsupported".into(),
            unknown_in_flight_effects: vec![],
            unknown_operation_count: 0,
            untracked_effects: "unknown".into(),
            replayed: false,
            continuation: None,
        });
    let watching_late_publication = receipt.state == "blocked"
        && same_runtime(&incident, &record)
        && (matches!(
            receipt.last_reason.as_deref(),
            Some("publication_deadline" | CAPABILITY_MISSING)
        ) || matches!(receipt.verification, Some(Verification::Failed(_))));
    if !(active(&receipt) || watching_late_publication)
        || incident
            .failover
            .as_ref()
            .is_some_and(failover::Receipt::in_flight)
    {
        return Ok(());
    }
    // Commit identity and deadline before any broker/lifecycle effect.
    save_receipt(context, &record, &mut store, index, &receipt)?;
    let account = incident.account_nickname.as_deref().unwrap_or_default();
    if crate::validate_resume_metadata(&record).is_err() {
        blocked(&mut receipt, "resume_metadata_invalid");
    } else if conversation(&record) != Some(receipt.provider_session_id.as_str())
        || !account_matches(&record, account)
    {
        blocked(&mut receipt, "binding_or_conversation_changed");
    } else if same_runtime(&incident, &record) && incident.status != "auth_failed" {
        if incident.status == "recovered" && incident.recovery_result.as_deref() == Some("healthy")
        {
            receipt.state = "recovered_in_place".into();
            receipt.last_reason = None;
        } else {
            blocked(&mut receipt, "incident_settled");
        }
    } else if !same_runtime(&incident, &record) {
        // Reconcile a launch already persisted before its controller crashed.
        let resumed = record
            .runtime
            .as_ref()
            .is_some_and(|r| r.generation == incident.runtime_generation.saturating_add(1))
            && matches!(receipt.state.as_str(), "resuming" | "awaiting_ready")
            && receipt.verification == Some(Verification::Verified)
            && generation::baseline(&record).as_ref() == receipt.replacement.as_ref();
        if resumed {
            receipt.new_runtime_incarnation = record.runtime.as_ref().map(|r| r.launch_id.clone());
            receipt.new_runtime_generation = record.runtime.as_ref().map(|r| r.generation);
            receipt.state = "awaiting_ready".into();
        } else {
            blocked(&mut receipt, "runtime_superseded");
        }
    } else if receipt.state == "resuming" {
        // A launch may have happened without a durable new runtime identity.
        blocked(&mut receipt, "resume_outcome_unknown");
    } else if receipt
        .baseline
        .as_ref()
        .is_some_and(|b| b.account != account)
    {
        // A runtime launched without publication evidence has no baseline; it
        // adopts the published generation below. Evidence for another account
        // is contradictory and never adopted.
        blocked(&mut receipt, "launch_generation_missing");
    } else if receipt.state == "verifying" {
        // A committed attempt may have reached the provider. Do not repeat it
        // after a daemon interruption or treat it as a successful response.
        let reason = Failure::VerificationInterrupted;
        receipt.verification = Some(Verification::Failed(reason));
        blocked(&mut receipt, reason.code());
    } else if watching_late_publication
        || matches!(
            receipt.state.as_str(),
            "waiting_generation" | "deferred_until_idle"
        )
    {
        if receipt.state == "waiting_generation" {
            if now < receipt.started_at_epoch || now >= receipt.deadline_epoch {
                let reason = if waits_for_capability(&receipt) {
                    CAPABILITY_MISSING
                } else {
                    "publication_deadline"
                };
                blocked(&mut receipt, reason);
            } else {
                receipt.polls = receipt.polls.saturating_add(1);
                receipt.last_reason = Some("newer_publication_pending".into());
            }
        }
        // A transient verification failure only holds inside the wait window.
        let within_wait = receipt.state == "waiting_generation";
        match generation::published(account) {
            Ok(Some(p))
                if receipt
                    .replacement
                    .as_ref()
                    .or(receipt.baseline.as_ref())
                    .is_none_or(|old| p.newer_than(old))
                    || (within_wait
                        && receipt.replacement.as_ref() == Some(&p)
                        && matches!(
                            receipt.verification,
                            Some(Verification::Failed(reason)) if reason.transient()
                        )) =>
            {
                receipt.replacement = Some(p);
                receipt.verification = Some(Verification::Started);
                receipt.state = "verifying".into();
                receipt.last_reason = None;
                save_receipt(context, &record, &mut store, index, &receipt)?;
                // A busy runtime must be free to finish while the provider
                // read is running. The operation lock still owns this attempt.
                drop(record_lock.take());
                let verdict = verification::verify(
                    &session_dir(context, &record.id),
                    receipt.replacement.as_ref().unwrap(),
                );
                record_lock = Some(crate::acquire_session_record_lock_timed(
                    context,
                    &record.id,
                    Duration::from_millis(250),
                )?);
                let current = crate::load_session_record(context, &record.id)?;
                crate::coordination::handover::participant::unreserved(context, &record.id)?;
                if !runtime_matches(&record, &current)
                    || !account_matches(&current, account)
                    || conversation(&current) != Some(receipt.provider_session_id.as_str())
                {
                    return Ok(());
                }
                record = current;
                store = read(context, &record)?;
                let Some(current_index) = store.incidents.iter().rposition(|entry| {
                    entry.incident_id == incident.incident_id
                        && entry.status == "auth_failed"
                        && entry.same_account_recovery.as_ref().is_some_and(|r| {
                            r.operation_id == receipt.operation_id
                                && r.verification == Some(Verification::Started)
                        })
                        && !entry
                            .failover
                            .as_ref()
                            .is_some_and(failover::Receipt::in_flight)
                }) else {
                    return Ok(());
                };
                index = current_index;
                match verdict {
                    Ok(()) => {
                        receipt.verification = Some(Verification::Verified);
                        receipt.state = "deferred_until_idle".into();
                    }
                    Err(reason) => {
                        receipt.verification = Some(Verification::Failed(reason));
                        if within_wait && reason.transient() {
                            // Verify the same publication again on a later tick.
                            receipt.state = "waiting_generation".into();
                            receipt.last_reason = Some(reason.code().into());
                        } else {
                            blocked(&mut receipt, reason.code());
                        }
                    }
                }
            }
            Err(e) if receipt.state == "waiting_generation" => {
                if e.details().and_then(|d| d["reason"].as_str()) == Some(CAPABILITY_MISSING) {
                    // The broker may still be starting or updating. Give it the
                    // same window as an exact revocation.
                    receipt.last_reason = Some(CAPABILITY_MISSING.into());
                    receipt.deadline_epoch = receipt
                        .started_at_epoch
                        .saturating_add(REVOKED_WAIT_SECONDS);
                } else {
                    receipt.last_reason = Some("publication_unavailable".into());
                }
            }
            _ => {}
        }
    }
    save_receipt(context, &record, &mut store, index, &receipt)?;
    let mut continue_in_place = false;
    if matches!(
        receipt.state.as_str(),
        "deferred_until_idle" | "stopping" | "stopped"
    ) {
        let result = (|| {
            // Revalidate the exact verified publication before stopping,
            // including crash re-entry. A newer one needs its own request.
            if receipt.verification != Some(Verification::Verified)
                || !receipt
                    .replacement
                    .as_ref()
                    .is_some_and(verification::current)
            {
                if receipt.state == "deferred_until_idle" {
                    receipt.last_reason = Some("publication_unavailable".into());
                    return Ok(());
                }
                return Err(error());
            }
            let _fence = crate::restart::auth_recovery::fence(context, &record)?;
            // A runtime that is already stopped has no pane to guard and is
            // resumed at once, as is a committed stop recovered after a crash.
            // For a running pane, always use the shared live Claude idle guard.
            let guard = if crate::session_status(context, tmux, &record) == "stopped" {
                None
            } else {
                match idle::require_running(context, &record, tmux)
                    .and_then(|()| idle::claude::acquire_sampled(context, &record, tmux))
                {
                    Ok(guard) => Some(guard),
                    Err(cause) => {
                        // The idle guard reports an unverified composer identity as
                        // unknown. A confirmed conversation switch explains the hold.
                        if cause.code() == "session-status-unknown"
                            && let Err(switch) = crate::conversation::unfollowed::ensure_followed(
                                context, &record, tmux,
                            )
                        {
                            defer_until_idle(&mut receipt, &switch);
                            return Ok(());
                        }
                        defer_until_idle(&mut receipt, &cause);
                        match continuation::admit(context, &record, tmux, &mut receipt) {
                            Admission::Restart(guard) => Some(guard),
                            admission => {
                                continue_in_place = matches!(admission, Admission::Continue);
                                return Ok(());
                            }
                        }
                    }
                }
            };
            // After a committed stop only the resume is left.
            if receipt.state != "stopped"
                && let Err(cause) = super::ensure_relaunch_opens_shown(context, &record, tmux)
            {
                defer_until_idle(&mut receipt, &cause);
                return Ok(());
            }
            if receipt.state == "deferred_until_idle" {
                receipt.state = "stopping".into();
                receipt.last_reason = None;
                save_receipt(context, &record, &mut store, index, &receipt)?;
            }
            crate::auto_resume::cancel_for_manual_input_locked(
                context,
                &record.id,
                &jiff::Timestamp::now().to_string(),
            )?;
            if let Some(guard) = &guard
                && let Err(cause) = guard.check_before_teardown(tmux, &record)
            {
                defer_until_idle(&mut receipt, &cause);
                return Ok(());
            }
            let _runtime_write = super::runtime_fence::hold();
            crate::runtime_teardown::restart::stop_locked(context, &mut record, tmux)?;
            drop(guard);
            // The process is stopped before taking the final operation snapshot.
            if receipt.state == "stopping" {
                (
                    receipt.unknown_operation_count,
                    receipt.unknown_in_flight_effects,
                ) = crate::coordination::auth_effects::snapshot(context, &record)?;
            }
            receipt.state = "stopped".into();
            save_receipt(context, &record, &mut store, index, &receipt)?;
            crate::restart::auth_recovery::retire(context, &record, tmux)?;
            receipt.state = "resuming".into();
            save_receipt(context, &record, &mut store, index, &receipt)?;
            // Existing lifecycle verifies stopped identity, rematerializes the
            // bound account, and launches only canonical provider resume args.
            crate::resume_session_locked(context, record.clone(), tmux)?;
            record = crate::load_session_record(context, &record.id)?;
            receipt.new_runtime_incarnation = record.runtime.as_ref().map(|r| r.launch_id.clone());
            receipt.new_runtime_generation = record.runtime.as_ref().map(|r| r.generation);
            if !account_matches(&record, account)
                || conversation(&record) != Some(receipt.provider_session_id.as_str())
                || generation::baseline(&record).as_ref() != receipt.replacement.as_ref()
                || record.runtime.as_ref().is_none_or(|r| {
                    r.launch_id == incident.runtime_incarnation
                        || r.generation != incident.runtime_generation.saturating_add(1)
                })
            {
                return Err(error());
            }
            receipt.state = "awaiting_ready".into();
            Ok(())
        })();
        if let Err(cause) = result {
            if let Ok(current) = crate::load_session_record(context, &record.id) {
                if !same_runtime(&incident, &current) {
                    receipt.new_runtime_incarnation =
                        current.runtime.as_ref().map(|r| r.launch_id.clone());
                    receipt.new_runtime_generation = current.runtime.as_ref().map(|r| r.generation);
                }
                record = current;
            }
            blocked(&mut receipt, cause.code());
        }
        save_receipt(context, &record, &mut store, index, &receipt)?;
    }
    if continue_in_place && let Some(lock) = record_lock.take() {
        return continuation::submit(
            context,
            &record,
            &incident.incident_id,
            &receipt,
            lock,
            tmux,
        );
    }
    drop(record_lock);
    if receipt.state == "awaiting_ready" {
        let ready = crate::restart::auth_recovery::ready(context, &record, tmux);
        let _lock = crate::acquire_session_record_lock(context, &record.id)?;
        let current = crate::load_session_record(context, &record.id)?;
        let mut store = read(context, &current)?;
        if !runtime_matches(&record, &current) {
            blocked(&mut receipt, "runtime_superseded");
        } else if ready.is_err() {
            blocked(&mut receipt, "runtime_not_ready");
        } else {
            receipt.state = "runtime_resumed".into();
        }
        // Reloading preserves incidents committed by the replacement runtime.
        if let Some(index) = store
            .incidents
            .iter()
            .position(|i| i.incident_id == incident.incident_id)
        {
            save_receipt(context, &current, &mut store, index, &receipt)?;
        }
    }
    Ok(())
}

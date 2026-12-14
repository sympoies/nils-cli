//! Same-account credential preflight for operator and scheduled Claude rechecks.
//! Publication alone cannot settle the failed resident runtime; only the
//! operator recheck performs the guarded same-account restart it requires.
use super::*;
use crate::claude_account::generation;

const UNCONFIRMED: &str = "the account credentials could not be confirmed; the authentication quarantine was left unchanged";

pub(super) fn refused(record: &SessionRecord, reason: &str) -> CliError {
    CliError::data(
        "claude-account-recheck-refused",
        UNCONFIRMED,
        Some(serde_json::json!({"id":record.id,"reason":reason})),
    )
}

/// A recheck refusal with its fixed recheck `state`. Nothing was restarted.
pub(crate) fn refusal(
    id: &str,
    reason: &str,
    state: &str,
    last_published_at: Option<&str>,
) -> CliError {
    CliError::data(
        "claude-account-recheck-refused",
        UNCONFIRMED,
        Some(serde_json::json!({
            "id": id,
            "reason": reason,
            "state": state,
            "restart_performed": false,
            "last_published_at": last_published_at,
        })),
    )
}

/// The failed resident runtime has not adopted the credentials. `blocking_reason`
/// accompanies only `restart_deferred`.
pub(crate) fn adoption_required(
    id: &str,
    state: &str,
    last_published_at: Option<&str>,
    blocking_reason: Option<&str>,
) -> CliError {
    let mut details = serde_json::json!({
        "id": id,
        "reason": "runtime_adoption_required",
        "state": state,
        "restart_performed": false,
        "last_published_at": last_published_at,
        "next_action": "restart_same_account",
        "credential_materialized": true,
        "runtime_adoption": "unconfirmed",
        "provider_request": "unverified",
    });
    if let Some(reason) = blocking_reason {
        details["blocking_reason"] = reason.into();
    }
    CliError::data(
        "claude-account-recheck-refused",
        "account credentials were materialized, but the failed runtime has not confirmed adoption; preserve any draft and restart on the same account when idle with an empty composer",
        Some(details),
    )
    .with_hint(format!(
        "use `{} restart <session>` after preserving any draft if automatic recovery is no longer eligible; readiness does not prove a successful provider request",
        crate::command_identity::executable()
    ))
}

/// A recovery deferred on the idle guard has no deadline of its own, so a
/// resident that never goes idle would refuse a same-account recheck forever.
/// Only that state expires; every other active state is bounded by its own
/// deadline or by the operation, and always blocks.
const LEASE_SECONDS: i64 = 30 * 60;

fn recovery_blocks_recheck(receipt: &recovery::Receipt, now: i64) -> bool {
    recovery::active(receipt)
        && !(receipt.state == "deferred_until_idle"
            && now >= receipt.started_at_epoch.saturating_add(LEASE_SECONDS))
}

/// Incidents that currently fence input for this runtime: each clause mirrors
/// one input guard, so an incident the guard no longer enforces is not owned.
pub(super) fn quarantining(incident: &AuthIncident, record: &SessionRecord) -> bool {
    let current = same_runtime(incident, record);
    current && incident.status == "auth_failed"
        || incident
            .failover
            .as_ref()
            .is_some_and(|r| r.fences(current, record))
        || recovery::fences(incident, record)
}

/// How a same-account recheck that passed its preflight leaves the quarantine.
/// `last_published_at` is the normalized time of the publication it read.
pub(crate) enum Outcome {
    /// Nothing quarantines this runtime.
    Clear,
    /// Carried predecessor incidents settled as `credentials_refreshed`.
    Released { last_published_at: Option<String> },
    /// The current runtime failed and a strictly newer publication exists for
    /// its launch's account; only a guarded same-account restart adopts it.
    RestartRequired { last_published_at: Option<String> },
}

/// Settle carried predecessor incidents after the selected account passes
/// credential preflight and publication checks. A current failed runtime stays
/// quarantined until lifecycle recovery or observed health. An operation the
/// controller owns is never overridden, and refusal leaves the store unchanged.
/// The scheduled recheck never restarts, so it refuses `runtime_adoption_required`.
pub(crate) fn settle(
    context: &CliContext,
    record: &SessionRecord,
    account: &str,
) -> Result<(), CliError> {
    match evaluate(context, record, account)? {
        Outcome::RestartRequired { last_published_at } => Err(adoption_required(
            &record.id,
            "restart_deferred",
            last_published_at.as_deref(),
            None,
        )),
        Outcome::Clear | Outcome::Released { .. } => Ok(()),
    }
}

/// [`settle`]'s proof, reporting a required restart instead of refusing it.
pub(crate) fn evaluate(
    context: &CliContext,
    record: &SessionRecord,
    account: &str,
) -> Result<Outcome, CliError> {
    let mut store = read(context, record)?;
    let owned: Vec<usize> = (0..store.incidents.len())
        .filter(|&i| quarantining(&store.incidents[i], record))
        .collect();
    if owned.is_empty() {
        return Ok(Outcome::Clear);
    }
    if owned.iter().any(|&i| {
        let incident = &store.incidents[i];
        incident
            .failover
            .as_ref()
            .is_some_and(failover::Receipt::in_flight)
            || incident
                .same_account_recovery
                .as_ref()
                .is_some_and(|r| recovery_blocks_recheck(r, jiff::Timestamp::now().as_second()))
    }) {
        return Err(refusal(
            &record.id,
            "recovery_in_progress",
            "recovery_in_progress",
            None,
        ));
    }
    crate::claude_account::materialize(account)
        .map_err(|e| refusal(&record.id, e.code(), "preflight_refused", None))?;
    // Materialization is never evidence of repair: when the failed launch's
    // publication is known, a newer one must exist for the same account.
    let receipt_baseline = |i: usize| {
        store.incidents[i]
            .same_account_recovery
            .as_ref()
            .and_then(|receipt| receipt.baseline.clone())
    };
    let current_failed = owned
        .iter()
        .any(|&i| same_runtime(&store.incidents[i], record));
    let baseline = if current_failed {
        // A predecessor must never weaken the current failed launch's proof.
        // Its receipt may not exist yet when the first daemon tick is delayed.
        generation::baseline(record).or_else(|| {
            owned
                .iter()
                .copied()
                .filter(|&i| same_runtime(&store.incidents[i], record))
                .find_map(receipt_baseline)
        })
    } else {
        // With carried-only quarantine, the failed predecessor owns the proof;
        // the replacement's publication is not itself evidence of a new fault.
        owned.iter().copied().find_map(receipt_baseline)
    };
    let mut last_published_at = None;
    if let Some(baseline) = baseline {
        let observed = generation::published_observed(account).ok().flatten();
        last_published_at = observed.as_ref().map(|o| o.published_at.clone());
        let published = observed.map(|o| o.publication);
        if published.as_ref() == Some(&baseline) {
            // A complete unchanged publication can still be usable after an
            // auth-typed transient rejection. The broker offers no independent
            // post-failure provider request proof; neither materialization nor
            // its authority auth observation proves adoption by this runtime.
            return Err(CliError::data(
                "claude-account-recheck-refused",
                "the unchanged credentials were materialized, but provider success is unverified; preserve any draft and restart on the same account when idle with an empty composer",
                Some(serde_json::json!({
                    "id": record.id,
                    "reason": "provider_verification_required",
                    "state": "provider_verification_required",
                    "restart_performed": false,
                    "last_published_at": last_published_at,
                    "next_action": "restart_same_account",
                    "credential_materialized": true,
                    "runtime_adoption": "unconfirmed",
                    "provider_request": "unverified",
                })),
            ).with_hint(format!(
                "use `{} restart <session>` after preserving any draft; readiness does not prove a successful provider request",
                crate::command_identity::executable()
            )));
        }
        if !published.is_some_and(|published| published.newer_than(&baseline)) {
            return Err(refusal(
                &record.id,
                "credentials_not_republished",
                "waiting_for_credential_sync",
                last_published_at.as_deref(),
            ));
        }
        if current_failed {
            // Claude Code 2.1.317 has no supported reread acknowledgement in
            // this adapter. A publication cannot prove adoption by the failed
            // resident runtime; a fresh process on the same account adopts it.
            return Ok(Outcome::RestartRequired { last_published_at });
        }
    } else if current_failed {
        // A launch without a publication checkpoint cannot prove that any
        // publication is newer than the one that failed, so it is never
        // restarted on publication alone (a documented contract gap).
        return Err(adoption_required(
            &record.id,
            "provider_verification_required",
            None,
            None,
        ));
    }
    let at = jiff::Timestamp::now().to_string();
    for i in owned {
        let incident = &mut store.incidents[i];
        if let Some(r) = incident.failover.as_mut().filter(|r| r.quarantines()) {
            r.mark_credentials_refreshed();
        }
        if let Some(r) = incident.same_account_recovery.as_mut() {
            recovery::settle_receipt(r);
        }
        incident.status = "recovered".into();
        incident.settle(PATH_CREDENTIAL_RECHECK, "credentials_refreshed", &at);
        incident.recovery_notification = Notification::default();
    }
    save(context, record, &store)?;
    Ok(Outcome::Released { last_published_at })
}

pub(crate) struct CodexSnapshot {
    account: String,
    incident_ids: Vec<String>,
    failure_key: Option<String>,
}

/// Snapshot only incidents belonging to the selected account before a queued
/// Codex repair begins. Later incidents must never be settled by this apply.
pub(crate) fn codex_snapshot(
    context: &CliContext,
    id: &str,
    launch: &str,
) -> Result<Option<CodexSnapshot>, CliError> {
    let _lock = crate::acquire_session_record_lock(context, id)?;
    let record = crate::load_session_record(context, id)?;
    if record.agent != "codex"
        || record.runtime.as_ref().map(|r| r.launch_id.as_str()) != Some(launch)
    {
        return Ok(None);
    }
    let Some(account) = crate::codex_account::selected_account(&record) else {
        return Ok(None);
    };
    let store = read(context, &record)?;
    let ids = store
        .incidents
        .iter()
        .filter(|i| {
            quarantining(i, &record)
                && i.account_nickname.as_deref() == Some(account.as_str())
                && !i
                    .failover
                    .as_ref()
                    .is_some_and(failover::Receipt::in_flight)
                && !i
                    .same_account_recovery
                    .as_ref()
                    .is_some_and(recovery::active)
        })
        .map(|i| i.incident_id.clone())
        .collect::<Vec<_>>();
    Ok((!ids.is_empty()).then_some(CodexSnapshot {
        account,
        incident_ids: ids,
        failure_key: store.last_failure_key,
    }))
}

/// A confirmed live Codex bind settles only the incidents captured before it.
pub(crate) fn settle_codex(
    context: &CliContext,
    id: &str,
    launch: &str,
    account: &str,
    revision: u64,
    snapshot: CodexSnapshot,
) -> Result<(), CliError> {
    if snapshot.account != account {
        return Ok(());
    }
    let _lock = crate::acquire_session_record_lock(context, id)?;
    let record = crate::load_session_record(context, id)?;
    let view = crate::codex_account::view_for_record(&record);
    if record.runtime.as_ref().map(|r| r.launch_id.as_str()) != Some(launch)
        || view.state != "bound"
        || view.selected_account.as_deref() != Some(account)
        || view.applied_runtime_id.as_deref() != Some(launch)
        || view.revision != revision
    {
        return Ok(());
    }
    let mut store = read(context, &record)?;
    if store.last_failure_key != snapshot.failure_key {
        return Err(CliError::runtime(
            "codex-account-recheck-superseded",
            "a newer authentication failure occurred during account recheck",
            None,
        ));
    }
    let at = jiff::Timestamp::now().to_string();
    let mut changed = false;
    for incident in &mut store.incidents {
        if !snapshot.incident_ids.contains(&incident.incident_id)
            || !quarantining(incident, &record)
            || incident.account_nickname.as_deref() != Some(account)
            || incident
                .failover
                .as_ref()
                .is_some_and(failover::Receipt::in_flight)
        {
            continue;
        }
        if let Some(r) = incident.failover.as_mut().filter(|r| r.quarantines()) {
            r.mark_credentials_refreshed();
        }
        incident.status = "recovered".into();
        incident.settle(PATH_CREDENTIAL_RECHECK, "credentials_refreshed", &at);
        incident.recovery_notification = Notification::default();
        changed = true;
    }
    if changed {
        save(context, &record, &store)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "recheck_lease_tests.rs"]
mod lease_tests;

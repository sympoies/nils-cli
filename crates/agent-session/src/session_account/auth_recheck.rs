//! The operator same-account recheck of a failed current Claude runtime: the
//! guarded restart that adopts a strictly newer publication, and the fixed
//! recheck `state` reported for every outcome.

use std::path::Path;

use serde::Serialize;
use serde_json::json;

use super::{ClaudeSwitch, Step};
use crate::auth_incident::recheck::{self, Outcome};
use crate::{CliContext, CliError, SessionRecord, load_session_record};

/// The success result of a recheck that owned an authentication quarantine.
#[derive(Debug, Serialize)]
pub(crate) struct AuthRecheck {
    state: &'static str,
    restart_performed: bool,
    last_published_at: Option<String>,
    runtime_incarnation: Option<String>,
}

impl AuthRecheck {
    pub(super) fn released(
        last_published_at: Option<String>,
        runtime_incarnation: Option<String>,
    ) -> Self {
        Self {
            state: "released",
            restart_performed: false,
            last_published_at,
            runtime_incarnation,
        }
    }
}

/// Admit the restart only through the shared Claude idle gate; otherwise the
/// draft and the runtime stay as they are and nothing is written.
pub(super) fn admit(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
    may_restart: bool,
    last_published_at: &Option<String>,
) -> Result<(), CliError> {
    let now = jiff::Timestamp::now();
    match super::claude_idle::blocking_reason(context, record, tmux, may_restart, now) {
        Some(reason) => Err(recheck::adoption_required(
            &record.id,
            "restart_deferred",
            last_published_at.as_deref(),
            Some(match reason {
                // The session's own runtime is busy running this recheck.
                "self_restart_deferred" => "turn_busy",
                "turn_busy"
                | "turn_needs_input"
                | "turn_starting"
                | "turn_state_unavailable"
                | "input_unacknowledged"
                | "background_tasks_running" => reason,
                _ => "session_status_unknown",
            }),
        )),
        None => Ok(()),
    }
}

/// Run the guarded same-account restart for a recheck the switch admitted.
///
/// The lock order matches the daemon recovery and failover controllers: the
/// session's auth-recovery operation lock, then the record lock. The switch is
/// evaluated again under both, so a controller that acted meanwhile wins; the
/// restart takes the record lock itself and is fenced to `expected`.
pub(super) fn restart(
    context: &CliContext,
    id: &str,
    account: &str,
    expected: &str,
    tmux: &Path,
    may_restart: bool,
    last_published_at: Option<String>,
) -> Result<ClaudeSwitch, CliError> {
    let _operation =
        crate::coordination::lock_private_store(context, &format!("auth-recovery-{id}.lock"))
            .map_err(|error| match error.code() {
                "coordination-lock-timeout" => recheck::refusal(
                    id,
                    "recovery_in_progress",
                    "recovery_in_progress",
                    last_published_at.as_deref(),
                ),
                _ => error,
            })?;
    let (last_published_at, restore) =
        match super::claude_switch_locked(context, id, account, expected, tmux, may_restart, true)?
        {
            Step::Done(switch) => return Ok(*switch),
            Step::Restart {
                last_published_at,
                restore,
            } => (last_published_at, restore),
        };
    let failed = |cause: &str| restart_failed(id, cause, last_published_at.as_deref(), true);
    let replacement = match crate::restart::auth_recovery::same_account(context, id, expected, tmux)
    {
        Ok(replacement) => replacement,
        Err(error) => {
            let mut refusal = match deferred(&error) {
                Some(reason) => recheck::adoption_required(
                    id,
                    "restart_deferred",
                    last_published_at.as_deref(),
                    Some(reason),
                ),
                // Only an error carrying a restart receipt got as far as
                // requesting the provider's exit.
                None => restart_failed(
                    id,
                    error.code(),
                    last_published_at.as_deref(),
                    error.details().is_some_and(|d| d.get("receipt").is_some()),
                ),
            };
            if let Some(original) = restore
                && let Err(restore_error) = restore_queued_switch(context, &original)
            {
                refusal.0.message = format!(
                    "{}. The queued switch may still be cancelled because restoration failed ({}).",
                    refusal.message(),
                    restore_error.code()
                );
            }
            return Err(refusal);
        }
    };
    // Readiness is not release: the replacement must be the restart's own and
    // nothing may still quarantine it. A carried incident settles through the
    // same publication proof; the failed incident keeps its evidence.
    let _record_lock = crate::acquire_session_record_lock(context, id)?;
    let record = load_session_record(context, id)?;
    let current = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.clone());
    if current.is_none() || current != replacement || current.as_deref() == Some(expected) {
        return Err(failed("restart-superseded"));
    }
    match recheck::evaluate(context, &record, account) {
        Ok(Outcome::Clear | Outcome::Released { .. }) => {}
        Ok(Outcome::RestartRequired { .. }) => return Err(failed("runtime_adoption_required")),
        Err(error) => {
            let reason = error
                .details()
                .and_then(|details| details["reason"].as_str())
                .unwrap_or(error.code())
                .to_string();
            return Err(failed(&reason));
        }
    }
    crate::auth_incident::recovery::ensure_input_allowed(context, &record)
        .map_err(|error| failed(error.code()))?;
    Ok(ClaudeSwitch {
        admission_reason: None,
        session_incarnation: current.clone(),
        view: crate::claude_account::view_for_record(&record),
        auth_recheck: Some(AuthRecheck {
            state: "restarted",
            restart_performed: true,
            last_published_at,
            runtime_incarnation: current,
        }),
    })
}

/// A restart refused by its idle, composer or self-hosting admission left the
/// runtime and any draft untouched: that is a deferral, not a failure.
fn deferred(error: &CliError) -> Option<&'static str> {
    let cause = error
        .details()
        .and_then(|details| details["cause"].as_str())
        .unwrap_or_default();
    match error.code() {
        "restart-session-not-idle" if cause.starts_with("send-composer-") => {
            Some("composer_not_empty")
        }
        "restart-session-not-idle" if cause == "send-session-not-idle" => Some("turn_busy"),
        "restart-session-not-idle" if cause == "claude-background-work" => {
            Some("background_tasks_running")
        }
        "restart-session-not-idle" if cause.starts_with("claude-") => Some("turn_busy"),
        "restart-session-not-idle" => Some("turn_state_unavailable"),
        "restart-own-session" | "restart-exit-dialog" => Some("turn_busy"),
        "session-not-running" => Some("session_status_unknown"),
        _ => None,
    }
}

/// A refused restart leaves the queued switch the recheck cancelled for it.
/// The record is written back exactly as it was, but only while the
/// cancellation is its sole change; a stopped or replaced runtime keeps it.
fn restore_queued_switch(context: &CliContext, original: &SessionRecord) -> Result<(), CliError> {
    let _record_lock = crate::acquire_session_record_lock(context, &original.id)?;
    let mut current = load_session_record(context, &original.id)?;
    current.updated_at.clone_from(&original.updated_at);
    if let Some(queued) = original.extra.get("claude_account_next") {
        current
            .extra
            .insert("claude_account_next".into(), queued.clone());
    }
    if serde_json::to_value(&current).ok() == serde_json::to_value(original).ok() {
        crate::write_session_record(context, original)?;
    }
    Ok(())
}

fn restart_failed(
    id: &str,
    cause: &str,
    last_published_at: Option<&str>,
    restart_performed: bool,
) -> CliError {
    CliError::data(
        "claude-account-recheck-refused",
        "the same-account restart did not reach a ready replacement that is free of authentication quarantine; the incident was left unchanged",
        Some(json!({
            "id": id,
            "reason": "same_account_restart_failed",
            "state": "restart_failed",
            "restart_performed": restart_performed,
            "last_published_at": last_published_at,
            "cause": cause,
        })),
    )
    .with_hint(format!(
        "inspect the session with `{} glance {id}`; `cause` names the restart diagnostic",
        crate::command_identity::executable()
    ))
}

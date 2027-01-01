//! Mailbox wakes for agy go through the guarded bridge send.
//!
//! The wake is the body-free prompt that names the recipient's own inbox
//! read. It rides the same single-writer bridge path as a standalone send, so
//! a busy recipient refuses before any write and the idempotency key makes a
//! generation wake at most once.

use std::path::Path;

use serde_json::json;

use super::delivery::Proof;
use crate::coordination::NotificationCandidate;
use crate::send_guard::key::Evidence;
use crate::{CliContext, CliError, SessionRecord, SpecialKey, cli, send_guard};

/// The refusal a claimed wake raises when the bridge refuses before a write.
const NOT_READY: &str = "mailbox-notice-not-ready";

/// What became of one wake attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The wake reached the provider and the generation is submitted.
    Submitted,
    /// The wake may have reached the provider; the claim is retained.
    Retained,
    /// Nothing was written; the generation is retried later.
    Deferred,
}

/// Claims the generation for this recipient while holding its quiescence
/// lock. Called by guarded send after admission and before any prompt.
pub(crate) fn begin(
    context: &CliContext,
    record: &SessionRecord,
    candidate: &NotificationCandidate,
) -> Result<(), CliError> {
    let refused = || CliError::unavailable(NOT_READY, "mailbox notice eligibility changed", None);
    if !candidate.is_agy_wake()
        || record.id != candidate.target_session_id
        || record
            .runtime
            .as_ref()
            .map(|runtime| runtime.launch_id.as_str())
            != Some(candidate.target_incarnation.as_str())
        || record.coordination_mode == cli::CoordinationMode::Off
    {
        return Err(refused());
    }
    let mut guard = crate::coordination::lock_session_quiescence(
        context,
        &candidate.target_session_id,
        &candidate.target_incarnation,
    )?;
    if let Some(condition) = guard.notification_block(false) {
        return Err(CliError::unavailable(
            crate::coordination::NOTIFICATION_NOT_QUIESCENT_CODE,
            "the recipient is not quiescent for a notification",
            Some(json!({"condition":condition})),
        ));
    }
    if !guard.begin_idle_notification_attempt(candidate)? {
        return Err(refused());
    }
    Ok(())
}

/// Each generation of an incarnation has one claim.
fn key(candidate: &NotificationCandidate) -> String {
    format!(
        "mailbox-{}-{}",
        candidate.target_incarnation, candidate.generation
    )
}

/// What the bridge proved about the wake of `candidate`, also after the
/// attempt stopped waiting or its process ended.
pub(crate) fn proof(context: &CliContext, candidate: &NotificationCandidate) -> Option<Proof> {
    let record = crate::load_session_record(context, &candidate.target_session_id).ok()?;
    super::for_record(&record)?;
    if record.runtime.as_ref()?.launch_id != candidate.target_incarnation {
        return None;
    }
    match send_guard::key::load(context, &record, &key(candidate))
        .ok()??
        .evidence
    {
        Evidence::Submitted => Some(Proof::ProviderWork),
        Evidence::BridgePending { token } => super::delivery::read(context, &record, &token),
        _ => None,
    }
}

/// Sends the wake for `candidate` and settles its receipt. Blocking.
pub(crate) fn attempt(
    context: &CliContext,
    tmux: &Path,
    record: &SessionRecord,
    candidate: &NotificationCandidate,
    retry_after_seconds: i64,
) -> Outcome {
    let defer = |reason: &str, detail: Option<&str>| {
        let _ = crate::coordination::defer_notification_with_detail(
            context,
            candidate,
            reason,
            detail,
            retry_after_seconds,
        );
        Outcome::Deferred
    };
    let mut wake = candidate.clone();
    wake.prompt = wake.agy_wake_prompt();
    let Some(prompt) = wake.prompt.clone() else {
        return defer("provider-not-ready", Some("notice-runtime-unavailable"));
    };
    let mut args = crate::send::unguarded_args(
        record.id.clone(),
        Some(prompt),
        vec![SpecialKey::Enter],
        false,
        tmux.to_path_buf(),
    );
    args.guards = send_guard::GuardArgs {
        require_idle: true,
        require_empty_composer: true,
        expect_runtime: Some(wake.target_incarnation.clone()),
        expect_provider_session: record
            .provider_resume
            .as_ref()
            .map(|provider| provider.session_id.clone()),
        idempotency_key: Some(key(&wake)),
        ..Default::default()
    };
    let error = match crate::send::send_mailbox_notice(context, args, &wake) {
        Ok(_) => {
            let _ = crate::coordination::mark_notification_submitted(context, candidate);
            return Outcome::Submitted;
        }
        Err(error) => error,
    };
    // Only a write the bridge may have made is ambiguous. The consumed claim
    // stays, and nothing replays it.
    let written = error
        .details()
        .is_some_and(|details| details["dispatched"] == json!(true));
    if written {
        let _ = crate::coordination::mark_notification_unknown_with_detail(
            context,
            candidate,
            match error.code() {
                code @ ("agy-no-provider-work" | crate::agy::QUOTA_EXHAUSTED) => code,
                _ => "submission-outcome-unknown",
            },
            error.details().and_then(|d| d["resets_at"].as_str()),
        );
        return Outcome::Retained;
    }
    let (reason, detail) = match error.code() {
        "send-session-not-idle" => ("recipient-working", None),
        crate::coordination::NOTIFICATION_NOT_QUIESCENT_CODE => (
            "recipient-coordination-not-quiescent",
            error.details().and_then(|d| d["condition"].as_str()),
        ),
        code => ("provider-not-ready", Some(code)),
    };
    // After a claim nothing reached the provider, so the exact claim is
    // released for a retry; before one, the generation is simply deferred.
    if crate::coordination::mark_notification_known_failure(
        context,
        candidate,
        reason,
        detail,
        retry_after_seconds,
    )
    .unwrap_or(false)
    {
        return Outcome::Deferred;
    }
    defer(reason, detail)
}

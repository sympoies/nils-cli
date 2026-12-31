//! Guarded agy sends dispatch one `session/prompt` through the bridge and
//! never write to the read-only pane.
use super::*;
use crate::agy::{self, SendRefusal};

pub(super) fn deliver(
    context: &CliContext,
    args: cli::SendArgs,
    text: String,
    mut record: SessionRecord,
    tmux_bin: &Path,
    manual_input: &mut ManualInputSection,
    attempt: native::Attempt<'_>,
) -> Result<SendResult, CliError> {
    let observed = record.clone();
    // The admission deadline keeps the production hold budget so a slow guard
    // observation cannot consume a test budget and surface as an observation
    // timeout. The test budget shortens only the provider-evidence wait below.
    let budget = send_submit::HOLD_BUDGET;
    #[cfg(test)]
    let evidence_budget = test_budget::current().unwrap_or(budget);
    #[cfg(not(test))]
    let evidence_budget = budget;
    let mut admission = send_guard::Admission {
        stopped_idle: &Default::default(),
        context,
        record: &observed,
        args: &args.guards,
        tmux_bin,
        verify_composer: false,
        deadline: attempt.started + budget,
    };
    let lock = manual_input
        .record_lock
        .as_ref()
        .expect("input holds record lock");
    let preflight = |result| reply_delivery::checked(context, &record, &args.guards, lock, result);
    admission.check_key()?;
    preflight(admission.check(None, "admission"))?;
    let reload_budget = agy::reload_budget(context, &record)
        .map_err(|error| refused_before_claim(&record, error.code()))?;
    if !reload_budget.is_zero() {
        // Reload while the key is still free. A mailbox wake has only one
        // key, so a refusal after its claim would block it for good.
        let started = Instant::now();
        agy::ready_worker(context, &record).map_err(|refusal| {
            let code = match refusal {
                SendRefusal::LoginExpired => "agy-login-expired",
                SendRefusal::WorkerUnsettled => "agy-worker-unsettled",
                SendRefusal::Busy => "send-session-not-idle",
                SendRefusal::TargetChanged => "send-identity-mismatch",
                _ => "agy-bridge-unavailable",
            };
            refused_before_claim(&record, code)
        })?;
        admission.deadline += started.elapsed();
    }
    let mut delivery = admission.claim_key()?;
    preflight(admission.check(None, "claimed"))?;
    let mut prepared = false;
    prepare_guarded_input(context, &mut record, true, &mut prepared)?;
    record.updated_at = ZonedDateTime::now().timestamp().to_string();
    write_session_record(context, &record)?;
    super::input_origin::record_with_origin(
        context,
        &record,
        &text,
        super::input_origin::Kind::Send,
        if attempt.notification.is_some() {
            Some(&input_origin::Origin::Mailbox)
        } else {
            args.origin.as_ref()
        },
    )?;
    if let Some(key) = &args.guards.receipt_request_id {
        crate::serve::prompt_receipts::evidence::capture_native(context, &record, key, None)?;
    }
    let wait = admission
        .deadline
        .saturating_duration_since(Instant::now())
        .min(evidence_budget)
        + reload_budget;
    match agy::dispatch_prompt(context, &record, &text, wait) {
        Ok(confirmation) => {
            delivery.submitted();
            Ok(SendResult {
                id: record.id,
                tmux_session: record.tmux_session,
                sent_text: true,
                keys: args
                    .keys
                    .iter()
                    .map(|key| key.as_str().to_owned())
                    .collect(),
                submission: Some(send_submit::SubmitReport {
                    outcome: send_submit::SubmitOutcome::Submitted,
                    enter_presses: 0,
                    open_dialog: None,
                }),
                guards: Some(send_guard::GuardReport { atomic: false }),
                native: Some(native::Receipt {
                    transport: "agy_acp",
                    confirmation: confirmation.as_str(),
                }),
                command_dispatched: false,
                claude_ack: None,
            })
        }
        // The bridge wrote nothing: the claim stays reusable.
        Err(SendRefusal::LoginExpired) => {
            Err(refused(&record, "agy-login-expired", "claimed", false))
        }
        Err(SendRefusal::WorkerUnsettled) => {
            Err(refused(&record, "agy-worker-unsettled", "claimed", false))
        }
        Err(SendRefusal::Busy) => Err(refused(&record, "send-session-not-idle", "claimed", false)),
        Err(SendRefusal::TargetChanged) => {
            Err(refused(&record, "send-identity-mismatch", "claimed", false))
        }
        Err(SendRefusal::Unavailable) => {
            Err(refused(&record, "agy-bridge-unavailable", "claimed", false))
        }
        // A terminal response proves the prompt reached the provider.
        // Keep the claim even if the turn produced no agent work.
        Err(SendRefusal::NoProviderWork) => {
            delivery.dispatch();
            Err(refused(&record, "agy-no-provider-work", "submit", true))
        }
        Err(SendRefusal::QuotaExhausted { resets_at }) => {
            delivery.dispatch();
            let mut error = refused(&record, agy::QUOTA_EXHAUSTED, "submit", true);
            if let Some(details) = error.0.details.as_mut() {
                details["resets_at"] = json!(resets_at.and_then(agy::epoch_text));
            }
            Err(error)
        }
        // The prompt may be in the provider; the consumed claim stays.
        Err(SendRefusal::Unconfirmed) => {
            delivery.dispatch();
            Err(refused(&record, "send-native-unconfirmed", "submit", true))
        }
    }
}

/// The key is unclaimed and nothing was written.
fn refused_before_claim(record: &SessionRecord, code: &str) -> CliError {
    let mut error = refused(record, code, "admission", false);
    if let Some(details) = error.0.details.as_mut() {
        details["safe_to_retry"] = json!(true);
    }
    error
}

fn refused(record: &SessionRecord, code: &str, stage: &str, dispatched: bool) -> CliError {
    native::refusal(record, code, stage, dispatched, false)
}

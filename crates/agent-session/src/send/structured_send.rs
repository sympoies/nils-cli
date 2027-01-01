//! Guarded structured sends dispatch one prompt through the bridge and
//! never write to the read-only pane.
use super::*;
use crate::agy;
use crate::structured_runtime::SendRefusal;

pub(super) fn deliver(
    context: &CliContext,
    args: cli::SendArgs,
    text: String,
    mut record: SessionRecord,
    tmux_bin: &Path,
    manual_input: &mut ManualInputSection,
    attempt: native::Attempt<'_>,
) -> Result<SendResult, CliError> {
    let runtime = attempt.structured.expect("structured send preflight");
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
    // A mailbox generation has only one key. Complete provider preparation
    // while it is still free, and extend the deadline only by the reload time.
    let preparation = runtime
        .prepare_send(context, &record)
        .map_err(|code| refused_before_claim(&record, &code))?;
    admission.deadline += preparation.elapsed;
    let mut delivery = admission.claim_key()?;
    preflight(admission.check(None, "claimed")).map_err(|mut error| {
        if crate::claude_structured::is_ours(&record)
            && let Some(details) = error.details_mut()
        {
            details["dispatched"] = json!(false);
        }
        error
    })?;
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
    // A serve claim keeps the token in its own dispatch record.
    let receipt_token = match &args.guards.receipt_request_id {
        Some(key) => {
            crate::serve::prompt_receipts::evidence::capture_native(context, &record, key, None)?
        }
        None => None,
    };
    let wait = admission
        .deadline
        .saturating_duration_since(Instant::now())
        .min(evidence_budget)
        + preparation.evidence_budget;
    let token = match receipt_token {
        Some(token) => Some(token),
        None => delivery.prepare_bridge(&record)?,
    };
    // An interrupted send must leave Unknown. Only an explicit pre-write
    // refusal can restore the negative evidence when the attempt drops.
    delivery.dispatch();
    let mut unwritten = |code| {
        delivery.composer(send_guard::key::Composer::Absent);
        Err(refused(&record, code, "claimed", false))
    };
    match runtime.send(context, &record, &text, wait, token.as_deref()) {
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
                    transport: runtime.transport(),
                    confirmation: confirmation.as_str(),
                }),
                command_dispatched: false,
                claude_ack: None,
            })
        }
        Err(SendRefusal::LoginExpired) => unwritten("agy-login-expired"),
        Err(SendRefusal::WorkerUnsettled) => unwritten("agy-worker-unsettled"),
        Err(SendRefusal::Busy) => unwritten("send-session-not-idle"),
        Err(SendRefusal::TargetChanged) => unwritten("send-identity-mismatch"),
        Err(SendRefusal::Unavailable) => unwritten(runtime.bridge().unavailable),
        // A terminal response proves the prompt reached the provider.
        // Keep the claim even if the turn produced no agent work.
        Err(SendRefusal::NoProviderWork) => {
            Err(refused(&record, runtime.bridge().no_work, "submit", true))
        }
        Err(SendRefusal::QuotaExhausted { resets_at }) => {
            let mut error = refused(&record, agy::QUOTA_EXHAUSTED, "submit", true);
            if let Some(details) = error.0.details.as_mut() {
                details["resets_at"] = json!(resets_at.and_then(agy::epoch_text));
            }
            Err(error)
        }
        // The prompt may be in the provider; the consumed claim stays.
        Err(SendRefusal::Unconfirmed) => {
            let mut error = refused(&record, "send-native-unconfirmed", "submit", true);
            if let Some((_, key)) = token.zip(args.guards.idempotency_key.as_deref()) {
                let launch = record.runtime.as_ref().map_or("", |rt| &rt.launch_id);
                error.0.hint = Some(format!(
                    "Delivery may still be confirmed. Do not resend. Check `agent-session attempt status {} --expect-runtime {} --idempotency-key {} --format json`.",
                    shell_words::quote(&record.id),
                    shell_words::quote(launch),
                    shell_words::quote(key),
                ));
            }
            Err(error)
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

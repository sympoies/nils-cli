//! Guarded app-server sends never write to the TUI composer.
use super::*;
use crate::codex_app_server::prompt_submit::image_input;

#[derive(Debug, Serialize)]
pub(crate) struct Receipt {
    pub(crate) transport: &'static str,
    pub(crate) confirmation: &'static str,
}

pub(super) struct Attempt<'a> {
    pub(super) structured: Option<crate::structured_runtime::Runtime>,
    pub(super) started: Instant,
    pub(super) acknowledged: &'a mut dyn FnMut(&SessionRecord, &str),
    pub(super) terminal_command: bool,
    pub(super) recovery: Option<auto_resume::notice::Recovery>,
    pub(super) notification: Option<&'a crate::coordination::NotificationCandidate>,
}

pub(super) fn deliver(
    context: &CliContext,
    args: cli::SendArgs,
    text: String,
    mut record: SessionRecord,
    tmux_bin: &Path,
    manual_input: &mut ManualInputSection,
    attempt: Attempt<'_>,
) -> Result<SendResult, CliError> {
    let observed = record.clone();
    let budget = send_submit::HOLD_BUDGET;
    #[cfg(test)]
    let budget = test_budget::current().unwrap_or(budget);
    let admission = send_guard::Admission {
        stopped_idle: &Default::default(),
        context,
        record: &observed,
        args: &args.guards,
        tmux_bin,
        verify_composer: true,
        deadline: attempt.started + budget,
    };
    // This shared gate serializes both proxy turn/start and account mutation.
    // It is nonblocking while the session record lock is owned.
    if text.trim_start().starts_with('/') && text.trim() != "/compact" {
        return Err(refusal(
            &record,
            "send-native-command-unsupported",
            "admission",
            false,
            false,
        ));
    }
    let input = if args.guards.notice_envelope || attempt.notification.is_some() {
        None
    } else {
        image_input::prepare(context, &record.id, &text)?
    };
    let _account_gate = codex_app_server::acquire_account_mutation_gate(context, &record.id)?;
    let lock = manual_input
        .record_lock
        .as_ref()
        .expect("input holds record lock");
    let preflight = |result| reply_delivery::checked(context, &record, &args.guards, lock, result);
    preflight(codex_account::ensure_proxy_input_allowed(&record))?;
    let mut client = codex_app_server::guarded::Client::connect(&record, admission.deadline)
        .map_err(|error| {
            error.annotate(refusal(&record, error.code(), "admission", false, false))
        })?;
    admission.check_key()?;
    preflight(admission.check(None, "admission"))?;
    preflight(client.idle().map_err(|error| {
        error.annotate(refusal(&record, error.code(), "admission", false, false))
    }))?;
    let mut delivery = send_guard::key::Attempt::default();
    let notice = if args.guards.notice_envelope {
        Some(codex_notice::Prepared::new(
            context,
            &record,
            &text,
            attempt.started,
            admission.deadline,
            None,
            || {
                delivery = admission.claim_key()?;
                Ok(())
            },
        )?)
    } else {
        delivery = admission.claim_key()?;
        None
    };
    preflight(admission.check(None, "claimed"))?;
    preflight(
        client.idle().map_err(|error| {
            error.annotate(refusal(&record, error.code(), "claimed", false, false))
        }),
    )?;
    let mut prepared = false;
    prepare_guarded_input(context, &mut record, true, &mut prepared)?;
    record.updated_at = ZonedDateTime::now().timestamp().to_string();
    write_session_record(context, &record)?;
    let generated_id = (delivery.is_keyed() && input.is_none() && text.trim() != "/compact")
        .then(|| format!("agent-session-{}", uuid::Uuid::new_v4().simple()));
    let client_message_id = notice
        .as_ref()
        .map(|notice| notice.client_id())
        .or(args.guards.client_message_id.as_deref())
        .or(generated_id.as_deref());
    delivery.prepare_native(&record, client_message_id, &text)?;
    let _ = reply_delivery::consume(
        context,
        &record,
        &args.guards,
        lock,
        reply_delivery::AdmittedInput::Native(&mut client),
    )?;
    super::input_origin::record_with_origin(
        context,
        &record,
        &text,
        if attempt.recovery.is_some() {
            super::input_origin::Kind::Revive
        } else if attempt.notification.is_some() {
            super::input_origin::Kind::MailboxWake
        } else if args.guards.notice_envelope {
            super::input_origin::Kind::Notice
        } else {
            super::input_origin::Kind::Send
        },
        args.origin.as_ref(),
    )?;
    if let Some(key) = &args.guards.receipt_request_id {
        crate::serve::prompt_receipts::evidence::capture_native(
            context,
            &record,
            key,
            client_message_id,
        )?;
    }
    delivery.dispatch();
    let mut accepted_turn = None;
    let dispatched = client.dispatch(&text, input.as_deref(), client_message_id, |turn_id| {
        delivery.submitted();
        accepted_turn = Some(turn_id.to_owned());
        (attempt.acknowledged)(&record, turn_id);
        // Acknowledged input may wait for synchronous provider ingress
        // before entering history. Ingress needs this record lock. Keep
        // the account gate and durable claim, but perform no further
        // record writes after releasing the lock.
        drop(manual_input.record_lock.take());
    });
    let confirmation = match dispatched {
        Ok(confirmation) => {
            if accepted_turn.is_none() {
                delivery.submitted();
            }
            confirmation
        }
        Err(error) => {
            if let Some(notice) = notice {
                return Err(notice.unknown(context));
            }
            return Err(refusal(
                &record,
                "send-native-unconfirmed",
                "submit",
                true,
                error.acknowledged,
            ));
        }
    };
    if let Some(notice) = notice {
        notice.confirm(context, &text, accepted_turn.as_deref().unwrap_or(""))?;
    }
    if manual_input.record_lock.is_none() {
        let unconfirmed = |_| refusal(&record, "send-native-unconfirmed", "submit", true, true);
        let lock = crate::acquire_session_record_lock_timed(
            context,
            &record.id,
            admission.deadline.saturating_duration_since(Instant::now()),
        )
        .map_err(unconfirmed)?;
        let current = load_session_record(context, &record.id).map_err(unconfirmed)?;
        if crate::ensure_same_session_identity(&record, &current).is_err()
            || current
                .provider_resume
                .as_ref()
                .map(|r| (&r.provider, &r.session_id))
                != record
                    .provider_resume
                    .as_ref()
                    .map(|r| (&r.provider, &r.session_id))
        {
            return Err(refusal(
                &record,
                "send-native-unconfirmed",
                "submit",
                true,
                true,
            ));
        }
        manual_input.record_lock = Some(lock);
    }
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
        native: Some(Receipt {
            transport: "codex_app_server",
            confirmation,
        }),
        command_dispatched: false,
        claude_ack: None,
    })
}

pub(super) fn refusal(
    record: &SessionRecord,
    code: &str,
    stage: &str,
    dispatched: bool,
    acknowledged: bool,
) -> CliError {
    let submitted = if !dispatched {
        Some(false)
    } else if acknowledged {
        Some(true)
    } else {
        None
    };
    CliError::runtime(
        code,
        "native guarded input could not be verified; no terminal input was written",
        Some(json!({"id":record.id,"stage":stage,
            "atomic":false,"pasted":false,"submitted":submitted,"dispatched":dispatched,"acknowledged":acknowledged})),
    )
}

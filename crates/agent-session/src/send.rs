//! Terminal input delivery and guarded provider submission.
pub(crate) mod attempt;
pub(crate) mod claude_notice;
pub(crate) mod codex_notice;
pub(crate) mod codex_switch;
pub(crate) mod daemon_notice;
pub(crate) mod input;
pub(crate) mod input_origin;
#[cfg(test)]
mod input_origin_tests;
pub(crate) mod stranded;
mod structured_send;
use crate::serve::prompt_receipts::reply_delivery;

mod multiline_paste;
mod native;
#[cfg(test)]
pub(crate) mod test_budget;
use std::cell::{Cell, RefCell};
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::process::Command as ProcessCommand;
use std::thread;
use std::time::{Duration, Instant};

use jiff::{Timestamp, ZonedDateTime};
use serde::Serialize;
use serde_json::json;

use crate::{
    CliContext, CliError, ManualInputSection, PANE_INPUT_COMMAND_TIMEOUT,
    POST_PASTE_KEY_SETTLE_DELAY, PasteMode, SessionRecord, SpecialKey, acquire_session_record_lock,
    activity, auto_resume, carries_literal_text, cli, codex_account, codex_app_server,
    delete_tmux_buffer, ensure_same_session_identity, exit_status_result, live_status,
    load_session_record, resolve_tmux_bin, run_output_with_timeout,
    run_output_with_timeout_and_cap, run_status_with_timeout, send_guard, send_input_unlocked,
    send_submit, send_tmux_key, session_dir, write_private_file, write_session_record,
};

#[cfg(not(test))]
use crate::capture_visible_pane_with_timeout;
#[cfg(test)]
use test_budget::capture_visible_pane_with_timeout;

#[derive(Debug, Serialize)]
pub(crate) struct SendResult {
    pub(crate) id: String,
    pub(crate) tmux_session: String,
    pub(crate) sent_text: bool,
    pub(crate) keys: Vec<String>,
    /// Internal owner-only proof; the HTTP receipt carries its typed outcome.
    #[serde(skip)]
    pub(crate) command_dispatched: bool,
    #[serde(skip)]
    pub(crate) claude_ack: Option<crate::prompt_delivery::ClaudePromptDelivery>,
    /// Present when the send typed text and pressed exactly `enter`: what the
    /// pane showed after the submit. A stuck prompt is an error instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) submission: Option<send_submit::SubmitReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) guards: Option<send_guard::GuardReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) native: Option<native::Receipt>,
}

// Native dispatch keeps its short deadline so provider event waiters can run.
// Terminal admission and each guarded Enter require several tmux round trips;
// reserve those checks as well as the swallowed-Enter confirmation interval.
pub(crate) fn guarded_hold_budget(record: &SessionRecord, terminal_command: bool) -> Duration {
    // The agy guard-observation phase keeps the production budget: a slow
    // hosted-runner tmux probe would otherwise consume a short test budget and
    // surface the intended outcome as send-guard-observation-timeout. The agy
    // test budget shortens only the provider-evidence wait (structured_send::deliver).
    #[cfg(test)]
    if crate::structured_runtime::for_record(record).is_none()
        && let Some(budget) = test_budget::current()
    {
        return budget;
    }
    if codex_app_server::runtime_is_supported(record) && !terminal_command {
        send_submit::HOLD_BUDGET
    } else {
        Duration::from_secs(15)
    }
}

fn capture_notice_visible_pane_with_timeout(
    tmux_bin: &Path,
    target: &str,
    timeout: Duration,
) -> Option<String> {
    let mut command = ProcessCommand::new(tmux_bin);
    command.args(["capture-pane", "-J", "-p", "-e", "-t", target]);
    let output =
        run_output_with_timeout_and_cap(command, timeout, crate::PANE_OBSERVATION_MAX_OUTPUT_BYTES)
            .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

pub(crate) fn send_to_session(
    context: &CliContext,
    args: cli::SendArgs,
) -> Result<SendResult, CliError> {
    send_to_session_observing(context, args, &mut |_, _| {})
}

pub(crate) fn send_to_session_observing(
    context: &CliContext,
    args: cli::SendArgs,
    acknowledged: &mut dyn FnMut(&SessionRecord, &str),
) -> Result<SendResult, CliError> {
    send_owner_prompt_observing(context, args, None, acknowledged)
}

pub(crate) fn send_owner_prompt_observing(
    context: &CliContext,
    args: cli::SendArgs,
    owner_command: Option<crate::serve::prompt_receipts::owner_commands::Command>,
    acknowledged: &mut dyn FnMut(&SessionRecord, &str),
) -> Result<SendResult, CliError> {
    send_observing(context, args, owner_command, acknowledged, None)
}

pub(crate) fn send_mailbox_notice(
    context: &CliContext,
    args: cli::SendArgs,
    candidate: &crate::coordination::NotificationCandidate,
) -> Result<SendResult, CliError> {
    send_observing(context, args, None, &mut |_, _| {}, Some(candidate))
}

fn send_observing(
    context: &CliContext,
    mut args: cli::SendArgs,
    owner_command: Option<crate::serve::prompt_receipts::owner_commands::Command>,
    acknowledged: &mut dyn FnMut(&SessionRecord, &str),
    notification: Option<&crate::coordination::NotificationCandidate>,
) -> Result<SendResult, CliError> {
    if let Some(sender) = args.sender.take() {
        args.origin = Some(input_origin::sender(sender)?);
    }
    // Picker shortcuts type into the terminal rather than paste. Never send
    // them into a working/unknown session, even with --allow-blocked.
    let has_printable_key = args
        .keys
        .iter()
        .any(|key| matches!(key, SpecialKey::Printable(_)));
    if has_printable_key {
        args.guards.require_idle = true;
    }
    let expected_label = args
        .expect_label
        .as_deref()
        .map(crate::metadata::send_labels::Label::parse)
        .transpose()?;
    let text = read_send_text(&args.text, args.text_stdin)?;
    if text.is_none() && args.keys.is_empty() {
        return Err(CliError::usage(
            "empty-send",
            "send requires --text, --text-stdin, or at least one --key",
            None,
        ));
    }
    let observed = load_session_record(context, &args.id)?;
    let tmux_bin = resolve_tmux_bin(args.tmux_bin.as_deref());
    let _trace =
        codex_app_server::guarded::trace::Scope::for_send(&observed, &args, text.as_deref());
    let record_lock = codex_app_server::guarded::trace::record_lock(|| {
        acquire_session_record_lock(context, &observed.id)
    })?;
    let guard_started = codex_app_server::guarded::trace::budget_start();
    let mut manual_input = ManualInputSection::new(record_lock);
    let mut record = load_session_record(context, &observed.id)?;
    let lock = manual_input
        .record_lock
        .as_ref()
        .expect("input holds record lock");
    reply_delivery::check(context, &record, &args.guards, lock)?;
    let preflight = |guards: &send_guard::GuardArgs, result| {
        reply_delivery::checked(context, &record, guards, lock, result)
    };
    preflight(
        &args.guards,
        ensure_same_session_identity(&observed, &record),
    )?;
    let structured = crate::structured_runtime::for_record(&record);
    if let Some(runtime) = structured {
        preflight(
            &args.guards,
            crate::claude_structured::check_admission(context, &record),
        )?;
        preflight(
            &args.guards,
            runtime.validate_send(
                &record,
                text.as_deref(),
                &args.keys,
                &args.guards,
                owner_command.is_some()
                    || notification.is_some_and(|wake| {
                        !wake.is_agy_wake() || crate::claude_structured::is_ours(&record)
                    }),
            ),
        )?;
    }
    if let Some(label) = expected_label {
        label.check(&record)?;
    }
    preflight(
        &args.guards,
        cli::permission::refuse_terminal(context, &record, text.as_deref(), &args.keys).map_err(
            |mut error| {
                // Only this preflight precedes every claim. The same ingress
                // probe also guards later writes, which must never be replayed.
                if args.guards.notice_envelope && error.code() == "send-provider-event-pending" {
                    *error.details_mut() = Some(json!({
                        "id": record.id, "guard": "idle", "stage": "admission", "atomic": false,
                        "pasted": false, "submitted": false, "safe_to_retry": true
                    }));
                }
                error
            },
        ),
    )?;
    if !(record.agent == "claude"
        && owner_command.as_ref().is_some_and(|command| {
            command.is_login(text.as_deref()) && args.keys == [SpecialKey::Enter]
        }))
    {
        preflight(
            &args.guards,
            crate::auth_incident::recovery::guard_input(
                context,
                &record,
                text.as_deref(),
                &args.keys,
            ),
        )?;
    }
    if let Some(command) = &owner_command {
        command.check(&record)?;
    }
    if live_status(&tmux_bin, &record.tmux_session) != "running" {
        preflight(
            &args.guards,
            Err(CliError::runtime(
                "session-not-running",
                format!("session is not running: {}", record.id),
                Some(json!({ "id": record.id })),
            )),
        )?;
    }
    preflight(
        &args.guards,
        crate::restart::ensure_not_fenced(context, &record),
    )?;
    let verify_composer = carries_literal_text(text.as_deref()) && !args.keys.is_empty();
    // Guarded composer checks already capture the pane at admission.
    if record.agent == "codex"
        && (text.is_some() || has_printable_key || args.keys.contains(&SpecialKey::Enter))
        && !(args.guards.enabled() && (args.guards.require_empty_composer || verify_composer))
        && let Some(pane) = capture_visible_pane_with_timeout(
            &tmux_bin,
            &format!("{}:0.0", record.tmux_session),
            Duration::from_secs(1),
        )
    {
        preflight(&args.guards, codex_switch::admit(&pane, "admission"))?;
        // An open selection menu takes no typed text and its Enter answers
        // the highlighted entry, so literal input is refused before any pane
        // write. Named special keys stay admitted: they are how the menu is
        // answered.
        if carries_literal_text(text.as_deref()) && send_submit::codex_selection_menu_open(&pane) {
            preflight(
                &args.guards,
                Err::<(), CliError>(CliError::runtime(
                    "send-dialog-open",
                    format!(
                        "session {} shows an open selection menu; literal text would be dropped and Enter would answer the highlighted entry. Answer the menu with named special keys.",
                        record.id
                    ),
                    Some(json!({
                        "id": record.id,
                        "stage": "admission",
                        "dialog": "selection-menu",
                        "pasted": false,
                        "submitted": false,
                        "safe_to_retry": true,
                    })),
                )),
            )?;
        }
    }
    // Idle-only terminal prompts need empty admission for wrapped proof.
    // Keep explicit empty-guard semantics (native dispatch, stale drafts and
    // recovery fences) separate.
    args.guards.codex_idle_prompt = record.agent == "codex"
        && args.guards.require_idle
        && !args.guards.require_empty_composer
        && carries_literal_text(text.as_deref())
        && args.keys == [SpecialKey::Enter];
    let claude_empty_admission = record.agent == "claude"
        && carries_literal_text(text.as_deref())
        && args.keys == [SpecialKey::Enter]
        && !args.guards.require_empty_composer;
    if claude_empty_admission {
        if args.guards.enabled() {
            args.guards.require_empty_composer = true;
        } else {
            send_guard::placeholder::admit(&record, &tmux_bin)?;
        }
    }
    if args.guards.enabled() {
        let admission = send_guard::Admission {
            stopped_idle: &Default::default(),
            context,
            record: &record,
            args: &args.guards,
            tmux_bin: &tmux_bin,
            verify_composer,
            deadline: guard_started + guarded_hold_budget(&record, owner_command.is_some()),
        };
        admission.check_key()?;
        if claude_empty_admission {
            let mut identity_args = args.guards.clone();
            identity_args.require_empty_composer = false;
            send_guard::Admission {
                args: &identity_args,
                verify_composer: false,
                ..admission
            }
            .check(None, "admission")?;
            send_guard::placeholder::admit(&record, &tmux_bin)?;
        }
        if claude_notice::capability(
            context,
            &record,
            &args,
            text.as_deref(),
            owner_command.is_some(),
            notification.is_some(),
        )?
        .is_some()
        {
            claude_notice::check_admission(&admission, "admission")?;
        } else if notification.is_some_and(|candidate| candidate.is_text_wake()) {
            admission.check_preserving_draft("admission")?;
        } else {
            preflight(&args.guards, admission.check(None, "admission"))?;
        }
    }
    // Only input that types characters is gated. Special keys — including the
    // `enter` that confirms a highlighted choice — stay admitted, because
    // answering the dialog is the reason a blocked session remains addressable.
    // The check sits inside the record lock and the lock is held through the
    // pane write below, so the phase it refuses on is the phase the write would
    // have landed in.
    if carries_literal_text(text.as_deref()) && !args.allow_blocked {
        activity::refuse_if_blocked(
            context,
            &record,
            "answer the dialog with a special key, or resend with allow_blocked to type into it",
        )?;
    }
    // Pasting or typing without Enter changes the provider's composer. Validate
    // the applied binding under the same lock as the pane write, while leaving
    // control-only keys and the existing next-intent submission fence intact.
    if record.agent == "codex" && (carries_literal_text(text.as_deref()) || has_printable_key) {
        preflight(
            &args.guards,
            codex_account::ensure_terminal_input_allowed(&record),
        )?;
    }
    let submits = codex_app_server::input_contains_submission(text.as_deref(), &args.keys);
    if submits {
        preflight(
            &args.guards,
            codex_app_server::ensure_manual_input_capability(context, &record),
        )?;
        if !args.guards.enabled() {
            codex_account::authorize_terminal_input_locked(context, &mut record)?;
        }
    }
    if record.agent != "claude"
        && let Some(candidate) = notification
    {
        crate::serve::begin_mailbox_notice(context, &record, &tmux_bin, candidate, false)?;
    }
    if args.guards.enabled() {
        return guarded(
            context,
            args,
            text,
            record,
            &tmux_bin,
            manual_input,
            native::Attempt {
                structured,
                started: guard_started,
                acknowledged,
                terminal_command: owner_command.is_some(),
                recovery: None,
                notification,
            },
        );
    }
    auto_resume::cancel_for_manual_input_locked(
        context,
        &record.id,
        &Timestamp::now().to_string(),
    )?;
    // Typed text followed by exactly one Enter is a prompt submission. Its
    // Enter is pressed by the confirmation loop, which reads the composer back
    // and retries a swallowed Enter, so the caller learns whether the prompt
    // left the composer instead of assuming it did.
    let resume = codex_switch::resume_target(&record, text.as_deref(), &args.keys);
    let submits_prompt = resume.is_none()
        && carries_literal_text(text.as_deref())
        && args.keys == [SpecialKey::Enter];
    let keys_after_paste: &[SpecialKey] = if submits_prompt { &[] } else { &args.keys };
    let hold_started = Instant::now();
    send_input_unlocked(
        context,
        &record,
        text.as_deref(),
        keys_after_paste,
        &tmux_bin,
        Some(&mut manual_input),
        (PasteMode::Bracketed, args.origin.as_ref()),
    )?;
    let mut submission = if submits_prompt {
        thread::sleep(POST_PASTE_KEY_SETTLE_DELAY);
        Some(confirm_prompt_submission(
            context,
            &record,
            text.as_deref().unwrap_or_default(),
            &tmux_bin,
            &mut manual_input,
            hold_started,
            args.guards.notice_envelope,
        )?)
    } else {
        None
    };
    record.updated_at = ZonedDateTime::now().timestamp().to_string();
    write_session_record(context, &record)?;
    if let Some(target) = resume {
        submission = Some(codex_switch::confirm(
            context,
            &record,
            target,
            manual_input,
        )?);
    }
    if let Some(report) = submission
        && report.outcome == send_submit::SubmitOutcome::Stuck
    {
        return Err(CliError::runtime(
            "send-submit-stuck",
            format!(
                "the text is still in the session's input box after {} enter presses: {}",
                report.enter_presses, record.id
            ),
            Some(json!({
                "id": record.id,
                "outcome": report.outcome,
                "enter_presses": report.enter_presses,
                "pasted": true,
            })),
        ));
    }
    Ok(SendResult {
        id: record.id.clone(),
        tmux_session: record.tmux_session.clone(),
        sent_text: text.is_some(),
        keys: args
            .keys
            .iter()
            .map(|key| key.as_str().to_string())
            .collect(),
        submission,
        guards: None,
        native: None,
        command_dispatched: false,
        claude_ack: None,
    })
}

pub(crate) fn recorded_tmux_runtime_stopped(
    tmux: &Path,
    record: &SessionRecord,
    timeout: Duration,
) -> bool {
    crate::persisted_tmux_runtime_identity(record)
        .ok()
        .flatten()
        .is_some_and(|identity| {
            crate::live_status_with_timeout(tmux, &identity.session_id, timeout) == "stopped"
        })
}

/// Press the submitting Enter for pasted `text` and confirm from the pane that
/// it left the composer. Only Claude Code and Codex composers are recognized;
/// any other provider gets the single Enter and an `unverified` outcome.
fn confirm_prompt_submission(
    context: &CliContext,
    record: &SessionRecord,
    text: &str,
    tmux_bin: &Path,
    manual_input: &mut ManualInputSection,
    hold_started: Instant,
    notice_envelope: bool,
) -> Result<send_submit::SubmitReport, CliError> {
    let target = format!("{}:0.0", record.tmux_session);
    let mut press_enter = || {
        let _permission_admission = cli::permission::input_admission(
            context,
            record,
            tmux_bin,
            Some(text),
            &[SpecialKey::Enter],
        )?;
        manual_input.arm(context, record)?;
        send_tmux_key(tmux_bin, &target, SpecialKey::Enter)
    };
    if record.agent == "claude" {
        return send_guard::placeholder::submit_after_empty(
            context,
            record,
            text,
            tmux_bin,
            hold_started + guarded_hold_budget(record, false),
            send_guard::placeholder::SubmitKind::Direct,
            press_enter,
        );
    }
    let probe = if notice_envelope {
        send_submit::notice_probe(text)
    } else {
        send_submit::probe(text)
    };
    let Some(probe) = probe else {
        press_enter()?;
        return Ok(send_submit::SubmitReport {
            outcome: send_submit::SubmitOutcome::Unverified,
            enter_presses: 1,
            open_dialog: None,
        });
    };
    send_submit::submit_and_confirm(
        &record.agent,
        &probe,
        hold_started + send_submit::HOLD_BUDGET,
        |timeout| capture_visible_pane_with_timeout(tmux_bin, &target, timeout),
        |timeout| recorded_tmux_runtime_stopped(tmux_bin, record, timeout),
        || {
            activity::controller_state_for_record(context, record)
                .is_none_or(|turn| turn.phase != activity::TurnPhase::NeedsInput)
        },
        || press_enter().map(|()| false),
    )
}

pub(crate) fn load_and_paste_buffer_with_timeout(
    tmux_bin: &Path,
    buffer_name: &str,
    target: &str,
    file: &Path,
    timeout: Duration,
    paste_mode: PasteMode,
) -> Result<(), CliError> {
    load_and_paste_guarded(
        tmux_bin,
        buffer_name,
        target,
        file,
        timeout,
        (paste_mode, false),
        || Ok(None),
    )
}

pub(crate) fn load_and_paste_guarded(
    tmux_bin: &Path,
    buffer_name: &str,
    target: &str,
    file: &Path,
    timeout: Duration,
    (paste_mode, require_bracketed): (PasteMode, bool),
    admit: impl FnOnce() -> Result<Option<fs::File>, CliError>,
) -> Result<(), CliError> {
    let mut load = ProcessCommand::new(tmux_bin);
    load.arg("load-buffer").arg("-b").arg(buffer_name).arg(file);
    run_status_with_timeout(load, "tmux load-buffer", timeout)?;

    let _permission_admission = match admit() {
        Ok(admission) => admission,
        Err(err) => {
            delete_tmux_buffer(tmux_bin, buffer_name);
            return Err(err);
        }
    };

    let paste = |raw_bytes: bool| {
        let mut paste = ProcessCommand::new(tmux_bin);
        paste.arg("paste-buffer");
        if paste_mode == PasteMode::Bracketed {
            paste.arg("-p");
        }
        // tmux 3.7 passes paste buffers through vis(3) unless `-S` is given,
        // so forwarded terminal input (a mouse report, Alt-key, or Esc) would
        // reach the pane as literal `^[` text.
        if raw_bytes {
            paste.arg("-S");
        }
        paste
            .arg("-b")
            .arg(buffer_name)
            .arg("-d")
            .arg("-t")
            .arg(target);
        paste
    };
    let label = "tmux paste-buffer";
    let result = if require_bracketed {
        multiline_paste::paste(tmux_bin, buffer_name, target, timeout)
    } else if paste_mode == PasteMode::Raw {
        match run_output_with_timeout(paste(true), timeout) {
            // tmux before 3.7 has no `-S` and does not sanitize pastes.
            Ok(output)
                if !output.status.success()
                    && String::from_utf8_lossy(&output.stderr).contains("unknown flag -S") =>
            {
                run_status_with_timeout(paste(false), label, timeout)
            }
            output => exit_status_result(output.map(|output| output.status), label),
        }
    } else {
        run_status_with_timeout(paste(false), label, timeout)
    };
    if let Err(err) = result {
        delete_tmux_buffer(tmux_bin, buffer_name);
        return Err(err);
    }
    Ok(())
}

fn read_send_text(text: &Option<String>, text_stdin: bool) -> Result<Option<String>, CliError> {
    // Empty text (an empty `--text ""` or an empty stdin pipe) collapses to
    // `None` so the caller's empty-send guard treats it as "no text" rather than
    // pasting an empty buffer and reporting `sent_text: true` for a no-op. A
    // whitespace-only value is preserved: a space can be a meaningful keystroke.
    match (text, text_stdin) {
        (Some(_), true) => Err(CliError::usage(
            "multiple-text-sources",
            "use only one of --text or --text-stdin",
            None,
        )),
        (Some(value), false) => Ok(Some(value.clone()).filter(|value| !value.is_empty())),
        (None, true) => {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input).map_err(|err| {
                CliError::runtime(
                    "stdin-read-failed",
                    format!("failed to read stdin: {err}"),
                    None,
                )
            })?;
            Ok(Some(input).filter(|value| !value.is_empty()))
        }
        (None, false) => Ok(None),
    }
}

pub(crate) fn unguarded_args(
    id: String,
    text: Option<String>,
    keys: Vec<SpecialKey>,
    allow_blocked: bool,
    tmux_bin: std::path::PathBuf,
) -> cli::SendArgs {
    cli::SendArgs {
        sender: None,
        origin: None,
        id,
        text,
        text_stdin: false,
        keys,
        allow_blocked,
        expect_label: None,
        tmux_bin: Some(tmux_bin),
        format: nils_common::cli_contract::OutputFormat::Json,
        guards: send_guard::GuardArgs::default(),
    }
}

fn guarded(
    context: &CliContext,
    args: cli::SendArgs,
    text: Option<String>,
    mut record: SessionRecord,
    tmux_bin: &Path,
    mut manual_input: ManualInputSection,
    attempt: native::Attempt<'_>,
) -> Result<SendResult, CliError> {
    let hold_started = attempt.started;
    let observed = record.clone();
    let admission = send_guard::Admission {
        stopped_idle: &Default::default(),
        context,
        record: &observed,
        args: &args.guards,
        tmux_bin,
        verify_composer: carries_literal_text(text.as_deref()) && !args.keys.is_empty(),
        deadline: hold_started + guarded_hold_budget(&record, attempt.terminal_command),
    };
    admission.check_key()?;
    let text_wake = attempt
        .notification
        .filter(|candidate| candidate.is_text_wake());
    let check_empty = || {
        if text_wake.is_some() {
            admission.check_preserving_draft("admission")
        } else {
            admission.check(None, "admission")
        }
    };
    if let Some(capability) = claude_notice::capability(
        context,
        &record,
        &args,
        text.as_deref(),
        attempt.terminal_command,
        attempt.notification.is_some(),
    )? {
        let deadline = admission.deadline;
        return claude_notice::deliver(
            context,
            args,
            text.expect("literal notice input"),
            record,
            tmux_bin,
            &mut manual_input,
            attempt,
            deadline,
            capability,
        );
    }
    let lock = manual_input
        .record_lock
        .as_ref()
        .expect("input holds record lock");
    reply_delivery::checked(context, &record, &args.guards, lock, check_empty())?;
    if attempt.structured.is_some() {
        // The runtime validated the literal text before the claim.
        return structured_send::deliver(
            context,
            args,
            text.expect("literal structured input"),
            record,
            tmux_bin,
            &mut manual_input,
            attempt,
        );
    }
    if !attempt.terminal_command
        && codex_app_server::runtime_is_supported(&record)
        && args.guards.require_idle
        && args.guards.require_empty_composer
        && carries_literal_text(text.as_deref())
        && args.keys == [SpecialKey::Enter]
    {
        return native::deliver(
            context,
            args,
            text.expect("literal native input"),
            record,
            tmux_bin,
            &mut manual_input,
            attempt,
        );
    }
    let submits = codex_app_server::input_contains_submission(text.as_deref(), &args.keys);
    let mut input_prepared = false;
    let target = format!("{}:0.0", record.tmux_session);
    let literal = match text
        .as_deref()
        .filter(|_| carries_literal_text(text.as_deref()))
    {
        Some(text) => {
            admission.require_affordable_proof(text)?;
            Some(admission.observable_text(text)?)
        }
        None => None,
    };
    let mut delivery = send_guard::key::Attempt::default();
    let mut stranded = None;
    let mut claude_ack = None;
    let mut codex_terminal_baseline = (record.agent == "codex"
        && args.guards.notice_envelope
        && literal.is_some()
        && args.keys == [SpecialKey::Enter])
    .then(|| crate::provider_prompt::codex_notice::capture(&record))
    .flatten();
    if let Some(text) = literal {
        let recovery_fence = if args.guards.idempotency_key.is_some()
            && args.guards.require_empty_composer
            && args.keys == [SpecialKey::Enter]
            && record
                .runtime
                .as_ref()
                .is_some_and(|runtime| runtime.kind == "tmux")
        {
            attempt::terminal_fence(tmux_bin, &record)
        } else {
            None
        };
        let nonce = uuid::Uuid::new_v4();
        let buffer = format!("{}-send-{nonce}", record.id);
        let temp = session_dir(context, &record.id).join(format!("send-input-{nonce}"));
        write_private_file(&temp, text.as_bytes())?;
        let delivered = load_and_paste_guarded(
            tmux_bin,
            &buffer,
            &target,
            &temp,
            PANE_INPUT_COMMAND_TIMEOUT,
            (
                PasteMode::Bracketed,
                record.agent == "claude"
                    && args.guards.expected_idle_ready_boundary.is_some()
                    && text.contains('\n'),
            ),
            || {
                let lock = manual_input
                    .record_lock
                    .as_ref()
                    .expect("input holds record lock");
                reply_delivery::checked(context, &record, &args.guards, lock, check_empty())?;
                delivery = admission.claim_key()?;
                reply_delivery::checked(
                    context,
                    &record,
                    &args.guards,
                    lock,
                    admission.check(None, "claimed"),
                )?;
                if let Some(candidate) = text_wake {
                    crate::serve::begin_mailbox_notice(
                        context,
                        &record,
                        tmux_bin,
                        candidate,
                        args.guards.claude_mailbox_native_idle,
                    )?;
                }
                prepare_guarded_input(context, &mut record, submits, &mut input_prepared)?;
                let permission = reply_delivery::consume(
                    context,
                    &record,
                    &args.guards,
                    lock,
                    reply_delivery::AdmittedInput::Terminal {
                        tmux: tmux_bin,
                        text,
                        stopped: admission.stopped_idle.borrow().is_some(),
                    },
                )?;
                if args.guards.require_empty_composer
                    && let Some(previous) = stranded::load(context, &record).filter(|e| e.active())
                {
                    previous.clear_if_current(context, &record)?;
                }
                if args.guards.idempotency_key.is_none() && args.keys == [SpecialKey::Enter] {
                    stranded = Some(stranded::begin(context, &record, text)?);
                }
                if args.guards.claude_structured_prompt {
                    let prompt_tail =
                        crate::provider_prompt::ProviderPromptTail::resolve_source(&record)
                            .and_then(
                                crate::provider_prompt::ProviderPromptTail::open_source_at_eof,
                            );
                    claude_ack = Some(crate::prompt_delivery::ClaudePromptDelivery {
                        session_incarnation: record
                            .runtime
                            .as_ref()
                            .expect("guarded runtime")
                            .launch_id
                            .clone(),
                        acknowledgement_text: text.to_owned(),
                        image_caption:
                            crate::prompt_delivery::image_composer::ImageCaption::capture(
                                text,
                                &record.cwd,
                            ),
                        turn_baseline: activity::prompt_turn_baseline(context, &record),
                        prompt_tail,
                        queue_before: crate::capture_visible_pane(tmux_bin, &target),
                        stranded_evidence: None,
                    });
                }
                input_origin::record_with_origin(
                    context,
                    &record,
                    text,
                    if attempt.recovery.is_some() {
                        input_origin::Kind::Revive
                    } else if attempt.notification.is_some() {
                        input_origin::Kind::MailboxWake
                    } else if args.guards.notice_envelope {
                        input_origin::Kind::Notice
                    } else {
                        input_origin::Kind::Send
                    },
                    args.origin.as_ref(),
                )?;
                if (args.guards.claude_structured_prompt
                    || (attempt.terminal_command && record.agent == "claude"))
                    && let (Some(claimed_text), Some(stranded)) = (args.text.as_deref(), &stranded)
                {
                    crate::serve::prompt_receipts::evidence::capture_claude(
                        context,
                        &record,
                        args.guards.receipt_request_id.as_deref(),
                        claimed_text,
                        true,
                        stranded,
                    )?;
                }
                admission.check_conversation("claimed")?;
                delivery.composer(send_guard::key::Composer::Unknown);
                Ok(permission)
            },
        );
        let _ = fs::remove_file(temp);
        delivered?;
        if let Some(evidence) = stranded.as_mut()
            && let Err(error) = evidence.pasted(context, &record)
        {
            return Err(admission.report_owned_input(error, text, false, None));
        }
        if delivery.is_keyed()
            && !text.trim().is_empty()
            && !(record.agent == "claude" && text.ends_with(' '))
        {
            delivery.composer(send_guard::key::Composer::Pasted {
                input_sha256: send_guard::key::input_digest(text),
                fence: recovery_fence,
                record_updated_at: record.updated_at.clone(),
            });
        }
        if args.guards.notice_envelope {
            send_guard::drafts::residue::remember(context, &record, text)?;
        }
    } else {
        delivery = admission.claim_key()?;
        admission.check(None, "claimed")?;
    }
    // Mixed-prefix recovery needs an exact-paste observation before a conflict.
    let mut observed_paste = false;
    let mut owned_placeholder = None;
    let mut first_enter = true;
    // The prompt was verified in the composer when this admission refused.
    let mut enter_refused = false;
    let command_ui = Cell::new(false);
    let unobserved_enter = Cell::new(false);
    // From here the pasted text sits in the input: a refusal must report it.
    let resume = codex_switch::resume_target(&record, text.as_deref(), &args.keys);
    let mut after_paste = || -> Result<Option<send_submit::SubmitReport>, CliError> {
        if let Some(text) = literal
            && !args.keys.is_empty()
        {
            observed_paste = admission.settle_paste(text, &mut owned_placeholder)?;
        }
        let submits_prompt = literal.is_some() && args.keys == [SpecialKey::Enter];
        if submits_prompt {
            let text = literal.expect("literal prompt");
            let probe = if args.guards.notice_envelope {
                send_submit::notice_probe(text)
            } else {
                send_submit::probe(text)
            };
            let physical_before_enter = RefCell::new(None::<String>);
            let mut press_enter = || {
                manual_input.arm(context, &record)?;
                let verified = if args.guards.claude_structured_prompt {
                    // Also refuses a retry after any poll showed other input.
                    admission.refuse_seen_conflict("submit")?;
                    let verified = admission.verify_claude_submit(
                        text,
                        physical_before_enter.borrow().as_deref(),
                        first_enter,
                        &mut owned_placeholder,
                    )?;
                    unobserved_enter.set(!verified);
                    verified
                } else {
                    if owned_placeholder.is_some() {
                        admission.bind_placeholder(&mut owned_placeholder)?;
                    }
                    if first_enter {
                        admission.check_first_submit(text, text_wake.is_some())?;
                    } else {
                        admission.check(Some(text), "submit")?;
                    }
                    true
                };
                let sent = admission.send_key(SpecialKey::Enter, || {
                    first_enter = false;
                    delivery.dispatch();
                });
                enter_refused = sent.is_err() && first_enter;
                sent.map(|()| verified)
            };
            if resume.is_some() {
                press_enter()?;
                return Ok(None);
            }
            if let Some(probe) = probe {
                let mut observations = 0;
                let report = send_submit::submit_and_confirm(
                    &record.agent,
                    &probe,
                    admission.deadline,
                    |timeout| {
                        let pane = if args.guards.notice_envelope {
                            capture_notice_visible_pane_with_timeout(tmux_bin, &target, timeout)
                        } else {
                            capture_visible_pane_with_timeout(tmux_bin, &target, timeout)
                        };
                        if args.guards.claude_structured_prompt {
                            if let Some(pane) = pane.as_deref() {
                                admission.note_read(pane, text);
                            }
                            *physical_before_enter.borrow_mut() = pane.clone();
                        }
                        if observations > 0
                            && attempt.terminal_command
                            && pane.as_deref().is_some_and(|pane| {
                                send_submit::command_ui_observed(&record.agent, pane)
                            })
                        {
                            command_ui.set(true);
                        }
                        observations += 1;
                        pane
                    },
                    |timeout| recorded_tmux_runtime_stopped(tmux_bin, &record, timeout),
                    || !command_ui.get() && !unobserved_enter.get(),
                    press_enter,
                )?;
                if command_ui.get() {
                    admission.identity("submit")?;
                }
                if let Some(baseline) = codex_terminal_baseline.as_mut() {
                    crate::notice::terminal::confirm_and_save(
                        context,
                        &record,
                        baseline,
                        text,
                        admission.deadline,
                    );
                }
                Ok(Some(report))
            } else {
                press_enter()?;
                Ok(Some(send_submit::SubmitReport {
                    outcome: send_submit::SubmitOutcome::Unverified,
                    enter_presses: 1,
                    open_dialog: None,
                }))
            }
        } else {
            if text.as_deref().is_some_and(crate::text_is_bare_newline) {
                manual_input.arm(context, &record)?;
                admission.check(None, "submit")?;
                prepare_guarded_input(context, &mut record, submits, &mut input_prepared)?;
                delivery.dispatch();
                admission.send_key(SpecialKey::Enter, || {})?;
            }
            for key in &args.keys {
                if *key == SpecialKey::Enter {
                    manual_input.arm(context, &record)?;
                }
                admission.check(literal, "submit")?;
                prepare_guarded_input(context, &mut record, submits, &mut input_prepared)?;
                delivery.dispatch();
                admission.send_key(*key, || {})?;
            }
            Ok(None)
        }
    };
    let mut submission = match (after_paste(), literal) {
        (Ok(submission), _) => submission,
        (Err(error), Some(text)) => {
            let mut error = admission.report_owned_input(
                error,
                text,
                observed_paste,
                owned_placeholder.as_deref(),
            );
            let before_enter = first_enter && args.keys == [SpecialKey::Enter];
            let proven =
                before_enter && send_guard::placeholder::mark_cleared_before_enter(&mut error);
            let paste_gone = before_enter && send_guard::placeholder::paste_was_gone(&error);
            if (enter_refused && !proven) || paste_gone {
                // Somebody at the terminal may have submitted the prompt.
                delivery.dispatch();
            }
            return Err(error);
        }
        (Err(error), None) => return Err(error),
    };
    record.updated_at = ZonedDateTime::now().timestamp().to_string();
    write_session_record(context, &record)?;
    delivery.record_updated_at(&record);
    if let Some(target) = resume {
        submission = Some(codex_switch::confirm(
            context,
            &record,
            target,
            manual_input,
        )?);
        if let Some(evidence) = stranded.take() {
            stranded::confirm(context, &record.id, &evidence)?;
        }
    }
    if let Some(report) = submission
        && !command_ui.get()
        && ((report.outcome == send_submit::SubmitOutcome::Stuck && !unobserved_enter.get())
            || (claude_ack.is_none() && report.outcome == send_submit::SubmitOutcome::Unverified))
    {
        let error = CliError::runtime(
            if report.outcome == send_submit::SubmitOutcome::Stuck {
                "send-submit-stuck"
            } else {
                "send-submit-unconfirmed"
            },
            "guarded prompt submission was not confirmed; the delivery claim is retained",
            Some(json!({"id": record.id, "outcome": report.outcome,
                "enter_presses": report.enter_presses, "atomic": false})),
        );
        return Err(admission.report_owned_input(
            error,
            literal.expect("unconfirmed literal prompt"),
            observed_paste,
            owned_placeholder.as_deref(),
        ));
    }
    if let Some(ack) = claude_ack.as_mut() {
        ack.stranded_evidence = stranded.take();
    }
    if let Some(evidence) = stranded.as_mut()
        && submission.is_some_and(|report| {
            matches!(
                report.outcome,
                send_submit::SubmitOutcome::Submitted | send_submit::SubmitOutcome::Queued
            )
        })
    {
        evidence.submitted(context, &record)?;
    }
    Ok(SendResult {
        id: record.id,
        tmux_session: record.tmux_session,
        sent_text: text.is_some(),
        keys: args
            .keys
            .iter()
            .map(|key| key.as_str().to_string())
            .collect(),
        submission,
        guards: Some(send_guard::GuardReport { atomic: false }),
        native: None,
        command_dispatched: command_ui.get(),
        claude_ack,
    })
}

/// Publish control state only after final admission, immediately before input.
/// Once input may have reached the pane, retain these effects on later refusal.
fn prepare_guarded_input(
    context: &CliContext,
    record: &mut SessionRecord,
    submits: bool,
    prepared: &mut bool,
) -> Result<(), CliError> {
    if !*prepared {
        if submits {
            codex_account::authorize_terminal_input_locked(context, record)?;
        }
        auto_resume::cancel_for_manual_input_locked(
            context,
            &record.id,
            &Timestamp::now().to_string(),
        )?;
        *prepared = true;
    }
    Ok(())
}

pub(crate) fn run(context: &CliContext, mut args: cli::SendArgs) -> i32 {
    args.origin = Some(input_origin::Origin::Send { who: None });
    let format = args.format;
    match send_to_session(context, args) {
        Ok(result) => crate::render_single_success(
            crate::SEND_COMMAND,
            format,
            &result,
            crate::render_send_text,
        ),
        Err(mut error) => {
            if let Some(details) = error.0.details.as_mut()
                && details["pasted"] == true
            {
                details["draft_status"] = match (
                    details["cleared"].as_bool(),
                    details["remaining_input"].as_str(),
                ) {
                    (Some(true), Some("empty")) => json!("empty"),
                    (Some(true), Some("different_text" | "pasted_text")) => json!("preserved"),
                    _ => {
                        error.0.message.push_str(
                            ". Cleanup is indeterminate and a draft may remain. Please do not resend automatically.",
                        );
                        json!("indeterminate")
                    }
                };
            }
            crate::render_error(crate::SEND_COMMAND, format, error)
        }
    }
}

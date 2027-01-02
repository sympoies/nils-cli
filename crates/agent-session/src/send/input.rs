//! Shared pane input admission and delivery.
use crate::*;

pub(crate) fn send_input_unlocked(
    context: &CliContext,
    record: &SessionRecord,
    text: Option<&str>,
    keys: &[SpecialKey],
    tmux_bin: &Path,
    manual_input: Option<&mut ManualInputSection>,
    paste: (PasteMode, Option<&super::input_origin::Origin>),
) -> Result<(), CliError> {
    crate::conversation::ensure_input_available(context, record)?;
    send_guard::require_runtime_identity(context, record, tmux_bin)?;
    let _permission_admission =
        crate::cli::permission::input_admission(context, record, tmux_bin, text, keys)?;
    crate::auth_incident::recovery::guard_input(context, record, text, keys)?;
    deliver_input_unlocked(
        context,
        record,
        text,
        keys,
        (tmux_bin, &format!("{}:0.0", record.tmux_session)),
        manual_input,
        paste,
    )
}

/// Only a refusal at the composer gate proves that we withheld Enter.
#[derive(Debug)]
pub(crate) enum ConversationInputError {
    Refused(CliError),
    Unconfirmed(CliError),
}

impl From<CliError> for ConversationInputError {
    fn from(error: CliError) -> Self {
        Self::Unconfirmed(error)
    }
}

/// Clear already admitted an empty composer and owns the record lock. Never
/// retry Enter or remove a paste here, even if part of it still looks owned.
pub(crate) fn send_conversation_input_unlocked(
    context: &CliContext,
    record: &SessionRecord,
    text: &str,
    tmux_bin: &Path,
    manual_input: Option<&mut ManualInputSection>,
    paste: PasteMode,
) -> Result<(), ConversationInputError> {
    let keys = &[SpecialKey::Enter];
    let _permission_admission =
        crate::cli::permission::input_admission(context, record, tmux_bin, Some(text), keys)?;
    crate::auth_incident::recovery::guard_input(context, record, Some(text), keys)?;
    let target = format!("{}:0.0", record.tmux_session);
    deliver_input_unlocked(
        context,
        record,
        Some(text),
        &[],
        (tmux_bin, &target),
        None,
        (paste, None),
    )?;
    let admission = send_guard::Admission {
        stopped_idle: &Default::default(),
        context,
        record,
        args: &send_guard::GuardArgs {
            require_empty_composer: true,
            claude_structured_prompt: record.agent == "claude",
            codex_clear_prompt: record.agent == "codex",
            ..Default::default()
        },
        tmux_bin,
        verify_composer: true,
        deadline: std::time::Instant::now() + super::guarded_hold_budget(record, false),
    };
    let mut placeholder = None;
    let observed = admission
        .settle_paste(text, &mut placeholder)
        .map_err(|err| {
            ConversationInputError::Refused(admission.report_preserved_input(err, text, false))
        })?;
    if let Some(section) = manual_input {
        section.arm(context, record)?;
    }
    admission
        .check_clear_submit(text, &mut placeholder)
        .map_err(|err| {
            ConversationInputError::Refused(admission.report_preserved_input(err, text, observed))
        })?;
    send_tmux_key(tmux_bin, &target, SpecialKey::Enter)?;
    Ok(())
}

/// The sealed command can only be constructed by the restart controller after
/// identity/idle admission and input fencing. External send paths cannot opt
/// out of quarantine, even when their text happens to be `/exit`.
pub(crate) fn send_restart_exit_unlocked(
    context: &CliContext,
    record: &SessionRecord,
    command: crate::restart::ProviderExitCommand<'_>,
    tmux_bin: &Path,
) -> Result<(), CliError> {
    let (text, pane) = command.into_parts();
    let target = format!("{}:0.0", record.tmux_session);
    deliver_input_unlocked(
        context,
        record,
        Some(text),
        &[SpecialKey::Enter],
        (tmux_bin, pane.unwrap_or(&target)),
        None,
        (PasteMode::Raw, None),
    )
}

fn deliver_input_unlocked(
    context: &CliContext,
    record: &SessionRecord,
    text: Option<&str>,
    keys: &[SpecialKey],
    (tmux_bin, target): (&Path, &str),
    mut manual_input: Option<&mut ManualInputSection>,
    (paste_mode, origin): (PasteMode, Option<&super::input_origin::Origin>),
) -> Result<(), CliError> {
    structured_runtime::ensure_terminal_writable(record)?;
    let mut pasted_literal_text = false;
    if let Some(text) = text {
        if text_is_bare_newline(text) {
            if let Some(section) = manual_input.as_deref_mut() {
                section.arm(context, record)?;
            }
            send_tmux_key(tmux_bin, target, SpecialKey::Enter)?;
        } else {
            let nonce = uuid::Uuid::new_v4();
            let buffer_name = format!("{}-send-{nonce}", record.id);
            let temp = session_dir(context, &record.id).join(format!("send-input-{nonce}"));
            write_private_file(&temp, text.as_bytes())?;
            if let Err(error) = crate::send::input_origin::record_with_origin(
                context,
                record,
                text,
                crate::send::input_origin::Kind::Send,
                origin,
            ) {
                let _ = fs::remove_file(&temp);
                return Err(error);
            }
            let result = load_and_paste_buffer_with_timeout(
                tmux_bin,
                &buffer_name,
                target,
                &temp,
                PANE_INPUT_COMMAND_TIMEOUT,
                paste_mode,
            );
            let _ = fs::remove_file(&temp);
            result?;
            pasted_literal_text = true;
        }
    }
    if let Some(delay) = post_paste_settle_delay(pasted_literal_text, !keys.is_empty()) {
        thread::sleep(delay);
    }
    for key in keys {
        if *key == SpecialKey::Enter
            && let Some(section) = manual_input.as_deref_mut()
        {
            section.arm(context, record)?;
        }
        send_tmux_key(tmux_bin, target, *key)?;
    }
    Ok(())
}

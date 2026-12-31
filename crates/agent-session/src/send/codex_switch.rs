//! Codex can replace the composer or wait on the proxy during a conversation switch.
use super::*;
use crate::session_model::provider_session_matches;

use nils_common::shell::{AnsiStripMode, strip_ansi};

pub(crate) fn admit(pane: &str, stage: &str) -> Result<(), CliError> {
    if read_only(pane) {
        return Err(CliError::runtime(
            "session-terminal-input-read-only",
            "Codex shows this conversation as read-only. Use the session that has it open.",
            Some(json!({
                "stage": stage, "pasted": false, "submitted": false,
                "retryable": false, "next_action": "use_owning_session",
                "recovery": {"safe_to_retry": false, "action": "use_owning_session"}
            })),
        ));
    }
    Ok(())
}

// Codex 0.180.0 wraps the locked banner and retry hint on narrow panes.
// Only look below the last prompt so a historical banner cannot block a send.
fn read_only(pane: &str) -> bool {
    let Some((_, footer)) = pane.rsplit_once('🔒') else {
        return false;
    };
    let footer = strip_ansi(footer, AnsiStripMode::CsiSgrOnly);
    let mut words = footer.split_whitespace();
    !footer
        .lines()
        .any(|line| line.trim_start().starts_with('›'))
        && "This conversation is open in another app r to retry"
            .split_whitespace()
            .all(|word| words.next() == Some(word))
}

pub(super) fn resume_target<'a>(
    record: &SessionRecord,
    text: Option<&'a str>,
    keys: &[SpecialKey],
) -> Option<&'a str> {
    if keys != [SpecialKey::Enter] || !codex_app_server::runtime_is_supported(record) {
        return None;
    }
    let text = text?.trim();
    if text.contains(['\n', '\r']) {
        return None;
    }
    let mut words = text.split_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some("/resume"), Some(target), None) => Some(target),
        _ => None,
    }
}

pub(super) fn confirm(
    context: &CliContext,
    record: &SessionRecord,
    target: &str,
    manual_input: ManualInputSection,
) -> Result<send_submit::SubmitReport, CliError> {
    // The proxy needs the record lock to bind the new thread. Keep other
    // senders out of the old composer across that handoff. Enter was already
    // sent, so failure to secure the handoff also leaves the outcome unknown.
    let _input = crate::conversation::fence_resume_input(&session_dir(context, &record.id))
        .ok_or_else(unconfirmed)?;
    drop(manual_input);
    let deadline = Instant::now() + send_submit::HOLD_BUDGET;
    while !provider_session_matches(record, target) && Instant::now() < deadline {
        let Ok(current) = load_session_record(context, &record.id) else {
            break;
        };
        if ensure_same_session_identity(record, &current).is_err() {
            break;
        }
        if provider_session_matches(&current, target) {
            return Ok(send_submit::SubmitReport {
                outcome: send_submit::SubmitOutcome::Submitted,
                enter_presses: 1,
                open_dialog: None,
            });
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(unconfirmed())
}

fn unconfirmed() -> CliError {
    CliError::runtime(
        "send-submit-unconfirmed",
        "Codex /resume outcome is unknown. Check the active conversation before retrying.",
        Some(json!({
            "outcome": "unverified", "enter_presses": 1,
            "retryable": false, "next_action": "inspect_session",
            "recovery": {"safe_to_retry": false, "action": "inspect_session"}
        })),
    )
}

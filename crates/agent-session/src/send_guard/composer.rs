//! Admission shared by direct structured replies. The caller holds the record lock.
use super::{capture_styled, send_submit};
use crate::{CliError, PANE_OBSERVATION_COMMAND_TIMEOUT, SessionRecord};
use send_submit::Unobserved;
use serde_json::json;
use std::{path::Path, time::Duration};

// A stale interruption or queued text can separate the status from the prompt.
// Beyond the nearest row, require a status-shaped hint in the current turn.
// A verbatim status there is indistinguishable from a live one, so refuse.
pub(super) fn codex_busy(pane: &str) -> bool {
    use nils_common::shell::{AnsiStripMode, strip_ansi};

    let plain = strip_ansi(pane, AnsiStripMode::CsiSgrOnly);
    let mut rows = plain.lines().rev();
    rows.any(|row| row.starts_with('›'))
        && rows
            .take_while(|row| !row.starts_with('›'))
            .map(str::trim)
            .filter(|row| !row.is_empty())
            .enumerate()
            .any(|(index, row)| {
                let row = row.to_ascii_lowercase();
                (index == 0 && row.contains("esc to interrupt"))
                    || (!row.starts_with('>')
                        && row.contains('(')
                        // Codex may append a truncated background terminal summary.
                        && (row.ends_with("esc to interrupt)")
                            || row.contains("esc to interrupt) · ")))
            })
}

pub(super) fn draft_text<'a>(
    agent: &str,
    input: &'a str,
    tmux: &Path,
    target: &str,
    timeout: Duration,
) -> Option<&'a str> {
    if agent != "codex" || !input.ends_with(' ') {
        return Some(input);
    }
    let (pane, cursor) = super::observation::pane_and_cursor(tmux, target, timeout)?;
    send_submit::codex_draft_text(input, &pane, cursor)
}

pub(crate) fn require_empty_composer(
    context: &crate::CliContext,
    record: &SessionRecord,
    tmux_bin: &Path,
) -> Result<(), CliError> {
    require_empty_composer_within(context, record, tmux_bin, crate::send_submit::HOLD_BUDGET)
}

/// `hold` bounds only the stale-draft cleanup; the production budget is the
/// default above. Tests whose fixture spawns processes pass a wider one so a
/// slow host cannot turn cleanup into a refusal.
pub(crate) fn require_empty_composer_within(
    context: &crate::CliContext,
    record: &SessionRecord,
    tmux_bin: &Path,
    hold: std::time::Duration,
) -> Result<(), CliError> {
    let target = format!("{}:0.0", record.tmux_session);
    let pane = capture_styled(tmux_bin, &target, PANE_OBSERVATION_COMMAND_TIMEOUT);
    super::check_claude_conversation(context, record, "admission")?;
    if let Some(pane) = &pane {
        super::check_fork(record, pane, "admission")?;
    }
    let input = pane
        .as_deref()
        .ok_or(Unobserved::CaptureFailed)
        .and_then(|pane| send_submit::direct_composer_observation(&record.agent, pane));
    let draft = input.as_deref().ok().and_then(|text| {
        draft_text(
            &record.agent,
            text,
            tmux_bin,
            &target,
            PANE_OBSERVATION_COMMAND_TIMEOUT,
        )
    });
    let stale = super::drafts::observe(context, record, draft)?;
    if let Some(text) = draft
        && !text.is_empty()
        && stale
        && super::drafts::clear_observed(
            context,
            record,
            tmux_bin,
            text,
            std::time::Instant::now() + hold,
        )?
    {
        return Ok(());
    }
    let unobserved = match input.as_deref() {
        Ok("") => return Ok(()),
        Ok(_) => None,
        Err(reason) => Some(*reason),
    };
    let (code, message) = if unobserved.is_none() {
        ("composer-not-empty", "composer contains an owner draft")
    } else if record.agent == "claude" && unobserved == Some(Unobserved::RegionNotSingleRow) {
        (
            "composer-unobservable",
            "multi-row composer cannot be read exactly; send or clear the draft first",
        )
    } else {
        (
            "composer-unobservable",
            "composer content cannot be observed exactly",
        )
    };
    let mut details = json!({
        "id": record.id, "stage": "admission", "pasted": false, "submitted": false,
        "atomic": false,
    });
    if let (Some(reason), Some(map)) = (unobserved, details.as_object_mut()) {
        map.insert("observation".to_string(), json!(reason.as_str()));
    }
    Err(CliError::data(code, message, Some(details)))
}

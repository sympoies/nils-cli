//! Screen admission for external Claude versions outside the 2.1.317 hook audit.
use std::{fs::File, path::Path};

use crate::{CliContext, CliError, SessionRecord, SpecialKey, activity};
use serde_json::json;

/// Retain the ingress fence across the immediate write. The caller holds the
/// record lock; no provider version result or pane observation is cached.
pub(crate) fn input_admission(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
    text: Option<&str>,
    keys: &[SpecialKey],
) -> Result<Option<File>, CliError> {
    let ingress = super::terminal_admission(context, record)?;
    if record.agent != "claude" || !activity::claude_attention::has_permission(context, record)? {
        return Ok(ingress);
    }
    // The version admission above permits only positively identified releases
    // outside Claude Code 2.1.317. A batch could outlive the dialog after its
    // first Enter; arbitrary text could edit tool input or save a rule.
    let key = input_key(text, keys)?;
    match observe(record, tmux) {
        Some(Dialog::Permission) => {}
        Some(Dialog::Plan) if key == SpecialKey::Escape => {}
        Some(Dialog::Plan) => {
            return Err(CliError::runtime(
                "permission-terminal-input-unsupported",
                "Claude plan approval accepts only Escape for dismissal. Attach to review the plan.",
                None,
            ));
        }
        None => return Err(unobservable_dialog()),
    }
    crate::write_private_file(
        &crate::session_dir(context, &record.id).join("permission-terminal-admission.json"),
        &serde_json::to_vec(&json!({
            "schema_version": "agent-session.permission-terminal-admission.v1",
            "runtime_id": record.runtime.as_ref().map(|r| &r.launch_id),
            "reason": "permission-provider-version-unsupported",
            "key": key.as_str(),
            "checked_at": jiff::Timestamp::now().to_string(),
        }))
        .expect("terminal admission serializes"),
    )?;
    Ok(ingress)
}

pub(crate) fn unobservable_dialog() -> CliError {
    CliError::runtime(
        "permission-dialog-unobservable",
        "Claude permission dialog is not visible; inspect the attached terminal before retrying",
        None,
    )
}

pub(super) fn input_key(text: Option<&str>, keys: &[SpecialKey]) -> Result<SpecialKey, CliError> {
    match (text, keys) {
        (
            None,
            [key @ (SpecialKey::Enter | SpecialKey::Escape | SpecialKey::Up | SpecialKey::Down)],
        ) => Ok(*key),
        (Some(text), []) if crate::text_is_bare_newline(text) => Ok(SpecialKey::Enter),
        _ => Err(CliError::runtime(
            "permission-terminal-input-unsupported",
            "Claude permission input requires one Enter, Escape, Up or Down key, or a bare newline alone",
            None,
        )),
    }
}

/// Claude Code 2.1.354 spells permission footers lower case as a closed,
/// ordered list of hints separated by ` · ` and ending with `esc to cancel`.
/// Optional hints may be omitted (for example `tab to amend` while a
/// `Yes, and ...` choice is selected), and narrow panes can wrap the footer
/// across rows.
const OPTIONAL_FOOTER_HINTS: [&str; 2] = ["tab to amend", "ctrl+x r to report unwanted prompt"];
const CANCEL_FOOTER_HINT: &str = "esc to cancel";

fn permission_footer(rows: &[&str]) -> bool {
    if rows.is_empty() {
        return false;
    }
    let joined = rows.join(" ");
    let mut parts = joined.split(" · ").peekable();
    for hint in OPTIONAL_FOOTER_HINTS {
        if parts.peek().is_some_and(|part| *part == hint) {
            parts.next();
        }
    }
    parts.next() == Some(CANCEL_FOOTER_HINT) && parts.next().is_none()
}

/// Claude Code 2.1.354 file dialogs name the action and the file: each question
/// is one of these leading texts, the file's base name and a question mark.
const FILE_QUESTIONS: [&str; 3] = [
    "Do you want to create ",
    "Do you want to make this edit to ",
    "Do you want to overwrite ",
];

fn question_row(row: &str) -> bool {
    row == "Do you want to proceed?"
        || row == "Allow this action?"
        || FILE_QUESTIONS.iter().any(|lead| {
            row.strip_prefix(lead)
                .and_then(|rest| rest.strip_suffix('?'))
                // `? ` inside the name is a second sentence, not a file.
                .is_some_and(|name| !name.trim().is_empty() && !name.contains("? "))
        })
}

pub(super) enum Dialog {
    Permission,
    Plan,
}

/// Keep the bounded observation in memory only. It can contain tool arguments.
pub(super) fn observe(record: &SessionRecord, tmux: &Path) -> Option<Dialog> {
    let target = format!("{}:0.0", record.tmux_session);
    let pane =
        crate::send_guard::capture_styled(tmux, &target, crate::PANE_OBSERVATION_COMMAND_TIMEOUT)?;
    if crate::conversation::unfollowed::fork_composer(&pane) {
        return None;
    }
    let plain =
        nils_common::shell::strip_ansi(&pane, nils_common::shell::AnsiStripMode::CsiAnyTerminator);
    let mut rows: Vec<_> = plain.lines().filter(|r| !r.trim().is_empty()).collect();
    // Claude Code 2.1.325 can draw the terminal title rule below the dialog.
    // Keep the original row for the stricter unnumbered dialog check.
    let title = rows.pop_if(|row| {
        let r = row.trim();
        r.starts_with('─') && r.chars().any(|c| c != '─' && !c.is_whitespace())
    });
    for row in &mut rows {
        *row = row.trim();
    }
    if plan_dialog(&rows) {
        return Some(Dialog::Plan);
    }
    let start = rows.iter().rposition(|r| question_row(r))?;
    let dialog = &rows[start + 1..];
    (permission_dialog(dialog) || unnumbered_permission_dialog(dialog, title))
        .then_some(Dialog::Permission)
}

// Claude Code 2.1.354. A long plan can scroll its heading out of view.
// Require the entire control block at the bottom, including one selection.
fn plan_dialog(rows: &[&str]) -> bool {
    let [
        lead @ ..,
        second,
        third,
        "shift+tab to approve with this feedback",
        footer,
    ] = rows
    else {
        return false;
    };
    // Entering /plan from bypassPermissions offers a mode switch. At 80
    // columns only its final word moves to a separate physical row.
    let (lead, wrapped) = match lead.strip_suffix(&["session"]) {
        Some(prefix) => (prefix, true),
        None => (lead, false),
    };
    let [.., rule, "Would you like to proceed?", first] = lead else {
        return false;
    };
    let choices = [*first, *second, *third];
    let [first, second, third] = choices.map(|row| row.strip_prefix("❯ ").unwrap_or(row));
    rule.chars().all(|c| c == '─')
        && choices.iter().filter(|row| row.starts_with('❯')).count() == 1
        && matches!(
            (first, wrapped),
            ("1. Yes, and use auto mode", false)
                | (
                    "1. Yes, and switch to BYPASS PERMISSIONS (no further prompts) for this session",
                    false
                )
                | (
                    "1. Yes, and switch to BYPASS PERMISSIONS (no further prompts) for this",
                    true
                )
        )
        && second == "2. Yes, manually approve edits"
        && third == "3. Tell Claude what to change"
        && footer
            .strip_prefix("ctrl+g to edit in ")
            .and_then(|row| row.strip_suffix(".md · esc to cancel"))
            .and_then(|row| row.split_once(" · "))
            .is_some_and(|(editor, path)| {
                !editor.is_empty()
                    && (path.starts_with("~/.claude/plans/")
                        || path.starts_with("~/.claud…/")
                        || path.starts_with('…'))
            })
}

// Claude Code 2.1.354 tool dialogs put No first and omit the numbers.
fn unnumbered_permission_dialog(dialog: &[&str], title: Option<&str>) -> bool {
    matches!(
        dialog,
        ["❯ No", "Yes", footer @ ..] | ["No", "❯ Yes", footer @ ..]
            if permission_footer(footer)
    ) && title.is_none_or(unnumbered_title_rule)
}

// The leading rule shrinks for long titles. The right edge is always one dash.
fn unnumbered_title_rule(row: &str) -> bool {
    let Some(rest) = row.strip_prefix("───") else {
        return false;
    };
    rest.trim_start_matches('─')
        .strip_prefix(' ')
        .and_then(|s| s.strip_suffix(" ─"))
        .is_some_and(|title| {
            !title.is_empty()
                && title == title.trim()
                && !title.contains(|c: char| c == '─' || c.is_control())
        })
}

fn numbered_choice(row: &str) -> Option<&str> {
    let row = row.strip_prefix('❯').unwrap_or(row).trim();
    let (number, label) = row.split_once(". ")?;
    (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then_some(label)
}

fn permission_dialog(dialog: &[&str]) -> bool {
    // A historical permission frame above a composer is not a live dialog.
    let Some(last_choice) = dialog
        .iter()
        .rposition(|row| numbered_choice(row).is_some())
    else {
        return false;
    };
    let footer = &dialog[last_choice + 1..];
    let choices: Vec<_> = dialog[..=last_choice]
        .iter()
        .filter_map(|row| numbered_choice(row))
        .collect();
    let footer_ok =
        permission_footer(footer) || matches!(footer, [row] if row.starts_with("Esc to cancel"));
    footer_ok
        && dialog.iter().filter(|r| r.starts_with('❯')).count() == 1
        && dialog.iter().filter(|r| r.starts_with('❯')).all(|r| {
            numbered_choice(r)
                .is_some_and(|label| label == "Yes" || label == "No" || label.starts_with("Yes, "))
        })
        && !dialog.iter().any(|r| r.starts_with('─'))
        && choices.contains(&"Yes")
        && choices.contains(&"No")
}

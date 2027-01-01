//! Claude Code transcript JSONL reader (format is internal and
//! version-dependent; pinned to the tested fixtures).

use std::collections::HashMap;

use serde_json::Value;

use super::claude_fork::{self, Origin};
use super::claude_versions::{SkippedPrompts, VersionRange, Versions};
use super::{Draft, Row, RowBuilder, known_stop_reason};

/// Leading markup of input that a task, peer, hook or local command produced.
/// It shares the shapes of a prompt but is a notice, not a human row.
const MACHINE_PREFIXES: [&str; 7] = [
    "<task-notification",
    "<cross-session-message",
    "<agent-message",
    "<system-reminder",
    "<bash-",
    "<local-command-",
    "<command-",
];

/// Whether Claude Code wrote this prompt itself, as for a finished task.
pub fn is_machine_prompt(text: &str) -> bool {
    let text = text.trim_start();
    MACHINE_PREFIXES
        .iter()
        .any(|prefix| text.starts_with(prefix))
}

/// Claude writes this `user` row when a turn is interrupted.
pub(super) const INTERRUPT_MARKER: &str = "[Request interrupted by user";

struct Turn {
    id: String,
    /// The position of the row that started it.
    start: usize,
    final_text: Option<Final>,
    model: Option<String>,
    effort: Option<String>,
    /// A tool call follows the candidate, so the turn has not ended with it.
    open: bool,
}

impl Turn {
    fn new(id: &str, start: usize) -> Self {
        Self {
            id: id.to_string(),
            start,
            final_text: None,
            model: None,
            effort: None,
            open: false,
        }
    }
}

struct Final {
    provider: String,
    text: String,
    ts: String,
    uuid: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    stop_reason: Option<String>,
}

pub(super) fn parse(
    files: &[&str],
    build: &mut RowBuilder,
    unattributed: &mut usize,
) -> (Vec<Row>, Versions) {
    let mut rows = Vec::new();
    let mut seen = HashMap::new();
    // The first position of each row.
    let mut firsts: Vec<usize> = Vec::new();
    let mut turn: Option<Turn> = None;
    let mut last_interrupted: Option<String> = None;
    let mut skipped = SkippedPrompts::default();
    let mut oldest = VersionRange::Unknown;
    let mut old_rows = Vec::new();

    let lines = files.iter().flat_map(|file| claude_fork::rows(file));
    for (line, origin, back) in lines {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        // Rotated or continued files repeat rows; the provider uuid is the
        // identity. A repeated row keeps its first position.
        let uuid = row["uuid"].as_str();
        let position = firsts.len();
        let first = uuid.map_or(position, |uuid| {
            *seen.entry(uuid.to_string()).or_insert(position)
        });
        firsts.push(first);
        if first != position {
            continue;
        }
        let ts = row["timestamp"].as_str().unwrap_or_default();
        let prompt = prompt_text(&row);
        oldest = oldest.min(VersionRange::of(&row));
        let own_row = back.map(|back| firsts[position - back]);
        let in_turn = turn
            .as_ref()
            .is_some_and(|turn| own_row >= Some(turn.start));
        // An unproven answer is never stored. But when it continues the active
        // turn, that turn did not end with the answer before it.
        let continues = in_turn && row["type"] == "assistant";
        let reason = match origin {
            Origin::Own => None,
            Origin::Unproven if continues => None,
            Origin::MarkedCopy => Some(&mut skipped.marked_copy),
            Origin::OldVersion => Some(&mut skipped.old_version),
            Origin::Unproven => Some(&mut skipped.before_first_own_row),
        };
        if let Some(reason) = reason {
            // The turn of an earlier file ends where another one starts. A row
            // such as a tool result does not start one, so the turn goes on.
            let starts = row["promptId"].is_string() || prompt.is_some() || is_command(&row);
            let other = |turn: &Turn| row["promptId"].as_str() != Some(turn.id.as_str());
            if row["type"] == "user" && (starts || !in_turn) && turn.as_ref().is_some_and(other) {
                flush(&mut turn, build, &mut rows);
            }
            let prompt = prompt.or_else(|| queued_text(&row));
            // `/clear` starts a transcript, but runs no turn.
            let command = is_command(&row) && !is_clear(&row);
            *reason += usize::from(prompt.is_some());
            *unattributed += usize::from(prompt.is_some() || command);
            if origin == Origin::OldVersion {
                old_rows.extend(old_row(&row, prompt, build));
            }
            continue;
        }
        match row["type"].as_str() {
            Some("user") => {
                if is_interrupt_marker(&row) {
                    let row_prompt_id = row["promptId"].as_str();
                    let matches_turn =
                        |active: &Turn| row_prompt_id.is_none_or(|id| active.id == id);
                    if let Some(active) = turn.as_mut().filter(|active| matches_turn(active)) {
                        let interrupted_id = (!active.id.is_empty()).then(|| active.id.clone());
                        if let Some(done) = active.final_text.as_mut() {
                            done.stop_reason = Some("cancelled".to_string());
                        } else if let Some(provider) = stated_session(&row) {
                            active.open = false;
                            active.final_text = Some(Final {
                                provider: provider.to_string(),
                                text: String::new(),
                                ts: ts.to_string(),
                                uuid: uuid.map(str::to_string),
                                model: active.model.clone(),
                                effort: active.effort.clone(),
                                stop_reason: Some("cancelled".to_string()),
                            });
                        } else {
                            *unattributed += 1;
                        }
                        flush(&mut turn, build, &mut rows);
                        last_interrupted = interrupted_id;
                        continue;
                    }
                    // An interrupt row without a new promptId, or repeating the
                    // just-interrupted turn's promptId, does not start a turn.
                    if row_prompt_id.is_none()
                        || row_prompt_id.is_some_and(|id| last_interrupted.as_deref() == Some(id))
                    {
                        continue;
                    }
                }
                // Injected input runs a turn of its own. Its answer must not
                // become the answer of the human turn before it.
                if let Some(id) = row["promptId"].as_str()
                    && row["isCompactSummary"].as_bool() != Some(true)
                    && turn
                        .as_ref()
                        .is_none_or(|turn| !turn.id.is_empty() && turn.id != id)
                {
                    flush(&mut turn, build, &mut rows);
                    turn = Some(Turn::new(id, position));
                    last_interrupted = None;
                }
                let Some(text) = prompt else {
                    continue;
                };
                // Only promptId is a valid turn component; without one the
                // key falls back to the text hash.
                let key = row["promptId"].as_str().unwrap_or_default();
                // A copied row keeps its original session; one that does
                // not state it is skipped and counted, never guessed.
                flush(&mut turn, build, &mut rows);
                last_interrupted = None;
                let Some(provider) = stated_session(&row) else {
                    *unattributed += 1;
                    continue;
                };
                rows.extend(build.build(Draft {
                    cls: "human",
                    ts,
                    turn_id: key,
                    provider_session_id: provider,
                    provider_msg_id: uuid,
                    text: &text,
                    model: None,
                    effort: None,
                    stop_reason: None,
                    incomplete: false,
                }));
                turn = Some(Turn::new(key, position));
            }
            Some("attachment") => {
                let Some(text) = queued_text(&row) else {
                    continue;
                };
                // A queued prompt inherits only the promptId of the nearest
                // preceding human turn; its session is its own.
                let Some(turn) = turn.as_mut() else { continue };
                let Some(provider) = stated_session(&row) else {
                    *unattributed += 1;
                    continue;
                };
                // The final answer follows the turn's last human row, so an
                // answer given before this prompt no longer counts.
                turn.final_text = None;
                turn.open = false;
                rows.extend(build.build(Draft {
                    cls: "human",
                    ts,
                    turn_id: &turn.id,
                    provider_session_id: provider,
                    provider_msg_id: uuid,
                    text: &text,
                    model: None,
                    effort: None,
                    stop_reason: None,
                    incomplete: false,
                }));
            }
            Some("assistant") => {
                let Some(turn) = turn.as_mut() else { continue };
                let own = origin == Origin::Own;
                if own && let Some(model) = row["message"]["model"].as_str() {
                    turn.model = Some(model.to_string());
                }
                if own && let Some(eff) = effort(&row["effort"]) {
                    turn.effort = Some(eff);
                }
                let mut last_text = None;
                for block in row["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("tool_use") => turn.open = true,
                        Some("text") => {
                            let text = block["text"].as_str().filter(|t| !t.trim().is_empty());
                            if text.is_some() {
                                last_text = text;
                                turn.open = false;
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(text) = last_text {
                    let Some(provider) = stated_session(&row).filter(|_| own) else {
                        *unattributed += 1;
                        // The skipped text is the newer answer; keeping the
                        // earlier one would promote text from before it.
                        turn.final_text = None;
                        continue;
                    };
                    turn.final_text = Some(Final {
                        provider: provider.to_string(),
                        text: text.to_string(),
                        ts: ts.to_string(),
                        uuid: uuid.map(str::to_string),
                        model: row["message"]["model"].as_str().map(str::to_string),
                        effort: effort(&row["effort"]),
                        stop_reason: known_stop_reason(row["message"]["stop_reason"].as_str())
                            .map(str::to_string),
                    });
                }
            }
            _ => {}
        }
    }
    // The transcript can end while the turn runs. Text before a tool call is
    // not its answer yet; a later import finds the real one.
    if build.keeps_last(turn.as_ref().is_some_and(|turn| turn.open)) {
        flush(&mut turn, build, &mut rows);
    }
    let versions = Versions {
        oldest,
        skipped,
        old_rows,
    };
    (rows, versions)
}

fn flush(turn: &mut Option<Turn>, build: &mut RowBuilder, rows: &mut Vec<Row>) {
    let Some(Turn {
        id,
        final_text,
        open,
        ..
    }) = turn.take()
    else {
        return;
    };
    let answer = final_text.and_then(|done| {
        build.build(Draft {
            cls: "final",
            ts: &done.ts,
            turn_id: &id,
            provider_session_id: &done.provider,
            provider_msg_id: done.uuid.as_deref(),
            text: &done.text,
            model: done.model.as_deref(),
            effort: done.effort.as_deref(),
            stop_reason: done.stop_reason.as_deref(),
            incomplete: open,
        })
    });
    rows.extend(answer);
}

/// The prompt or answer in a row of a version that leaves no sign of a copy.
fn old_row(row: &Value, prompt: Option<String>, build: &mut RowBuilder) -> Option<Row> {
    let (cls, text) = match prompt {
        Some(text) => ("human", text),
        None => ("final", answer_text(row)?.to_string()),
    };
    build.build(Draft {
        cls,
        ts: row["timestamp"].as_str().unwrap_or_default(),
        turn_id: row["promptId"].as_str().unwrap_or_default(),
        provider_session_id: stated_session(row).unwrap_or_default(),
        provider_msg_id: row["uuid"].as_str(),
        text: &text,
        model: None,
        effort: None,
        stop_reason: None,
        incomplete: false,
    })
}

/// The last text in an answer row.
fn answer_text(row: &Value) -> Option<&str> {
    let blocks = row["message"]["content"].as_array()?.iter().rev();
    let mut texts = blocks.filter_map(|block| block["text"].as_str());
    let text = texts.find(|text| !text.trim().is_empty());
    text.filter(|_| row["type"] == "assistant")
}

/// The input of a slash command. Its expansion follows in an `isMeta` row.
pub(super) fn is_command(row: &Value) -> bool {
    row["type"] == "user"
        && row["isMeta"].as_bool() != Some(true)
        && row["message"]["content"]
            .as_str()
            .is_some_and(|text| text.starts_with("<command-"))
}

fn is_clear(row: &Value) -> bool {
    let text = row["message"]["content"].as_str();
    text.is_some_and(|text| text.starts_with("<command-name>/clear<"))
}

/// Only an exact marker without a human source can interrupt a turn.
fn is_interrupt_marker(row: &Value) -> bool {
    if row["type"] != "user"
        || row["isMeta"].as_bool() == Some(true)
        || row["isCompactSummary"].as_bool() == Some(true)
        || row["isVisibleInTranscriptOnly"].as_bool() == Some(true)
        || row["origin"]["kind"].as_str() == Some("human")
        || matches!(
            row["promptSource"].as_str(),
            Some("typed" | "queued" | "suggestion_accepted")
        )
    {
        return false;
    }
    let Some(text) = raw_user_text(&row["message"]["content"]) else {
        return false;
    };
    matches!(
        text.as_str(),
        "[Request interrupted by user]" | "[Request interrupted by user for tool use]"
    )
}

/// The text of a prompt that a human wrote.
pub(super) fn prompt_text(row: &Value) -> Option<String> {
    if row["type"] != "user"
        || row["isMeta"].as_bool() == Some(true)
        || row["isCompactSummary"].as_bool() == Some(true)
        // Rows with no origin are human prompts (spec); a stated
        // origin other than human is not.
        || row["origin"]["kind"].as_str().is_some_and(|k| k != "human")
        || row["promptSource"].as_str() == Some("system")
        || row["isVisibleInTranscriptOnly"].as_bool() == Some(true)
    {
        return None;
    }
    user_text(&row["message"]["content"])
}

/// The text of a prompt that a human wrote while a turn ran.
fn queued_text(row: &Value) -> Option<String> {
    let queued = &row["attachment"];
    let stated = |value: &Value, own: &str| value.as_str().is_none_or(|value| value == own);
    if row["type"] != "attachment"
        || queued["type"] != "queued_command"
        || row["isMeta"].as_bool() == Some(true)
        || row["isCompactSummary"].as_bool() == Some(true)
        || queued["isMeta"].as_bool() == Some(true)
        || !stated(&queued["commandMode"], "prompt")
        || !stated(&queued["origin"]["kind"], "human")
    {
        return None;
    }
    user_text(&queued["prompt"])
}

/// Plain string, or the text blocks of a block list. Any other block kind
/// (tool results, images) is dropped; a list with no text yields `None`.
fn raw_user_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => Some(
            blocks
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => None,
    }
}

fn user_text(content: &Value) -> Option<String> {
    let text = raw_user_text(content)?;
    let trimmed = text.trim_start();
    let machine = trimmed.starts_with(INTERRUPT_MARKER) || is_machine_prompt(trimmed);
    (!trimmed.is_empty() && !machine).then_some(text)
}

/// Lowercase level string, from a string or an object with `level`.
fn effort(value: &Value) -> Option<String> {
    value
        .as_str()
        .or_else(|| value["level"].as_str())
        .map(str::to_lowercase)
}

/// The row's own non-empty `sessionId`; a row that does not state one is not
/// attributed to any session.
pub(super) fn stated_session(row: &Value) -> Option<&str> {
    row["sessionId"].as_str().filter(|id| !id.is_empty())
}

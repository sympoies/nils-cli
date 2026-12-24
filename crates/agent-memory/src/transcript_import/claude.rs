//! Claude Code transcript JSONL reader (format is internal and
//! version-dependent; pinned to the tested fixtures).

use std::collections::HashSet;

use serde_json::Value;

use super::claude_versions::{SkippedPrompts, VersionRange, Versions};
use super::{Draft, Row, RowBuilder, known_stop_reason};
use crate::Cls;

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
/// Claude writes this `user` row when a turn is interrupted.
const INTERRUPT_MARKER: &str = "[Request interrupted by user";

/// The rows read so far. Those of the present file start at `file_start`.
#[derive(Default)]
struct Rows {
    all: Vec<Row>,
    file_start: usize,
}

struct Turn {
    id: String,
    /// The turn started in an earlier file of the conversation.
    earlier_file: bool,
    final_text: Option<Final>,
    /// A tool call follows the candidate, so the turn has not ended with it.
    open: bool,
}

impl Turn {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_string(),
            earlier_file: false,
            final_text: None,
            open: false,
        }
    }
}

/// What a user row asks for.
#[derive(Clone, Copy, PartialEq)]
enum Input {
    Prompt,
    Command,
    /// Something else that runs a turn, such as a shell command.
    Other,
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

impl Rows {
    /// Drops the rows of this file so far. The result has the time of each
    /// prompt.
    fn drop_copies(&mut self) -> Vec<String> {
        let copies = self.all.drain(self.file_start..);
        let prompts = copies.filter(|row| row.cls != Cls::Final);
        prompts.map(|row| row.ts).collect()
    }

    /// The same, but only the prompts of one turn.
    fn drop_prompts(&mut self, turn_id: &str) -> usize {
        let (before, mut index) = (self.all.len(), 0);
        self.all.retain(|row| {
            index += 1;
            index <= self.file_start || row.turn_id != turn_id || row.cls == Cls::Final
        });
        before - self.all.len()
    }
}

pub(super) fn parse(
    files: &[&str],
    build: &mut RowBuilder,
    unattributed: &mut usize,
) -> (Vec<Row>, Versions) {
    let mut rows = Rows::default();
    let mut seen = HashSet::new();
    let mut turn: Option<Turn> = None;
    // The commands of this file so far. They run a turn but are not stored.
    let mut commands = 0;
    // The `promptId` of the last input of this file that has an answer.
    let mut answered: Option<String> = None;
    let mut prompted: Option<String> = None;
    // The last input, while it has no answer.
    let mut waiting: Option<(String, Input)> = None;
    let mut skipped = SkippedPrompts::default();
    let mut oldest = VersionRange::Unknown;
    let mut old_prompts = Vec::new();

    let lines = files.iter().flat_map(|file| {
        let lines = file.lines().enumerate();
        lines.map(|(index, line)| (index == 0, line))
    });
    for (first, line) in lines {
        if first {
            (rows.file_start, answered, prompted) = (rows.all.len(), None, None);
            (commands, waiting) = (0, None);
            if let Some(turn) = turn.as_mut() {
                turn.earlier_file = true;
            }
        }
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        // Rotated or continued files repeat rows; the provider uuid is the
        // identity.
        if let Some(uuid) = row["uuid"].as_str()
            && !seen.insert(uuid.to_string())
        {
            continue;
        }
        if row["isSidechain"].as_bool() == Some(true) {
            continue;
        }
        let uuid = row["uuid"].as_str();
        let ts = row["timestamp"].as_str().unwrap_or_default();
        let prompt = prompt_text(&row);
        // A fork starts with the history that it copied, so all rows of the
        // file before a copied one are copies too. So are all rows before a
        // prompt or command that repeats the `promptId` of an answered one.
        let version = VersionRange::of(&row);
        oldest = oldest.min(version);
        let marked = is_marked_copy(&row);
        // Such a version marks nothing, so any of its rows can be a copy.
        let copied = marked || is_message(&row) && version == VersionRange::Before2_1_250;
        let input = match &prompt {
            Some(_) => Some(Input::Prompt),
            None if is_command(&row) => Some(Input::Command),
            None => {
                (version.leaves_prompts_unmarked() && is_other_input(&row)).then_some(Input::Other)
            }
        };
        let command = input == Some(Input::Command);
        let id = prompt_id(&row);
        let repeats = input.is_some() && answered.is_some() && answered == id;
        let reason = if marked {
            &mut skipped.marked_copy
        } else if copied {
            &mut skipped.old_version
        } else if input == Some(Input::Other) {
            &mut skipped.answered_prompt_id_other_input
        } else {
            &mut skipped.answered_prompt_id
        };
        if copied || repeats {
            flush(&mut turn, build, &mut rows);
            let prompts = rows.drop_copies();
            *reason += prompts.len();
            *unattributed += prompts.len() + std::mem::take(&mut commands);
            if copied && !marked {
                old_prompts.extend(prompts);
            }
        }
        // Two inputs with one `promptId` and no answer between them: the first
        // one is a copy. The second can be the first own one.
        let mut shared = false;
        if let (Some(input), Some(id), false) = (input, &id, copied) {
            if let Some((_, before)) = waiting.take_if(|(before, _)| before == id)
                && version.leaves_prompts_unmarked()
            {
                flush(&mut turn, build, &mut rows);
                shared = before == Input::Prompt && input == Input::Prompt;
                let prompts = rows.drop_prompts(id) + usize::from(shared);
                skipped.shared_prompt_id += prompts;
                *unattributed += prompts;
            }
            waiting = Some((id.clone(), input));
        }
        if input.is_some() {
            prompted = id;
        } else if row["type"] == "assistant" && has_text(&row) {
            answered = prompted.clone();
            waiting = None;
        }
        if copied {
            waiting = None;
            let prompt = prompt.is_some() || queued_text(&row).is_some();
            *reason += usize::from(prompt);
            *unattributed += usize::from(prompt || command);
            if prompt && !marked {
                old_prompts.extend(super::normalize_ts(ts));
            }
            continue;
        }
        commands += usize::from(command);
        match row["type"].as_str() {
            Some("user") => {
                // Injected input runs a turn of its own. Its answer must not
                // become the answer of the human turn before it.
                if let Some(id) = row["promptId"].as_str()
                    && row["isCompactSummary"].as_bool() != Some(true)
                    && turn
                        .as_ref()
                        .is_none_or(|turn| !turn.id.is_empty() && turn.id != id)
                {
                    flush(&mut turn, build, &mut rows);
                    turn = Some(Turn::new(id));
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
                let Some(provider) = stated_session(&row) else {
                    *unattributed += 1;
                    continue;
                };
                if shared {
                    turn = Some(Turn::new(key));
                    continue;
                }
                rows.all.extend(build.build(Draft {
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
                turn = Some(Turn::new(key));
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
                rows.all.extend(build.build(Draft {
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
                    let Some(provider) = stated_session(&row) else {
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
        old_prompts,
    };
    (rows.all, versions)
}

fn flush(turn: &mut Option<Turn>, build: &mut RowBuilder, rows: &mut Rows) {
    let Some(Turn {
        id,
        earlier_file,
        final_text,
        open,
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
    rows.all.extend(answer);
    if earlier_file {
        // The rows so far belong to that turn, not to a copy in this file.
        rows.file_start = rows.all.len();
    }
}

/// Whether a fork copied this row and says so. `/branch` and the Agent SDK set
/// `forkedFrom`. `claude --fork-session` does not: a copied answer states the
/// session that ran it, and a copied prompt keeps its `turnPromptId` but gets
/// another `promptId`. Versions before these marks are recognized only by the
/// `promptId` of the first own turn, which the copied prompts have too.
fn is_marked_copy(row: &Value) -> bool {
    let differs = |mark: &str, own: &str| {
        let (mark, own) = (row[mark].as_str(), row[own].as_str());
        mark.is_some() && own.is_some() && mark != own
    };
    !row["forkedFrom"].is_null()
        || differs("requestSessionId", "sessionId")
        || differs("turnPromptId", "promptId")
}

fn prompt_id(row: &Value) -> Option<String> {
    row["promptId"].as_str().map(str::to_string)
}

fn has_text(row: &Value) -> bool {
    let blocks = row["message"]["content"].as_array();
    blocks.is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "text"))
}

/// The input of a slash command. Its expansion follows in an `isMeta` row.
fn is_command(row: &Value) -> bool {
    row["type"] == "user"
        && row["isMeta"].as_bool() != Some(true)
        && row["message"]["content"]
            .as_str()
            .is_some_and(|text| text.starts_with("<command-"))
}

/// A row that can hold a prompt or an answer.
fn is_message(row: &Value) -> bool {
    ["user", "assistant", "attachment"]
        .iter()
        .any(|kind| row["type"] == *kind)
}

/// Input that is neither a prompt nor a slash command, but runs a turn. The
/// output of a command and the note about an interrupt belong to an input.
fn is_other_input(row: &Value) -> bool {
    const PART_OF_A_TURN: [&str; 4] = [
        INTERRUPT_MARKER,
        "<bash-std",
        "<local-command-",
        "<system-reminder",
    ];
    let content = &row["message"]["content"];
    let text = content.as_str().or_else(|| content[0]["text"].as_str());
    row["type"] == "user"
        && row["isMeta"].as_bool() != Some(true)
        && row["isCompactSummary"].as_bool() != Some(true)
        && row["isVisibleInTranscriptOnly"].as_bool() != Some(true)
        && text.is_some_and(|text| {
            let text = text.trim_start();
            !text.is_empty() && !PART_OF_A_TURN.iter().any(|part| text.starts_with(part))
        })
}

/// The text of a prompt that a human wrote.
fn prompt_text(row: &Value) -> Option<String> {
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
fn user_text(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let trimmed = text.trim_start();
    let machine = trimmed.starts_with(INTERRUPT_MARKER)
        || MACHINE_PREFIXES
            .iter()
            .any(|prefix| trimmed.starts_with(prefix));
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
fn stated_session(row: &Value) -> Option<&str> {
    row["sessionId"].as_str().filter(|id| !id.is_empty())
}

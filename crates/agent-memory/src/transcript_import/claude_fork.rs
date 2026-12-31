//! Which rows of a transcript belong to it. `claude --fork-session` copies the
//! turns of its parent to the start of the file, and not every version marks
//! them. So a row is an own one only when a row proves it.
//!
//! Claude does not wait for the copies before it writes, so an own row can stand
//! between them. The parent that each row names gives the real order.

use std::collections::HashMap;

use serde_json::Value;

use super::claude::{INTERRUPT_MARKER, is_command, prompt_text, stated_session};
use super::claude_versions::VersionRange;

/// Where a row comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    /// This session wrote it.
    Own,
    /// The row, or one after it, says that a fork copied it.
    MarkedCopy,
    /// The row, or one after it, is of a version that marks nothing.
    OldVersion,
    /// No row proves that it is an own one.
    Unproven,
}
use Origin::*;

struct Line<'a> {
    line: &'a str,
    uuid: Option<String>,
    session: Option<String>,
    parent: Parent,
    part: Part,
    /// The `promptId` of a `user` row.
    prompt_id: Option<Option<String>>,
    /// The row itself shows that this session wrote it.
    proof: bool,
    /// The row is a copy, or can be one, and so are all rows before it.
    copy: Option<Origin>,
}

enum Parent {
    /// The row states none, so it follows the row before it.
    Unstated,
    None,
    Row(String),
    /// The row before a compaction, unless it comes later in the file. A copied
    /// compaction can name a row that follows from it.
    BeforeCompaction(String),
}

/// What a row can be between an input and its answer.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    /// Not a part of the conversation.
    Other,
    Input {
        prompt: bool,
    },
    /// The output of a tool or command, or an attachment.
    Between,
    /// Text for the model. After a prompt, it can come from an action that is
    /// not an input.
    Note,
    Answer,
    End,
}

/// The rows of `file` in their real order, where each comes from, and how many
/// rows before it the own row stands that `continues` finds.
pub(super) fn rows(file: &str) -> Vec<(&str, Origin, Option<usize>)> {
    let lines: Vec<_> = file.lines().filter_map(Line::read).collect();
    let ordered = in_order(&lines);
    let origins = origins(&lines, &ordered);
    let continues = continues(&lines, &ordered, &origins);
    ordered
        .iter()
        .zip(origins)
        .zip(continues)
        .enumerate()
        .map(|(row, (((index, _), origin), own))| {
            (lines[*index].line, origin, own.map(|own| row - own))
        })
        .collect()
}

/// The index of each line and the position of its parent in the result. A line
/// comes after its parent, and otherwise keeps its place.
fn in_order(lines: &[Line]) -> Vec<(usize, Option<usize>)> {
    let mut by_uuid = HashMap::new();
    for (index, line) in lines.iter().enumerate() {
        if let Some(uuid) = &line.uuid {
            by_uuid.entry(uuid.as_str()).or_insert(index);
        }
    }
    let mut ordered = Vec::with_capacity(lines.len());
    let mut position = vec![None; lines.len()];
    let mut waiting: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut last = None;
    for (index, line) in lines.iter().enumerate() {
        let (parent, wait) = match &line.parent {
            Parent::Row(uuid) => (by_uuid.get(uuid.as_str()).copied(), true),
            Parent::BeforeCompaction(uuid) => (by_uuid.get(uuid.as_str()).copied(), false),
            _ => (None, false),
        };
        if let Some(parent) = parent.filter(|parent| wait && position[*parent].is_none()) {
            waiting.entry(parent).or_default().push(index);
            continue;
        }
        let parent = match line.parent {
            Parent::Unstated => last,
            _ => parent.and_then(|parent| position[parent]),
        };
        let mut next = vec![(index, parent)];
        while let Some((index, parent)) = next.pop() {
            position[index] = Some(ordered.len());
            ordered.push((index, parent));
            let children = waiting.remove(&index).unwrap_or_default();
            next.extend(children.into_iter().rev().map(|row| (row, position[index])));
        }
        if line.part != Part::Other {
            last = position[index];
        }
    }
    // Rows that name each other as the parent have no order.
    let lost = (0..lines.len()).filter(|index| position[*index].is_none());
    ordered.extend(lost.map(|index| (index, None)));
    ordered
}

/// Since 2.1.250 a fork gives all copied `user` rows the `promptId` of its first
/// own turn, or none. So a `user` row with another `promptId` is an own one.
fn origins(lines: &[Line], ordered: &[(usize, Option<usize>)]) -> Vec<Origin> {
    let mut origins: Vec<Origin> = Vec::with_capacity(ordered.len());
    let mut shared: Option<&Option<String>> = None;
    // The rows before it are copies, whatever they prove.
    let mut start = 0;
    for (index, parent) in ordered {
        let line = &lines[*index];
        let mut own = line.proof
            || parent.is_some_and(|parent| {
                origins[parent] == Own && line.same_session(&lines[ordered[parent].0])
            });
        if let Some(id) = &line.prompt_id {
            own |= id.is_some() && shared.is_some_and(|shared| shared != id);
            shared.get_or_insert(id);
        }
        if let Some(copy) = line.copy {
            origins.resize(origins.len() + 1, copy);
            origins[start..].fill(copy);
            start = origins.len();
            continue;
        }
        origins.push(if own { Own } else { Unproven });
        if line.proof && line.part == Part::Answer {
            // The answer also proves its input, and the rows between them.
            for row in input_of(lines, ordered, line, *parent) {
                if row >= start {
                    origins[row] = Own;
                }
            }
        }
    }
    origins
}

/// The nearest own row that the parents of each row lead to, if the session
/// changes on the way. Such a row has no proof, but it follows the own row.
fn continues(
    lines: &[Line],
    ordered: &[(usize, Option<usize>)],
    origins: &[Origin],
) -> Vec<Option<usize>> {
    let mut reached: Vec<Option<(usize, bool)>> = Vec::with_capacity(ordered.len());
    for (index, parent) in ordered {
        reached.push(parent.and_then(|parent| {
            let (own, changed) = match origins[parent] {
                Own => (parent, false),
                _ => reached[parent]?,
            };
            let same = lines[*index].same_session(&lines[ordered[parent].0]);
            Some((own, changed || !same))
        }));
    }
    let changed = |(own, changed): (usize, bool)| changed.then_some(own);
    reached
        .into_iter()
        .map(|row| row.and_then(changed))
        .collect()
}

/// The rows from `parent` back to the input of a turn. If the turn has no input,
/// they go back to its text for the model.
fn input_of(
    lines: &[Line],
    ordered: &[(usize, Option<usize>)],
    answer: &Line,
    mut parent: Option<usize>,
) -> Vec<usize> {
    let mut path = Vec::new();
    let mut note = None;
    while let Some(row) = parent {
        let line = &lines[ordered[row].0];
        if !answer.same_session(line) {
            // No input was reached, so the intervening rows have no proof either.
            return Vec::new();
        }
        path.push(row);
        match line.part {
            Part::Input { prompt } if !prompt || note.is_none() => return path,
            Part::Note => note = note.or(Some(path.len())),
            Part::Between | Part::Other => {}
            _ => break,
        }
        parent = ordered[row].1;
    }
    path.truncate(note.unwrap_or_default());
    path
}

impl<'a> Line<'a> {
    fn same_session(&self, other: &Self) -> bool {
        self.session.is_some() && self.session == other.session
    }

    fn read(line: &'a str) -> Option<Self> {
        let row: Value = serde_json::from_str(line).ok()?;
        if row["isSidechain"].as_bool() == Some(true) {
            return None;
        }
        let string = |field: &str| row[field].as_str().map(str::to_string);
        let same = |mark: &str, own: &str| row[mark].is_string() && row[mark] == row[own];
        let before = string("logicalParentUuid").map(Parent::BeforeCompaction);
        let parent = match string("parentUuid") {
            Some(uuid) => Parent::Row(uuid),
            None if row.get("parentUuid").is_none() => Parent::Unstated,
            None => before.unwrap_or(Parent::None),
        };
        let part = Part::of(&row);
        let message = !matches!(part, Part::Other) && row["type"] != "system";
        let old = message && VersionRange::of(&row) == VersionRange::Before2_1_250;
        let user = row["type"] == "user";
        Some(Self {
            line,
            uuid: string("uuid"),
            session: stated_session(&row).map(str::to_owned),
            parent,
            part,
            prompt_id: user.then(|| string("promptId")),
            // A copy keeps the values of its origin.
            proof: user && same("turnPromptId", "promptId") || same("session_id", "sessionId"),
            copy: match is_marked_copy(&row) {
                true => Some(MarkedCopy),
                false => old.then_some(OldVersion),
            },
        })
    }
}

impl Part {
    fn of(row: &Value) -> Self {
        let hidden = ["isMeta", "isCompactSummary", "isVisibleInTranscriptOnly"];
        let hidden = hidden.iter().any(|flag| row[flag].as_bool() == Some(true));
        let starts = |start: &str| text(row).is_some_and(|text| text.starts_with(start));
        let prompt = prompt_text(row).is_some();
        match row["type"].as_str() {
            Some("assistant") => Part::Answer,
            Some("attachment") => Part::Between,
            Some("system") => Part::End,
            Some("user") if row["isMeta"].as_bool() == Some(true) => {
                if starts("[Image: source") {
                    Part::Between
                } else {
                    Part::Note
                }
            }
            Some("user") if prompt || is_command(row) => Part::Input { prompt },
            Some("user") if starts(INTERRUPT_MARKER) => Part::End,
            Some("user") if is_output(row) => Part::Between,
            // Such as a shell command, a task notification or an image.
            Some("user") if !hidden => Part::Input { prompt },
            Some("user") => Part::End,
            _ => Part::Other,
        }
    }
}

/// Whether a fork copied this row and says so. `/branch` and the Agent SDK set
/// `forkedFrom`. `claude --fork-session` does not: a copied answer states the
/// session that ran it, and a copied prompt keeps its `turnPromptId` but gets
/// another `promptId`.
fn is_marked_copy(row: &Value) -> bool {
    let differs = |mark: &str, own: &str| {
        let (mark, own) = (row[mark].as_str(), row[own].as_str());
        mark.is_some() && own.is_some() && mark != own
    };
    !row["forkedFrom"].is_null()
        || differs("requestSessionId", "sessionId")
        || differs("turnPromptId", "promptId")
}

/// The result of a tool or command.
fn is_output(row: &Value) -> bool {
    const OUTPUTS: [&str; 3] = ["<bash-std", "<local-command-", "<system-reminder"];
    let blocks = row["message"]["content"].as_array();
    let result = |block: &Value| block["type"] == "tool_result";
    blocks.is_some_and(|blocks| blocks.is_empty() || blocks.iter().any(result))
        || text(row).is_some_and(|text| OUTPUTS.iter().any(|output| text.starts_with(output)))
}

fn text(row: &Value) -> Option<&str> {
    let content = &row["message"]["content"];
    let text = content.as_str().or_else(|| content[0]["text"].as_str());
    text.map(str::trim_start)
}

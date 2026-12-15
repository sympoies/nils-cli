//! Claude Code transcript JSONL reader (format is internal and
//! version-dependent; pinned to the tested fixtures).

use std::collections::HashSet;

use serde_json::Value;

use super::{Draft, Row, RowBuilder, known_stop_reason};

struct Turn {
    id: String,
    final_text: Option<Final>,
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
    build: &mut RowBuilder<'_>,
    unattributed: &mut usize,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut turn: Option<Turn> = None;

    for line in files.iter().flat_map(|file| file.lines()) {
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
        match row["type"].as_str() {
            Some("user") => {
                if row["isMeta"].as_bool() == Some(true)
                    || row["isCompactSummary"].as_bool() == Some(true)
                    // Rows with no origin are human prompts (spec); a stated
                    // origin other than human is not.
                    || row["origin"]["kind"].as_str().is_some_and(|k| k != "human")
                {
                    continue;
                }
                let Some(text) = user_text(&row["message"]["content"]) else {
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
                }));
                turn = Some(Turn {
                    id: key.to_string(),
                    final_text: None,
                });
            }
            Some("attachment") if row["attachment"]["type"].as_str() == Some("queued_command") => {
                if row["isMeta"].as_bool() == Some(true)
                    || row["isCompactSummary"].as_bool() == Some(true)
                {
                    continue;
                }
                let Some(text) = user_text(&row["attachment"]["prompt"]) else {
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
                }));
            }
            Some("assistant") => {
                let Some(turn) = turn.as_mut() else { continue };
                let last_text = row["message"]["content"].as_array().and_then(|blocks| {
                    blocks
                        .iter()
                        .rev()
                        .filter(|block| block["type"] == "text")
                        .find_map(|block| block["text"].as_str().filter(|t| !t.trim().is_empty()))
                });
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
    flush(&mut turn, build, &mut rows);
    rows
}

fn flush(turn: &mut Option<Turn>, build: &mut RowBuilder<'_>, rows: &mut Vec<Row>) {
    let Some(Turn {
        id,
        final_text: Some(done),
    }) = turn.take()
    else {
        return;
    };
    rows.extend(build.build(Draft {
        cls: "final",
        ts: &done.ts,
        turn_id: &id,
        provider_session_id: &done.provider,
        provider_msg_id: done.uuid.as_deref(),
        text: &done.text,
        model: done.model.as_deref(),
        effort: done.effort.as_deref(),
        stop_reason: done.stop_reason.as_deref(),
    }));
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
    // Command and caveat wrappers are notices, not human prompts.
    let wrapper = trimmed.starts_with("<command-") || trimmed.starts_with("<local-command-");
    (!text.trim().is_empty() && !wrapper).then_some(text)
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

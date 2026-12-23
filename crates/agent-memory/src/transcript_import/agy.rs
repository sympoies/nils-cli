//! agy step log reader. The format is undocumented and pinned to the shape
//! observed with agy 1.6.0. The log does not state its conversation id, so the
//! caller supplies the one the file is stored under.

use serde_json::Value;

use super::{Draft, Row, RowBuilder};

struct Turn {
    id: String,
    /// Text, time and model of the last answer candidate.
    final_text: Option<(String, String, Option<String>)>,
    /// A tool call follows the candidate, so the turn has not ended with it.
    open: bool,
}

pub(super) fn parse(files: &[&str], conversation: &str, build: &mut RowBuilder) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut turn: Option<Turn> = None;
    for line in files.iter().flat_map(|file| file.lines()) {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let (Some("DONE"), Some(step)) = (row["status"].as_str(), row["step_index"].as_u64())
        else {
            continue;
        };
        let ts = row["created_at"].as_str().unwrap_or_default();
        match (row["type"].as_str(), row["source"].as_str()) {
            (Some("USER_INPUT"), Some("USER_EXPLICIT")) => {
                flush(&mut turn, conversation, build, &mut rows);
                let id = step.to_string();
                if let Some(text) = row["content"].as_str().and_then(user_request) {
                    rows.extend(build.build(Draft {
                        cls: "human",
                        ts,
                        turn_id: &id,
                        provider_session_id: conversation,
                        provider_msg_id: None,
                        text: text.trim_matches('\n'),
                        model: None,
                        effort: None,
                        stop_reason: None,
                        incomplete: false,
                    }));
                }
                turn = Some(Turn {
                    id,
                    final_text: None,
                    open: false,
                });
            }
            (Some("PLANNER_RESPONSE"), Some("MODEL")) => {
                let Some(turn) = turn.as_mut() else { continue };
                let text = row["content"].as_str().filter(|t| !t.trim().is_empty());
                let calls_tools = row["tool_calls"].as_array().is_some_and(|c| !c.is_empty());
                if let Some(text) = text {
                    let model = row["model"].as_str().map(str::to_string);
                    turn.final_text = Some((text.to_string(), ts.to_string(), model));
                }
                if text.is_some() || calls_tools {
                    turn.open = calls_tools;
                }
            }
            _ => {}
        }
    }
    if build.keeps_last(turn.as_ref().is_some_and(|turn| turn.open)) {
        flush(&mut turn, conversation, build, &mut rows);
    }
    rows
}

fn flush(turn: &mut Option<Turn>, conversation: &str, build: &mut RowBuilder, rows: &mut Vec<Row>) {
    let Some(Turn {
        id,
        final_text: Some((text, ts, model)),
        open,
    }) = turn.take()
    else {
        return;
    };
    rows.extend(build.build(Draft {
        cls: "final",
        ts: &ts,
        turn_id: &id,
        provider_session_id: conversation,
        provider_msg_id: None,
        text: &text,
        model: model.as_deref(),
        effort: None,
        stop_reason: None,
        incomplete: open,
    }));
}

const USER_METADATA_BLOCKS: [(&str, &str); 2] = [
    ("<ADDITIONAL_METADATA>", "</ADDITIONAL_METADATA>"),
    ("<USER_SETTINGS_CHANGE>", "</USER_SETTINGS_CHANGE>"),
];

/// The user's own request in a `USER_INPUT` step, without agy's wrapper and
/// metadata blocks. `None` when the content does not have that exact shape.
pub fn user_request(content: &str) -> Option<&str> {
    const OPEN: &str = "<USER_REQUEST>";
    const CLOSE: &str = "</USER_REQUEST>";

    let body = after_user_metadata(content)?.strip_prefix(OPEN)?;
    let (request, suffix) = body.split_once(CLOSE)?;
    if !after_user_metadata(suffix)?.is_empty()
        || request.contains(OPEN)
        || USER_METADATA_BLOCKS
            .iter()
            .any(|(opening, closing)| request.contains(opening) || request.contains(closing))
    {
        return None;
    }
    Some(request)
}

fn after_user_metadata(content: &str) -> Option<&str> {
    let mut remainder = content.trim_start();
    // A request-looking string inside a metadata block is still metadata.
    while let Some((body, closing)) = USER_METADATA_BLOCKS
        .iter()
        .find_map(|(opening, closing)| remainder.strip_prefix(opening).map(|body| (body, closing)))
    {
        remainder = body.split_once(closing)?.1.trim_start();
    }
    Some(remainder)
}

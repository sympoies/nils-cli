//! Codex rollout JSONL reader.

use serde_json::Value;

use super::{Draft, Row, RowBuilder, known_stop_reason};

struct Turn {
    id: String,
    provider: String,
    model: Option<String>,
    effort: Option<String>,
    final_text: Option<(String, String)>,
    stop_reason: Option<String>,
}

pub(super) fn parse(
    files: &[&str],
    build: &mut RowBuilder<'_>,
    unattributed: &mut usize,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut provider = String::new();
    let mut turn: Option<Turn> = None;
    let mut current_file = 0;

    for (file_index, line) in files
        .iter()
        .enumerate()
        .flat_map(|(index, file)| file.lines().map(move |line| (index, line)))
    {
        // A new rollout file states its own thread; nothing carries over.
        if file_index != current_file {
            current_file = file_index;
            flush(&mut turn, build, &mut rows);
            provider.clear();
        }
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let ts = row["timestamp"].as_str().unwrap_or_default();
        let payload = &row["payload"];
        match (row["type"].as_str(), payload["type"].as_str()) {
            (Some("session_meta"), _) => {
                // Invalid metadata clears the thread: later turns are skipped
                // and counted until a valid thread is stated.
                flush(&mut turn, build, &mut rows);
                provider = payload["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .unwrap_or_default()
                    .to_string();
            }
            (Some("event_msg"), Some("task_started")) => {
                flush(&mut turn, build, &mut rows);
                turn = new_turn(payload["turn_id"].as_str(), &provider, unattributed);
            }
            (Some("turn_context"), _) => {
                let id = payload["turn_id"].as_str();
                if turn.as_ref().map(|t| t.id.as_str()) != id {
                    flush(&mut turn, build, &mut rows);
                    turn = new_turn(id, &provider, unattributed);
                }
                if let Some(turn) = turn.as_mut() {
                    turn.model = payload["model"].as_str().map(str::to_string);
                    turn.effort = payload["effort"]
                        .as_str()
                        .or_else(|| payload["effort"]["level"].as_str())
                        .or_else(|| payload["reasoning_effort"].as_str())
                        .map(str::to_string);
                }
            }
            (Some("event_msg"), Some("user_message")) => {
                let (Some(turn), Some(text)) = (turn.as_ref(), payload["message"].as_str()) else {
                    continue;
                };
                rows.extend(build.build(Draft {
                    cls: "human",
                    ts,
                    turn_id: &turn.id,
                    provider_session_id: &turn.provider,
                    provider_msg_id: None,
                    text,
                    model: None,
                    effort: None,
                    stop_reason: None,
                }));
            }
            (Some("event_msg"), Some("agent_message")) => {
                // Commentary-phase messages are intermediate output.
                if payload["phase"].as_str() != Some("final_answer") {
                    continue;
                }
                if let (Some(turn), Some(text)) = (turn.as_mut(), payload["message"].as_str()) {
                    turn.final_text = Some((text.to_string(), ts.to_string()));
                }
            }
            (Some("event_msg"), Some("task_complete")) => {
                if let (Some(turn), Some(text)) =
                    (turn.as_mut(), payload["last_agent_message"].as_str())
                    && !text.trim().is_empty()
                {
                    turn.final_text = Some((text.to_string(), ts.to_string()));
                    turn.stop_reason =
                        known_stop_reason(payload["stop_reason"].as_str()).map(str::to_string);
                }
            }
            _ => {}
        }
    }
    flush(&mut turn, build, &mut rows);
    rows
}

/// A turn belongs to the thread its `task_started` was recorded in. With no
/// stated thread it is skipped and counted, never guessed.
fn new_turn(id: Option<&str>, provider: &str, unattributed: &mut usize) -> Option<Turn> {
    let id = id?;
    if provider.is_empty() {
        *unattributed += 1;
        return None;
    }
    Some(Turn {
        id: id.to_string(),
        provider: provider.to_string(),
        model: None,
        effort: None,
        final_text: None,
        stop_reason: None,
    })
}

fn flush(turn: &mut Option<Turn>, build: &mut RowBuilder<'_>, rows: &mut Vec<Row>) {
    let Some(Turn {
        id,
        provider,
        model,
        effort,
        final_text: Some((text, ts)),
        stop_reason,
    }) = turn.take()
    else {
        return;
    };
    rows.extend(build.build(Draft {
        cls: "final",
        ts: &ts,
        turn_id: &id,
        provider_session_id: &provider,
        provider_msg_id: None,
        text: &text,
        model: model.as_deref(),
        effort: effort.as_deref(),
        stop_reason: stop_reason.as_deref(),
    }));
}

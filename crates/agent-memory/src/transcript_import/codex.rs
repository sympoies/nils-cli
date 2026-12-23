//! Codex rollout JSONL reader.

use serde_json::Value;

use super::{Draft, Row, RowBuilder, known_stop_reason};

struct Turn {
    id: String,
    /// The thread of the turn. Empty when it is not certain that the turn
    /// belongs to the thread of the file; such a turn is counted, not stored.
    provider: String,
    model: Option<String>,
    effort: Option<String>,
    final_text: Option<(String, String)>,
    stop_reason: Option<String>,
}

pub(super) fn parse(files: &[&str], build: &mut RowBuilder, unattributed: &mut usize) -> Vec<Row> {
    let mut rows = Vec::new();
    // The thread of the file, and the same while its own turns are read.
    let mut own = String::new();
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
            own.clear();
            provider.clear();
        }
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let ts = row["timestamp"].as_str().unwrap_or_default();
        let payload = &row["payload"];
        match (row["type"].as_str(), payload["type"].as_str()) {
            (Some("session_meta"), _) => {
                // The first thread is that of the file. The metadata of another
                // one starts the history that a fork copied. Codex gives those
                // lines the time of the fork, so they are left to the
                // transcript of the other thread. A migrated fork lost that
                // other metadata, so a fork starts with a copy unless it
                // refers to its history. Invalid metadata also clears the
                // thread.
                flush(&mut turn, build, &mut rows);
                let id = payload["id"].as_str().unwrap_or_default();
                let copy = own.is_empty()
                    && payload["forked_from_id"].is_string()
                    && payload["history_base"].is_null();
                if own.is_empty() {
                    own = id.to_string();
                }
                provider.clear();
                if id == own && !copy {
                    provider.push_str(id);
                }
            }
            // A fork writes its settings after the copied history.
            (Some("event_msg"), Some("thread_settings_applied"))
                if provider.is_empty() && payload["thread_id"].as_str() == Some(own.as_str()) =>
            {
                flush(&mut turn, build, &mut rows);
                provider.push_str(&own);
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
            (Some("event_msg"), Some("user_message" | "agent_message" | "item_completed")) => {
                let (Some(turn), Some(message)) = (turn.as_mut(), message(payload)) else {
                    continue;
                };
                match message {
                    Message::Prompt(_) if turn.provider.is_empty() => {}
                    Message::Prompt(text) => rows.extend(build.build(Draft {
                        cls: "human",
                        ts,
                        turn_id: &turn.id,
                        provider_session_id: &turn.provider,
                        provider_msg_id: None,
                        text: &text,
                        model: None,
                        effort: None,
                        stop_reason: None,
                    })),
                    Message::Answer(text) => turn.final_text = Some((text, ts.to_string())),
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

enum Message {
    Prompt(String),
    Answer(String),
}

/// A prompt or final answer. A legacy rollout has `user_message` and
/// `agent_message`; a paginated one has the same as completed items.
fn message(payload: &Value) -> Option<Message> {
    // Commentary-phase messages are intermediate output.
    let is_final = |message: &Value| message["phase"].as_str() == Some("final_answer");
    let legacy = || payload["message"].as_str().map(str::to_string);
    let item = &payload["item"];
    match (payload["type"].as_str()?, item["type"].as_str()) {
        ("user_message", _) => legacy().map(Message::Prompt),
        ("agent_message", _) if is_final(payload) => legacy().map(Message::Answer),
        ("item_completed", Some("UserMessage")) => Some(Message::Prompt(item_text(item, "text"))),
        ("item_completed", Some("AgentMessage")) if is_final(item) => {
            Some(Message::Answer(item_text(item, "Text")))
        }
        _ => None,
    }
}

/// The text parts of an item, joined as Codex does for the prompt of its hook.
fn item_text(item: &Value, kind: &str) -> String {
    let parts = item["content"].as_array().into_iter().flatten();
    parts
        .filter(|part| part["type"].as_str() == Some(kind))
        .filter_map(|part| part["text"].as_str())
        .collect()
}

/// A turn whose thread is not certain is counted once and never guessed.
fn new_turn(id: Option<&str>, provider: &str, unattributed: &mut usize) -> Option<Turn> {
    let id = id?.to_string();
    *unattributed += usize::from(provider.is_empty());
    Some(Turn {
        id,
        provider: provider.to_string(),
        model: None,
        effort: None,
        final_text: None,
        stop_reason: None,
    })
}

fn flush(turn: &mut Option<Turn>, build: &mut RowBuilder, rows: &mut Vec<Row>) {
    let Some(Turn {
        id,
        provider,
        model,
        effort,
        final_text: Some((text, ts)),
        stop_reason,
    }) = turn.take().filter(|turn| !turn.provider.is_empty())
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

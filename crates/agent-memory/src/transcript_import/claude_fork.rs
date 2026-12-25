//! A fork of Claude Code 2.1.250 or later can start with something that is no
//! input: a local command, such as `/model`, or a scheduled prompt. No own row
//! then repeats the `promptId` of the copied prompts, so this reader looks for
//! the row of that action.

use serde_json::Value;

use super::claude::is_input;

/// The `system` rows that such an action writes.
const ACTIONS: [&str; 2] = ["local_command", "scheduled_task_fire"];

/// The line of the first own action of a fork, when all rows before it are
/// copies. All copied inputs have one `promptId`, or none. The turn before the
/// action is an own one when its `session_id` is that of the file. After
/// `/clear` it is that of the session before, and the next turn has it too.
pub(super) fn first_own_action(file: &str) -> Option<usize> {
    if !ACTIONS.iter().any(|action| file.contains(action)) {
        return None;
    }
    // The `promptId` of the first input.
    let mut shared: Option<Value> = None;
    // The `session_id` of the turn before the action.
    let mut ran_by = None;
    let mut action = None;
    let mut conversation = None;
    let (mut ended, mut cleared) = (false, false);
    for (index, line) in file.lines().enumerate() {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if row["isSidechain"].as_bool() == Some(true) {
            continue;
        }
        let text = |value: &Value| value.as_str().map(str::to_string);
        conversation = text(&row["sessionId"]).or(conversation);
        if let Some(runs) = text(&row["session_id"]) {
            if action.is_some() && ran_by.as_ref() != Some(&runs) && ran_by != conversation {
                return action;
            }
            if ended {
                return None;
            }
            (ran_by, action) = (Some(runs), None);
        }
        if is_input(&row) {
            let id = &row["promptId"];
            if shared.is_none() && is_clear(&row) {
                cleared = true;
            } else if shared.as_ref().is_none_or(|shared| shared == id) {
                if !id.is_null() && row["turnPromptId"] == *id {
                    return None;
                }
                shared = Some(id.clone());
                action = None;
            } else {
                // Without an action, the first turn has nothing to decide.
                action?;
                ended = true;
            }
        } else if !ended && shared.is_some() && is_action(&row) {
            action = Some(index);
        }
    }
    action.filter(|_| !cleared && ran_by != conversation)
}

fn is_action(row: &Value) -> bool {
    row["type"] == "system" && ACTIONS.iter().any(|action| row["subtype"] == *action)
}

/// `/clear` starts a new transcript in the same process.
fn is_clear(row: &Value) -> bool {
    let text = row["message"]["content"].as_str();
    text.is_some_and(|text| text.starts_with("<command-name>/clear<"))
}

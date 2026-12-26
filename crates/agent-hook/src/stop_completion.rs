//! Content-free admission evidence shared by raw and dispatched Claude Stop and Interrupt hooks.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompletionCandidateReason {
    Candidate,
    Interrupted,
    // An active Stop whose background task evidence was not classified.
    StopHookActive,
    StopHookActiveNoBackgroundTasks,
    StopHookActiveMissing,
    StopHookActiveInvalid,
    BackgroundTasksPresent,
    BackgroundTasksMissing,
    BackgroundTasksInvalid,
}

impl CompletionCandidateReason {
    pub fn is_candidate(self) -> bool {
        matches!(self, Self::Candidate | Self::Interrupted)
    }
}

pub fn classify(event: &str, fields: &Map<String, Value>) -> Option<CompletionCandidateReason> {
    match event {
        "Stop" => Some(classify_stop(fields)),
        "Interrupt" => Some(CompletionCandidateReason::Interrupted),
        _ => None,
    }
}

fn classify_stop(fields: &Map<String, Value>) -> CompletionCandidateReason {
    use CompletionCandidateReason::*;
    let active = match fields.get("stop_hook_active") {
        Some(Value::Bool(active)) => *active,
        Some(_) => return StopHookActiveInvalid,
        None => return StopHookActiveMissing,
    };
    match fields.get("background_tasks") {
        Some(Value::Array(tasks)) if tasks.is_empty() && active => StopHookActiveNoBackgroundTasks,
        Some(Value::Array(tasks)) if tasks.is_empty() => Candidate,
        Some(Value::Array(_)) => BackgroundTasksPresent,
        Some(_) => BackgroundTasksInvalid,
        None => BackgroundTasksMissing,
    }
}

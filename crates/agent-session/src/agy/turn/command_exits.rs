use std::collections::BTreeSet;

use serde_json::Value;

use super::{OPEN_TOOL_LIMIT, text};

/// Command process exits that remain unconfirmed on the current worker.
#[derive(Default)]
pub(super) struct CommandExits {
    pending: BTreeSet<String>,
    incomplete: bool,
}

impl CommandExits {
    pub(super) fn track(&mut self, id: Option<&str>) {
        match id {
            Some(id) if self.pending.contains(id) => {}
            Some(id) if self.pending.len() < OPEN_TOOL_LIMIT => {
                self.pending.insert(id.to_owned());
            }
            _ => self.incomplete = true,
        }
    }

    pub(super) fn update(&mut self, id: &str, update: &Value, execute: bool, terminal: bool) {
        if terminal && update["rawOutput"]["exit_code"].is_i64() {
            self.pending.remove(id);
        } else if execute && matches!(text(update, "status"), Some("in_progress" | "completed")) {
            self.track(Some(id));
        }
    }

    pub(super) fn confirmed(&self) -> bool {
        self.pending.is_empty() && !self.incomplete
    }
}

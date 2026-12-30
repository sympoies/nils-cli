//! Display provenance comes from the original blocks, before paging and size limits.
use super::*;
use crate::provider_prompt::{
    claude_prompt_is_human_submitted, claude_queued_prompt_value, row_classes::notice,
};
use agent_memory::transcript_import::is_machine_prompt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TextAuthor {
    Person,
    Added,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Author {
    Mixed,
    #[serde(untagged)]
    Uniform(TextAuthor),
}

impl Author {
    pub(crate) fn shell(shell: &ShellCommand) -> Self {
        Self::Uniform(match shell {
            ShellCommand::Input { .. } => TextAuthor::Person,
            ShellCommand::Output { .. } => TextAuthor::Added,
        })
    }
}

pub(super) fn row(
    provider: &str,
    value: &Value,
    role: &str,
    shell: Option<&ShellCommand>,
) -> Option<Author> {
    if role != "user" {
        return None;
    }
    if let Some(shell) = shell {
        return Some(Author::shell(shell));
    }
    let mut authors = blocks(provider, value).into_iter().flatten();
    let first = authors.next().unwrap_or(TextAuthor::Unknown);
    Some(if authors.any(|author| author != first) {
        Author::Mixed
    } else {
        Author::Uniform(first)
    })
}

// Keep empty slots for non-text blocks. Codex kinds and upload references
// both use the physical position, including intervening images.
pub(super) fn blocks(provider: &str, value: &Value) -> Vec<Option<TextAuthor>> {
    let content = match provider {
        "codex" => value.pointer("/payload/content"),
        "claude" => value
            .pointer("/message/content")
            .or_else(|| claude_queued_prompt_value(value)),
        _ => None,
    };
    let Some(content) = content else {
        return Vec::new();
    };
    if let Some(text) = content.as_str().filter(|text| !text.trim().is_empty()) {
        return vec![Some(classify(provider, value, text, None))];
    }
    let Some(items) = content.as_array() else {
        return Vec::new();
    };
    let kinds = value
        .pointer("/payload/internal_chat_message_metadata_passthrough/content_item_kinds")
        .and_then(Value::as_array)
        .filter(|k| k.len() == items.len());
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let kind = item["type"].as_str();
            let text = item["text"].as_str().or_else(|| item["content"].as_str())?;
            if text.trim().is_empty() {
                return None;
            }
            if provider == "claude" && kind != Some("text") {
                return None;
            }
            if provider == "codex" && kind != Some("input_text") {
                return Some(TextAuthor::Unknown);
            }
            Some(classify(
                provider,
                value,
                text,
                kinds.and_then(|k| k[index].as_str()),
            ))
        })
        .collect()
}

fn classify(provider: &str, value: &Value, text: &str, kind: Option<&str>) -> TextAuthor {
    use TextAuthor::*;
    let text = text.trim();
    if notice::matches(provider, text, value) {
        return Added;
    }
    if provider == "codex" {
        match kind {
            Some(
                "agents_md.instructions"
                | "environments.environment_context"
                | "goal.internal_context",
            ) => return Added,
            Some("user.text") => {}
            _ => return Unknown,
        }
    }
    if crate::coordination::is_mailbox_reminder_prompt(text)
        || text.starts_with(crate::provider_prompt::CLAUDE_INTERRUPT_MARKER_PREFIX)
    {
        return Added;
    }
    if is_machine_prompt(text) {
        return if text.starts_with("<system-reminder>") && text.ends_with("</system-reminder>") {
            Added
        } else {
            Unknown
        };
    }
    if text.contains(crate::provider_prompt::CLAUDE_INTERRUPT_MARKER_PREFIX)
        || text.contains("<environment_context>")
        || text.contains("<INSTRUCTIONS>")
        || text.match_indices('<').any(|(i, _)| {
            is_machine_prompt(&text[i..]) || text[i..].starts_with("<!-- agent-notice:")
        })
    {
        return Unknown;
    }
    if provider == "claude"
        && value.get("promptSource").is_some()
        && !claude_prompt_is_human_submitted(value)
    {
        return Unknown;
    }
    Person
}

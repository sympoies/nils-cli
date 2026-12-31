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
        "claude" if value["type"] == "attachment" => claude_queued_prompt_value(value),
        "claude" => value.pointer("/message/content"),
        _ => None,
    };
    let Some(content) = content else {
        return Vec::new();
    };
    let items = content
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(content));
    let kinds = value
        .pointer("/payload/internal_chat_message_metadata_passthrough/content_item_kinds")
        .and_then(Value::as_array)
        .filter(|k| k.len() == items.len());
    let mut frames = Vec::new();
    let mut authors: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let kind = item["type"].as_str();
            let text = if let Some(text) = content.as_str() {
                text
            } else {
                if provider == "claude" && kind != Some("text") {
                    return None;
                }
                item["text"].as_str().or_else(|| item["content"].as_str())?
            }
            .trim();
            if text.is_empty() {
                return None;
            }
            let frame = frame_author(text, &mut frames, index);
            if provider == "codex" && content.is_array() && kind != Some("input_text") {
                return Some(TextAuthor::Unknown);
            }
            let source = kinds
                .filter(|_| kind == Some("input_text"))
                .and_then(|k| k[index].as_str());
            Some(classify(provider, value, text, source, frame))
        })
        .collect();
    // An unterminated frame is insufficient evidence for either attribution.
    if let Some(&(_, start)) = frames.first() {
        for author in authors[start..].iter_mut().flatten() {
            *author = TextAuthor::Unknown;
        }
    }
    authors
}

fn classify(
    provider: &str,
    value: &Value,
    text: &str,
    kind: Option<&str>,
    frame: Option<TextAuthor>,
) -> TextAuthor {
    use TextAuthor::*;
    if notice::matches(provider, text, value) {
        return Added;
    }
    if notice::is_header(text) {
        return Unknown;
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
    if let Some(author) = frame {
        return author;
    }
    if text.contains(crate::provider_prompt::CLAUDE_INTERRUPT_MARKER_PREFIX)
        || text.contains("<environment_context>")
        || text.contains("<INSTRUCTIONS>")
        || text.contains("<!-- agent-notice:")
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

// Claude can divide one provider frame across several text blocks. Keep
// source positions intact so upload fragments inherit the same decision.
fn frame_author<'a>(
    text: &'a str,
    frames: &mut Vec<(&'a str, usize)>,
    index: usize,
) -> Option<TextAuthor> {
    let mut framed = !frames.is_empty();
    let mut ambiguous = false;
    for (offset, _) in text.match_indices('<') {
        let token = &text[offset..];
        if let Some(close) = token.strip_prefix("</") {
            if let Some(&(name, _)) = frames.last()
                && let Some(rest) = close
                    .strip_prefix(name)
                    .and_then(|tail| tail.strip_prefix('>'))
            {
                frames.pop();
                ambiguous |= frames.is_empty() && !rest.trim().is_empty();
            }
        } else if is_machine_prompt(token) {
            framed = true;
            ambiguous |= frames.is_empty() && offset != 0;
            let name = token[1..]
                .split(['>', '<', ' ', '\t', '\n', '\r'])
                .next()
                .unwrap_or_default();
            frames.push((name, index));
        }
    }
    framed.then_some(if ambiguous {
        TextAuthor::Unknown
    } else {
        TextAuthor::Added
    })
}

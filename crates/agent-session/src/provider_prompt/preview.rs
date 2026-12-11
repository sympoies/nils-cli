use super::*;
mod display_rows;
use row_classes::shell_command::ShellCommand;
use row_classes::{Compaction, CompactionTrigger, RowClass};

/// Response-only previews; never stored in a session record or board entry.
#[derive(Debug, Default, Serialize)]
pub(crate) struct SessionPreviews {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_prompt: Option<LastPrompt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_message: Option<LastMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_prompt_state: Option<crate::serve::LastPromptState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_prompt_continuity: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct LastMessage {
    pub(crate) role: &'static str,
    pub(crate) text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) row_class: Option<RowClass>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) compaction: Option<Compaction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shell_command: Option<ShellCommand>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) submitted_at: Option<String>,
    pub(crate) truncated: bool,
}

impl LastMessage {
    fn from_prompt(role: &'static str, prompt: ParsedPrompt) -> Self {
        let prompt = LastPrompt::from(prompt);
        Self {
            role,
            row_class: None,
            compaction: None,
            shell_command: None,
            text: prompt.text,
            submitted_at: prompt.submitted_at,
            truncated: prompt.truncated,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct PreviewMessages {
    pub(super) last_message: Option<LastMessage>,
    claude_human_seen: bool,
    pending_compaction: Option<(Option<String>, usize, CompactionTrigger)>,
    pending_manual_compaction: Option<(LastMessage, usize)>,
    compact_echo_bytes: Option<usize>,
    card: Option<CardGate>,
    card_consumed: bool,
}

/// The receipt-bound first prompt of a clear. Each transcript row type carries it at most
/// once (Codex writes a response item and an event), so a later typed copy is a prompt.
#[derive(Debug)]
struct CardGate {
    bytes: usize,
    sha256: String,
    text: Option<String>,
    matched: Vec<String>,
    /// A different prompt came first, so no later row can be the card.
    closed: bool,
}

impl CardGate {
    fn matches<'a>(&self, prompt: &'a ParsedPrompt) -> Option<&'a str> {
        let text = crate::notice::launch::paste_inner(&prompt.prompt).unwrap_or(&prompt.prompt);
        (!prompt.truncated
            && text.len() == self.bytes
            && crate::send::claude_notice::sha256(text.as_bytes()) == self.sha256)
            .then_some(text)
    }
}

impl PreviewMessages {
    pub(super) fn with_card(card: Option<&crate::conversation::clear_card::Receipt>) -> Self {
        Self {
            card: card.map(|card| CardGate {
                bytes: card.bytes,
                sha256: card.sha256.clone(),
                text: None,
                matched: Vec::new(),
                closed: false,
            }),
            ..Self::default()
        }
    }

    /// Whether the row just observed was the card or one of Claude's echoes of it.
    pub(super) fn take_card_consumed(&mut self) -> bool {
        std::mem::take(&mut self.card_consumed)
    }

    pub(super) fn is_card_echo(&self, value: &Value) -> bool {
        self.card
            .as_ref()
            .and_then(|card| card.text.as_deref())
            .is_some_and(|text| crate::notice::launch::echoes_notice(value, text))
    }

    fn observe_card(&mut self, value: &Value, provider: ProviderKind, session: &str) -> bool {
        if self.is_card_echo(value) {
            return true;
        }
        let Some(card) = self.card.as_mut() else {
            return false;
        };
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if card.closed || card.matched.iter().any(|seen| seen == kind) {
            return false;
        }
        let prompt = match provider {
            ProviderKind::Codex => parse_codex_prompt_value(value),
            ProviderKind::Claude => parse_claude_user_prompt_value(value, session),
        };
        let Some(prompt) = prompt else {
            return false;
        };
        let Some(text) = card.matches(&prompt).map(str::to_string) else {
            let head = prompt.prompt.trim_start();
            let machine = provider == ProviderKind::Claude
                && (crate::coordination::is_mailbox_reminder_prompt(&prompt.prompt)
                    || head.starts_with(CLAUDE_INTERRUPT_MARKER_PREFIX)
                    || CLAUDE_MACHINE_PROMPT_PREFIXES
                        .iter()
                        .any(|prefix| head.starts_with(prefix)));
            card.closed |= card.text.is_none() && !machine;
            return false;
        };
        card.matched.push(kind.to_string());
        card.text = Some(text.clone());
        let mut message = LastMessage::from_prompt(
            "notice",
            ParsedPrompt {
                prompt: text,
                ..prompt
            },
        );
        message.row_class = Some(RowClass::Notice);
        self.last_message = Some(message);
        true
    }

    /// Observe transcript order independently of submission events, whose Claude
    /// canonicalization delay must not delay or reorder list previews.
    pub(super) fn observe(
        &mut self,
        value: &Value,
        provider: ProviderKind,
        session: &str,
        raw_bytes: usize,
        complete: bool,
        retained_bytes: usize,
    ) -> Option<ParsedPrompt> {
        self.card_consumed = false;
        if self.observe_card(value, provider, session) {
            self.card_consumed = true;
            return None;
        }
        if self.observe_display(value, provider, session, raw_bytes, complete)
            || retained_bytes > MAX_PROVIDER_LINE_BYTES
        {
            return None;
        }
        let prompt = match provider {
            ProviderKind::Codex => parse_codex_prompt_value(value),
            ProviderKind::Claude => {
                let queued = parse_claude_enqueued_prompt_value(value, session);
                let human = queued.is_some() || claude_prompt_is_human_submitted(value);
                let prompt = queued.or_else(|| parse_claude_user_prompt_value(value, session));
                if let Some(prompt) = prompt {
                    let head = prompt.prompt.trim_start();
                    if crate::coordination::is_mailbox_reminder_prompt(&prompt.prompt)
                        || head.starts_with(CLAUDE_INTERRUPT_MARKER_PREFIX)
                        || CLAUDE_MACHINE_PROMPT_PREFIXES
                            .iter()
                            .any(|prefix| head.starts_with(prefix))
                    {
                        return None;
                    }
                    if human {
                        self.claude_human_seen = true;
                    }
                    if human || !self.claude_human_seen {
                        Some(prompt)
                    } else {
                        None
                    }
                } else if !self.claude_human_seen {
                    // Older transcripts without human-source tags retain the
                    // canonical last-prompt fallback, but it is not a message.
                    if let Some(prompt) = parse_claude_last_prompt_value(value, session)
                        && !row_classes::notice::matches("claude", &prompt.prompt, value)
                    {
                        return Some(prompt);
                    }
                    None
                } else {
                    None
                }
            }
        };
        if let Some(prompt) = &prompt {
            self.last_message = Some(LastMessage::from_prompt("user", prompt.clone()));
        } else if let Some(prompt) = assistant_prompt(value, provider, session) {
            self.last_message = Some(LastMessage::from_prompt("assistant", prompt));
        }
        prompt
    }
}

fn assistant_prompt(value: &Value, provider: ProviderKind, session: &str) -> Option<ParsedPrompt> {
    let text = match provider {
        ProviderKind::Claude => {
            if !claude_session_matches(value, session)
                || value.get("type")?.as_str()? != "assistant"
                || value.get("isSidechain").and_then(Value::as_bool) == Some(true)
                || value.get("isMeta").and_then(Value::as_bool) == Some(true)
            {
                return None;
            }
            let message = value.get("message")?;
            if message.get("role")?.as_str()? != "assistant" {
                return None;
            }
            claude_assistant_text(message.get("content")?)
        }
        ProviderKind::Codex => {
            let payload = value.get("payload")?;
            match value.get("type")?.as_str()? {
                "event_msg" if payload.get("type")?.as_str()? == "agent_message" => {
                    payload.get("message")?.as_str()?.to_string()
                }
                "response_item"
                    if payload.get("type")?.as_str()? == "message"
                        && payload.get("role")?.as_str()? == "assistant" =>
                {
                    message_text(payload.get("content")?, "output_text")?
                }
                _ => return None,
            }
        }
    };
    let mut prompt = bounded_prompt(&text)?;
    prompt.submitted_at = provider_timestamp(value);
    Some(prompt)
}

pub(crate) fn claude_assistant_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| match block.get("type").and_then(Value::as_str) {
            Some("text") => block.get("text").and_then(Value::as_str),
            Some("thinking") => block
                .get("thinking")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn message_text(content: &Value, kind: &str) -> Option<String> {
    if let Some(text) = content.as_str() {
        return Some(text.to_string());
    }
    Some(
        content
            .as_array()?
            .iter()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some(kind))
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

pub(super) fn clean_text(text: String) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect()
}

impl ProviderPromptTail {
    pub(super) fn restore_display_partial(&mut self) -> io::Result<()> {
        if self.offset == 0 || self.continuity.last() == Some(&b'\n') {
            return Ok(());
        }
        let start = self
            .offset
            .saturating_sub(row_classes::ADJACENT_BYTES as u64);
        let mut file = File::open(&self.source.path)?;
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = vec![0; (self.offset - start) as usize];
        file.read_exact(&mut bytes)?;
        if bytes.last() == Some(&b'\n') {
            return Ok(());
        }
        let fragment = match bytes.iter().rposition(|byte| *byte == b'\n') {
            Some(index) => &bytes[index + 1..],
            None if start == 0 => &bytes,
            None => return Ok(()),
        };
        if !fragment.is_empty() {
            self.consume(fragment, &mut Vec::new());
            self.display_only_partial = true;
        }
        Ok(())
    }
}

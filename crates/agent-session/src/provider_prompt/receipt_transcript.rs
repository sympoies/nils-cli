//! Restart-safe baseline for whole-turn Claude prompt receipt evidence.
use super::*;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

const MAX_APPEND_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Baseline {
    conversation: String,
    device: u64,
    inode: u64,
    offset: u64,
    anchor: [u8; 32],
}

pub(crate) struct Observation {
    pub(crate) conversation: String,
    pub(crate) match_id: Option<String>,
    pub(crate) saw_user_turn: bool,
    pub(crate) saw_queue_match: bool,
}

impl Baseline {
    pub(crate) fn capture(record: &SessionRecord) -> Option<Self> {
        let source = ProviderPromptTail::resolve_source(record)?;
        (source.provider == ProviderKind::Claude).then_some(())?;
        let (mut file, metadata) = open_regular_file(source.validated_path()?).ok()?;
        let identity = file_identity(&metadata);
        let offset = metadata.len();
        let anchor = read_anchor(&mut file, offset)?;
        let anchor = Sha256::digest(anchor).into();
        opened_file_still_current(source.path(), identity).then_some(Self {
            conversation: source.session_id,
            device: identity.device,
            inode: identity.inode,
            offset,
            anchor,
        })
    }

    pub(crate) fn observe(
        &self,
        record: &SessionRecord,
        matches: impl Fn(&str) -> bool,
    ) -> Option<Observation> {
        let source = ProviderPromptTail::resolve_source(record)?;
        (source.provider == ProviderKind::Claude && source.session_id == self.conversation)
            .then_some(())?;
        let (mut file, meta) = open_regular_file(source.validated_path()?).ok()?;
        let identity = file_identity(&meta);
        let length = meta.len().checked_sub(self.offset)?;
        if identity.device != self.device
            || identity.inode != self.inode
            || length > MAX_APPEND_BYTES
        {
            return None;
        }
        let anchor: [u8; 32] = Sha256::digest(read_anchor(&mut file, self.offset)?).into();
        if anchor != self.anchor {
            return None;
        }
        let mut append = Vec::with_capacity(length as usize);
        (&mut file).take(length).read_to_end(&mut append).ok()?;
        if append.len() != length as usize
            || (!append.is_empty() && !append.ends_with(b"\n"))
            || !opened_file_still_current(source.path(), identity)
        {
            return None;
        }
        let mut observed = Observation {
            conversation: self.conversation.clone(),
            match_id: None,
            saw_user_turn: false,
            saw_queue_match: false,
        };
        let mut matches_found = 0;
        for row in append.split(|byte| *byte == b'\n') {
            if row.is_empty() {
                continue;
            }
            let value: Value = serde_json::from_slice(row).ok()?;
            if !claude_session_matches(&value, &self.conversation) {
                continue;
            }
            if row_classes::claude_boundary(&value) {
                return None;
            }
            observed.saw_queue_match |= claude_queued_prompt_value(&value)
                .filter(|content| text_only(content))
                .and_then(|_| claude_queued_prompt_text(&value))
                .is_some_and(|text| matches(&text));
            let Some(text) = claude_user_message_text(&value).filter(|text| {
                row_classes::human_user_text("claude", text)
                    || crate::coordination::is_mailbox_reminder_prompt(text)
            }) else {
                continue;
            };
            observed.saw_user_turn = true;
            if !matches(&text) || !value.pointer("/message/content").is_some_and(text_only) {
                continue;
            }
            matches_found += 1;
            observed.match_id = user_turn_id(&value).map(str::to_owned);
        }
        if matches_found != 1 {
            observed.match_id = None;
        }
        Some(observed)
    }
}

fn read_anchor(file: &mut File, offset: u64) -> Option<Vec<u8>> {
    let start = offset.saturating_sub(PROVIDER_CONTINUITY_BYTES as u64);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut anchor = vec![0; (offset - start) as usize];
    file.read_exact(&mut anchor).ok()?;
    (anchor.is_empty() || anchor.ends_with(b"\n")).then_some(anchor)
}

fn text_only(content: &Value) -> bool {
    content.is_string()
        || content.as_array().is_some_and(|items| {
            items.iter().all(|item| {
                item["type"] == "text"
                    && item["text"]
                        .as_str()
                        .is_some_and(|text| !text.trim().is_empty())
            })
        })
}

pub(crate) fn user_turn_id(value: &Value) -> Option<&str> {
    value
        .get("uuid")
        .or_else(|| value.get("messageUuid"))?
        .as_str()
        .filter(|id| {
            !id.trim().is_empty()
                && id.len() <= 256
                && !id.contains(['/', '\\'])
                && !id.contains("://")
        })
}

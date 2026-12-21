//! Complete Claude user turns appended after a durable dispatch baseline.
use super::*;
use crate::send::claude_notice::sha256;
use serde::Deserialize;

const MAX_APPEND_BYTES: u64 = 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Baseline {
    conversation: String,
    stamp: native_notice::Stamp,
}

pub(crate) struct Turn {
    pub(crate) conversation: String,
    pub(crate) id: String,
}

impl Baseline {
    pub(crate) fn capture(record: &SessionRecord) -> Option<Self> {
        let source = ProviderPromptTail::resolve_source(record)?;
        (source.provider == ProviderKind::Claude).then_some(())?;
        let stamp = native_notice::Baseline::pin(source.validated_path()?.to_owned())?.stamp;
        Some(Self {
            conversation: source.session_id,
            stamp,
        })
    }

    pub(crate) fn confirm(
        &self,
        record: &SessionRecord,
        matches: impl Fn(&str) -> bool,
    ) -> Option<Turn> {
        let source = ProviderPromptTail::resolve_source(record)?;
        (source.provider == ProviderKind::Claude && source.session_id == self.conversation)
            .then_some(())?;
        let path = source.validated_path()?;
        let (mut file, metadata) = open_regular_file(path).ok()?;
        let identity = file_identity(&metadata);
        let length = metadata.len().checked_sub(self.stamp.eof)?;
        if (identity.device, identity.inode) != (self.stamp.device, self.stamp.inode)
            || length > MAX_APPEND_BYTES
            || !self.continuous(&mut file)
        {
            return None;
        }
        file.seek(SeekFrom::Start(self.stamp.eof)).ok()?;
        let mut appended = vec![0; length as usize];
        file.read_exact(&mut appended).ok()?;
        if appended.last() != Some(&b'\n')
            || file.metadata().ok()?.len() != metadata.len()
            || !self.continuous(&mut file)
            || !opened_file_still_current(path, identity)
        {
            return None;
        }

        let mut id = None;
        let mut seen = std::collections::HashSet::new();
        for row in appended.split_inclusive(|byte| *byte == b'\n') {
            if row.len() > MAX_PROVIDER_LINE_BYTES {
                return None;
            }
            let value: Value = serde_json::from_slice(row).ok()?;
            if !claude_session_matches(&value, &self.conversation) {
                continue;
            }
            if row_classes::claude_boundary(&value) {
                return None;
            }
            let Some(text) = whole_user_text(&value) else {
                continue;
            };
            let turn_id = user_turn_id(&value);
            if let Some(turn_id) = turn_id
                && !seen.insert(turn_id.to_owned())
            {
                return None;
            }
            if matches(&text) {
                if id.is_some() {
                    return None;
                }
                id = Some(turn_id?.to_owned());
            }
        }
        Some(Turn {
            conversation: self.conversation.clone(),
            id: id?,
        })
    }

    fn continuous(&self, file: &mut File) -> bool {
        read_continuity(file, self.stamp.eof)
            .is_ok_and(|bytes| sha256(&bytes) == self.stamp.continuity_sha256)
    }
}

fn whole_user_text(value: &Value) -> Option<String> {
    let content = value.pointer("/message/content")?;
    if !content.is_string()
        && !content.as_array().is_some_and(|blocks| {
            blocks.iter().all(|block| {
                block["type"] == "text"
                    && block["text"]
                        .as_str()
                        .is_some_and(|text| !text.trim().is_empty())
            })
        })
    {
        return None;
    }
    claude_user_message_text(value).filter(|text| row_classes::human_user_text("claude", text))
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

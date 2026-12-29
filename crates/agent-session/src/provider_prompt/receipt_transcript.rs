//! Complete Claude user turns appended after a durable dispatch baseline.
use super::*;
use crate::prompt_delivery::image_composer::ImageCaption;
use crate::send::claude_notice::sha256;
use serde::Deserialize;
use std::io::{BufRead, BufReader};

const MAX_APPEND_BYTES: u64 = 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Baseline {
    conversation: String,
    stamp: native_notice::Stamp,
    image_caption: Option<ImageCaption>,
}

pub(crate) struct Turn {
    pub(crate) conversation: String,
    pub(crate) id: String,
    pub(crate) text: String,
    end: u64,
}

#[derive(Default)]
pub(crate) struct Observation {
    pub(crate) turn: Option<Turn>,
    pub(crate) saw_user_row: bool,
    pub(crate) queue: Option<QueuedPrompt>,
    // A stale queue row cannot prove delivery or authorize a recovery key.
    pub(crate) saw_queue_match: bool,
    // An attachment before the candidate turn can drain an older enqueue
    // even when its provider timestamp is too old to confirm this paste.
    attachments: std::collections::HashSet<String>,
}

impl Observation {
    pub(crate) fn drained_by_attachment(&self, later: &Self) -> bool {
        self.queue.as_ref().is_some_and(|queue| {
            self.attachments.contains(&queue.key) || later.attachments.contains(&queue.key)
        })
    }
}

#[derive(Debug)]
pub(crate) struct QueuedPrompt {
    pub(crate) text: String,
    pub(crate) key: String,
    queued_at: Option<jiff::Timestamp>,
}

impl QueuedPrompt {
    pub(super) fn new(value: &Value, conversation: &str, text: String, end: u64) -> Self {
        // Claude records the enqueue time again on the queued_command, even
        // when the attachment arrives after another dispatch. Untimed rows
        // are identified by their position in the pinned transcript.
        let time = provider_timestamp(&value["attachment"]).or_else(|| provider_timestamp(value));
        let queued_at = time.as_ref().and_then(|stamp| stamp.parse().ok());
        let stamp = time.unwrap_or_else(|| end.to_string());
        let key = sha256(format!("{conversation}\0{stamp}\0{text}").as_bytes());
        Self {
            text,
            key,
            queued_at,
        }
    }

    // The provider can append an attachment long after the original enqueue.
    // A new file offset alone cannot make a timestamped message fresh.
    pub(crate) fn fresh_since(&self, baseline: jiff::Timestamp) -> bool {
        self.queued_at.is_none_or(|time| time >= baseline)
    }
}

pub(crate) fn matches_queue(
    queued: &str,
    caption: Option<&ImageCaption>,
    exact: impl FnOnce(&str) -> bool,
) -> bool {
    match caption {
        Some(caption) => caption.matches(queued, queue_text),
        None => queue_text(queued).is_some_and(exact),
    }
}

/// Claude Code 2.1.354 puts the same id on both tags of a queued paste.
/// Only the two framing newlines belong to the wrapper.
fn queue_text(queued: &str) -> Option<&str> {
    if !queued.contains("<pasted_content") && !queued.contains("</pasted_content") {
        return Some(queued);
    }
    let (id, body) = queued
        .strip_prefix("<pasted_content id=\"")?
        .split_once("\">\n")?;
    if id.len() != 4 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let text = body.strip_suffix(&format!("\n</pasted_content id=\"{id}\">"))?;
    (!text.contains("<pasted_content") && !text.contains("</pasted_content")).then_some(text)
}

impl Baseline {
    pub(crate) fn capture(record: &SessionRecord, text: &str) -> Option<Self> {
        let source = ProviderPromptTail::resolve_source(record)?;
        (source.provider == ProviderKind::Claude).then_some(())?;
        let stamp = native_notice::Baseline::pin(source.validated_path()?.to_owned())?.stamp;
        Some(Self {
            conversation: source.session_id,
            stamp,
            image_caption: ImageCaption::capture(text, &record.cwd),
        })
    }

    pub(crate) fn already_contains(&self, original: &Self, turn: &Turn) -> bool {
        self.conversation == turn.conversation
            && self.stamp.device == original.stamp.device
            && self.stamp.inode == original.stamp.inode
            && self.stamp.eof >= turn.end
    }

    // An incomplete scan cannot prove delivery. A queue match seen before
    // the interruption can still rule out another attempt owning the turn.
    pub(crate) fn scan_into(
        &self,
        record: &SessionRecord,
        dispatched_at: jiff::Timestamp,
        until: Option<&Self>,
        matches: impl Fn(&str) -> bool,
        observed: &mut Observation,
    ) -> Option<()> {
        let source = ProviderPromptTail::resolve_source(record)?;
        (source.provider == ProviderKind::Claude && source.session_id == self.conversation)
            .then_some(())?;
        let path = source.validated_path()?;
        let (mut file, metadata) = open_regular_file(path).ok()?;
        let identity = file_identity(&metadata);
        // For a previous queue confirmation we only need to know whether
        // its turn had appeared by the next dispatch. Never count the turn
        // currently being reconciled as that earlier delivery.
        let end = match until {
            Some(limit) => {
                (limit.conversation == self.conversation
                    && limit.stamp.device == self.stamp.device
                    && limit.stamp.inode == self.stamp.inode
                    && limit.stamp.eof <= metadata.len()
                    && limit.continuous(&mut file))
                .then_some(())?;
                limit.stamp.eof
            }
            None => metadata.len(),
        };
        let length = end.checked_sub(self.stamp.eof)?;
        if (identity.device, identity.inode) != (self.stamp.device, self.stamp.inode)
            || (until.is_none() && length > MAX_APPEND_BYTES)
            || !self.continuous(&mut file)
        {
            return None;
        }
        file.seek(SeekFrom::Start(self.stamp.eof)).ok()?;
        // A historical window may span a long assistant response. Stream
        // bounded rows up to the next dispatch and stop at the first drain.
        let mut reader = BufReader::new((&mut file).take(length));
        let mut row = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut offset = self.stamp.eof;
        while offset < end {
            row.clear();
            reader
                .by_ref()
                .take(MAX_PROVIDER_LINE_BYTES as u64 + 1)
                .read_until(b'\n', &mut row)
                .ok()?;
            if row.len() > MAX_PROVIDER_LINE_BYTES || row.last() != Some(&b'\n') {
                return None;
            }
            offset += row.len() as u64;
            let value: Value = serde_json::from_slice(&row).ok()?;
            if !claude_session_matches(&value, &self.conversation) {
                continue;
            }
            if row_classes::claude_boundary(&value) {
                return None;
            }
            if let Some(text) = claude_enqueued_text(&value, &self.conversation) {
                if !matches_queue(&text, self.image_caption.as_ref(), |candidate| {
                    !candidate.starts_with('!') && matches(candidate)
                }) {
                    // A shell enqueue normally lacks the leading bang. Either
                    // spelling can block refusal, but neither proves delivery.
                    observed.saw_queue_match |= queue_text(&text).is_some_and(|candidate| {
                        (candidate.starts_with('!') && matches(candidate))
                            || matches(&format!("!{candidate}"))
                    });
                    continue;
                }
                let queue =
                    QueuedPrompt::new(&value, &self.conversation, text.into_owned(), offset);
                observed.saw_queue_match = true;
                let attachment = value["type"] == "attachment";
                if attachment && observed.turn.is_none() {
                    observed.attachments.insert(queue.key.clone());
                }
                if !queue.fresh_since(dispatched_at) {
                    continue;
                }
                if observed
                    .queue
                    .as_ref()
                    .is_some_and(|prior| prior.key != queue.key)
                {
                    return None;
                }
                observed.queue = Some(queue);
                if until.is_some() && attachment {
                    break;
                }
            }
            // Even an output row rules out a negative observation.
            observed.saw_user_row |=
                value["type"] == "user" && value["isMeta"] != true && value["isSidechain"] != true;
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
                if observed.turn.is_some() {
                    return None;
                }
                observed.turn = Some(Turn {
                    conversation: self.conversation.clone(),
                    id: turn_id?.to_owned(),
                    text,
                    end: offset,
                });
                if until.is_some() {
                    break;
                }
            }
        }
        if file.metadata().ok()?.len() != metadata.len()
            || !self.continuous(&mut file)
            || !opened_file_still_current(path, identity)
        {
            return None;
        }
        Some(())
    }

    fn continuous(&self, file: &mut File) -> bool {
        read_continuity(file, self.stamp.eof)
            .is_ok_and(|bytes| sha256(&bytes) == self.stamp.continuity_sha256)
    }
}

fn whole_user_text(value: &Value) -> Option<String> {
    let content = value.pointer("/message/content")?;
    text_only(content).then_some(())?;
    let text = claude_user_message_text(value)?;
    if let Some(command) = row_classes::shell_command::input_command(&text) {
        // A tagged human prompt can contain the literal markup.
        return (!claude_prompt_is_human_submitted(value)).then(|| format!("!{command}"));
    }
    (!text.starts_with('!') && row_classes::human_user_text("claude", &text)).then_some(text)
}

fn text_only(content: &Value) -> bool {
    content.is_string()
        || content.as_array().is_some_and(|blocks| {
            blocks.iter().all(|block| {
                block["type"] == "text"
                    && block["text"]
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

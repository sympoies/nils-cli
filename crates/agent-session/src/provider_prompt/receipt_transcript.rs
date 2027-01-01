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
    stamp: Option<native_notice::Stamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<CommandOrigin>,
    image_caption: Option<ImageCaption>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) trimmed_shell_sha256: Option<String>,
}

#[derive(Deserialize, Serialize)]
enum CommandOrigin {
    Pinned,
    NoTranscript,
}

pub(crate) struct Turn {
    file: FileIdentity,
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

/// Claude Code 2.1.354 can drop the whole whitespace prefix after `!`
/// when draining a queued command. Keep the exact request identity separate.
pub(crate) fn trimmed_shell_digest(text: &str) -> Option<String> {
    let command = text.strip_prefix('!')?;
    let trimmed = command.trim_start();
    (!trimmed.is_empty() && trimmed != command)
        .then(|| crate::send_guard::key::input_digest(&format!("!{trimmed}")))
}

impl Baseline {
    pub(crate) fn capture(record: &SessionRecord, text: &str) -> Option<Self> {
        let source = ProviderPromptTail::resolve_source(record)?;
        (source.provider == ProviderKind::Claude).then_some(())?;
        let stamp = native_notice::Baseline::pin(source.validated_path()?.to_owned())?.stamp;
        Some(Self {
            conversation: source.session_id,
            stamp: Some(stamp),
            command: None,
            image_caption: ImageCaption::capture(text, &record.cwd),
            trimmed_shell_sha256: trimmed_shell_digest(text),
        })
    }

    pub(crate) fn capture_command(record: &SessionRecord) -> Option<Self> {
        use native_notice::CaptureError;
        let (command, stamp) = match native_notice::Baseline::capture(record) {
            Ok(file) => (CommandOrigin::Pinned, Some(file.stamp)),
            Err(CaptureError::NoTranscript) => (CommandOrigin::NoTranscript, None),
            Err(CaptureError::Unavailable) => return None,
        };
        Some(Self {
            conversation: record.provider_resume.as_ref()?.session_id.clone(),
            stamp,
            command: Some(command),
            image_caption: None,
            trimmed_shell_sha256: None,
        })
    }

    pub(crate) fn is_command(&self) -> bool {
        self.command.is_some()
    }

    pub(crate) fn already_contains(&self, turn: &Turn) -> bool {
        self.conversation == turn.conversation
            && self.stamp.as_ref().is_some_and(|stamp| {
                (stamp.device, stamp.inode) == (turn.file.device, turn.file.inode)
                    && stamp.eof >= turn.end
            })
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
        let start = match &self.stamp {
            Some(stamp) => {
                ((identity.device, identity.inode) == (stamp.device, stamp.inode)).then_some(())?;
                stamp.eof
            }
            None => {
                // Only a complete pre-paste search can establish absence.
                // An older file moved into view is not a fresh transcript.
                matches!(self.command, Some(CommandOrigin::NoTranscript)).then_some(())?;
                let created = jiff::Timestamp::try_from(metadata.created().ok()?).ok()?;
                (created > dispatched_at).then_some(())?;
                0
            }
        };
        // For a previous queue confirmation we only need to know whether
        // its turn had appeared by the next dispatch. Never count the turn
        // currently being reconciled as that earlier delivery.
        let end = match until {
            Some(limit) => {
                let stamp = limit.stamp.as_ref()?;
                (limit.conversation == self.conversation
                    && (stamp.device, stamp.inode) == (identity.device, identity.inode)
                    && stamp.eof <= metadata.len()
                    && limit.continuous(&mut file))
                .then_some(())?;
                stamp.eof
            }
            None => metadata.len(),
        };
        let length = end.checked_sub(start)?;
        if (until.is_none() && length > MAX_APPEND_BYTES) || !self.continuous(&mut file) {
            return None;
        }
        file.seek(SeekFrom::Start(start)).ok()?;
        // A historical window may span a long assistant response. Stream
        // bounded rows up to the next dispatch and stop at the first drain.
        let mut reader = BufReader::new((&mut file).take(length));
        let mut row = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut offset = start;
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
            if !self.is_command()
                && let Some(text) = claude_enqueued_text(&value, &self.conversation)
            {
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
            let Some(text) = whole_user_text(&value, self.is_command()) else {
                continue;
            };
            let turn_id = user_turn_id(&value);
            if let Some(turn_id) = turn_id
                && !seen.insert(turn_id.to_owned())
            {
                return None;
            }
            if matches(&text) {
                // A new file may contain imported history. An explicit older
                // timestamp contradicts freshness even in a new transcript.
                if self.stamp.is_none()
                    && let Some(time) = value.get("timestamp")
                {
                    let time = time.as_str()?.parse::<jiff::Timestamp>().ok()?;
                    (time >= dispatched_at).then_some(())?;
                }
                if observed.turn.is_some() {
                    return None;
                }
                observed.turn = Some(Turn {
                    file: identity,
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
        self.stamp.as_ref().is_none_or(|stamp| {
            read_continuity(file, stamp.eof)
                .is_ok_and(|bytes| sha256(&bytes) == stamp.continuity_sha256)
        })
    }
}

fn whole_user_text(value: &Value, command: bool) -> Option<String> {
    let content = value.pointer("/message/content")?;
    text_only(content).then_some(())?;
    let text = claude_user_message_text(value)?;
    if command {
        (!claude_prompt_is_human_submitted(value)).then_some(())?;
        return claude_slash_command_text(&text);
    }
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

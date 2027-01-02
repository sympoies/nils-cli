//! Launch-owned notice receipts and first-row history binding.
use super::initial_prompt::{NOTICE, Receipt};
use crate::send::claude_notice::sha256;
use crate::{CliContext, CliError, SessionRecord};
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PairedEvent {
    Found(u64, String),
    /// Next line is not written yet (EOF or partial line without trailing LF).
    Pending,
    ReadError,
    /// Next complete line is not the matching `user_message` event.
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BoundRow {
    pub(crate) offset: u64,
    pub(crate) text: String,
    pub(crate) row_sha256: String,
    pub(crate) paired_event: Option<(u64, String)>,
    pub(crate) paired_pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lookup<T> {
    Found(T),
    Missing,
    Incomplete,
}

impl<T> Lookup<T> {
    pub(crate) fn found(self) -> Option<T> {
        match self {
            Self::Found(value) => Some(value),
            Self::Missing | Self::Incomplete => None,
        }
    }

    pub(crate) fn is_incomplete(&self) -> bool {
        matches!(self, Self::Incomplete)
    }
}

#[cfg(test)]
pub(crate) fn submitted_notice(
    context: &CliContext,
    record: &SessionRecord,
    text: &str,
) -> Result<(), CliError> {
    super::initial_prompt::prepare(context, record, text, true)?;
    super::initial_prompt::submitted(context, record, text, true)
}

/// Whether a private launch receipt file was written for this session.
pub(crate) fn has_receipt(context: &CliContext, record: &SessionRecord) -> bool {
    crate::session_dir(context, &record.id)
        .join(NOTICE)
        .is_file()
}

/// Pin a pending Codex launch receipt using `record.provider_resume`, if present.
pub(crate) fn bind_codex_record(context: &CliContext, record: &SessionRecord) {
    if let Some(id) = record
        .provider_resume
        .as_ref()
        .map(|p| p.session_id.as_str())
    {
        let _ = bind_codex_session(context, record, id);
    }
}

/// Pin a pending Codex launch receipt to the launch's first bound conversation id.
pub(crate) fn bind_codex_session(
    context: &CliContext,
    record: &SessionRecord,
    provider_session_id: &str,
) -> Result<(), CliError> {
    super::initial_prompt::pin(context, record, provider_session_id)
}

/// The text a Claude paste wrapper encloses.
pub(crate) fn paste_inner(text: &str) -> Option<&str> {
    let text = text.strip_prefix("\n\n<pasted_content id=\"")?;
    let (id, rest) = text.split_once("\">\n")?;
    if id.len() != 4 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let suffix = format!("</pasted_content id=\"{id}\">\n");
    rest.strip_suffix(&suffix)
}

/// The card text a row carries for a receipt of `bytes` and `sha256`. Claude's paste
/// wrapper adds a newline after card text that has none, so a pasted row may match with
/// exactly that one trailing newline removed.
pub(crate) fn receipt_text<'a>(text: &'a str, bytes: usize, sha256_hex: &str) -> Option<&'a str> {
    let exact = |t: &str| t.len() == bytes && sha256(t.as_bytes()) == sha256_hex;
    if exact(text) {
        return Some(text);
    }
    let inner = paste_inner(text)?;
    if exact(inner) {
        return Some(inner);
    }
    let bare = inner.strip_suffix('\n').filter(|t| !t.ends_with('\n'))?;
    exact(bare).then_some(bare)
}

fn unwrap_paste(text: &str) -> Option<&str> {
    if super::parse_notice(text).is_some() {
        return Some(text);
    }
    let inner = paste_inner(text)?;
    super::parse_notice(inner)?;
    Some(inner)
}

pub(crate) fn codex_user_text(value: &Value) -> Option<String> {
    if value["type"] != "response_item"
        || value["payload"]["type"] != "message"
        || value["payload"]["role"] != "user"
    {
        return None;
    }
    let content = value.pointer("/payload/content")?;
    if let Some(text) = content.as_str() {
        return Some(text.to_owned());
    }
    let items = content.as_array()?;
    let mut parts = Vec::new();
    for item in items {
        if let Some(text) = item
            .get("text")
            .and_then(Value::as_str)
            .or_else(|| item.get("content").and_then(Value::as_str))
        {
            parts.push(text);
        }
    }
    Some(parts.join("\n"))
}

pub(crate) fn matches_row(value: &Value, text: &str) -> bool {
    (value["type"] == "user"
        && value["message"]["role"] == "user"
        && value["message"]["content"].as_str().is_some_and(|content| {
            receipt_text(content, text.len(), &sha256(text.as_bytes())) == Some(text)
        }))
        || codex_user_text(value).as_deref() == Some(text)
}

const MIN_PLAIN_ECHO_PREFIX: usize = 100;

/// Claude repeats the launch text in `last-prompt` and queued-input rows.
pub(crate) fn echoes_notice(value: &Value, text: &str) -> bool {
    let echoed = match value["type"].as_str() {
        Some("last-prompt") => value["lastPrompt"].as_str(),
        Some("queue-operation") if value["operation"] == "enqueue" => value["content"].as_str(),
        _ => None,
    };
    echoed.is_some_and(|echoed| {
        unwrap_paste(echoed) == Some(text)
            || paste_inner(echoed).unwrap_or(echoed) == text
            || flattened_echo(echoed, text)
            || truncated_echo(echoed, text)
    })
}

/// Claude flattens a notice shorter than its echo limit to single-line text
/// without an ellipsis, so the whole notice survives with whitespace changed.
fn flattened_echo(echoed: &str, text: &str) -> bool {
    echoed.split_whitespace().eq(text.split_whitespace())
}

/// Claude's display echo flattens newlines to spaces and cuts long text to
/// about 200 characters plus `…`, so only a prefix of the notice survives. The
/// prefix must cover the whole header line to count as the bound notice.
fn truncated_echo(echoed: &str, text: &str) -> bool {
    let Some(prefix) = echoed.strip_suffix('…') else {
        return false;
    };
    // An envelope notice must show its whole header; plain text needs a long enough prefix.
    let anchored = if text.starts_with("<!--") {
        prefix.contains("-->")
    } else {
        prefix.chars().count() >= MIN_PLAIN_ECHO_PREFIX
    };
    anchored && text.replace('\n', " ").starts_with(prefix)
}

pub(crate) fn bound_row(binding: &BoundRow, offset: u64, line: &[u8], value: &Value) -> bool {
    binding.offset == offset
        && sha256(crate::provider_prompt::native_notice::payload(line)) == binding.row_sha256
        && matches_row(value, &binding.text)
}

/// Check whether `line` at `offset` is the exact paired Codex `user_message` event for `binding`.
pub(crate) fn bound_paired_event(paired: Option<&(u64, String)>, offset: u64, line: &[u8]) -> bool {
    paired.is_some_and(|(at, hash)| {
        *at == offset && sha256(crate::provider_prompt::native_notice::payload(line)) == *hash
    })
}

/// Peek the immediately following JSONL line in a Codex transcript for the paired `user_message` event.
pub(crate) fn peek_codex_paired_event<R: std::io::BufRead>(
    reader: &mut R,
    next_offset: u64,
    expected_text: &str,
) -> PairedEvent {
    let mut next_line = Vec::new();
    let Ok(read) = reader.read_until(b'\n', &mut next_line) else {
        return PairedEvent::ReadError;
    };
    if read == 0 || !next_line.ends_with(b"\n") {
        return PairedEvent::Pending;
    }
    let Ok(value) = serde_json::from_slice::<Value>(&next_line) else {
        return PairedEvent::Absent;
    };
    if value["type"] == "event_msg"
        && value["payload"]["type"] == "user_message"
        && value["payload"]["message"].as_str() == Some(expected_text)
    {
        PairedEvent::Found(
            next_offset,
            sha256(crate::provider_prompt::native_notice::payload(&next_line)),
        )
    } else {
        PairedEvent::Absent
    }
}

/// Locate an exact launch receipt and the first user row, independently of paging direction.
pub(crate) fn binding(
    state: &Path,
    session: &crate::provider_history::HistorySession,
    deadline: std::time::Instant,
) -> Lookup<BoundRow> {
    binding_for_source(
        state,
        &session.provider,
        &session.provider_session_id,
        session.agent_profile.as_deref(),
        &session.transcript_path,
        deadline,
    )
}

pub(crate) fn binding_for_source(
    state: &Path,
    provider: &str,
    provider_session_id: &str,
    agent_profile: Option<&str>,
    transcript_path: &Path,
    deadline: std::time::Instant,
) -> Lookup<BoundRow> {
    if !matches!(provider, "claude" | "codex") {
        return Lookup::Missing;
    }
    let context = CliContext {
        state_dir: state.to_path_buf(),
        host: None,
    };
    let entries = match std::fs::read_dir(state.join("sessions")) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Lookup::Missing,
        Err(_) => return Lookup::Incomplete,
    };
    let mut found = None;
    for (index, entry) in entries.enumerate() {
        if index >= 10_000 || std::time::Instant::now() >= deadline {
            return Lookup::Incomplete;
        }
        let Ok(entry) = entry else {
            return Lookup::Incomplete;
        };
        let Ok(file_type) = entry.file_type() else {
            return Lookup::Incomplete;
        };
        if !file_type.is_dir() {
            continue;
        }
        let receipt = match Receipt::read(&entry.path()) {
            Ok(Some(receipt)) if receipt.matches_provider(provider) => receipt,
            Ok(_) => continue,
            Err(error) if error.code() == "launch-notice-invalid" => continue,
            Err(_) => return Lookup::Incomplete,
        };
        // Only a receipt durably pinned to this conversation id may match.
        if receipt.provider_session_id.as_deref() != Some(provider_session_id) {
            continue;
        }
        let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if receipt.launch.session_id != id || receipt.launch.profile.as_deref() != agent_profile {
            continue;
        }
        // Check durable provider identity from the session record (immutable across resume/clear).
        let Ok(record) = crate::load_session_record(&context, &id) else {
            return Lookup::Incomplete;
        };
        let Ok(current) = crate::send::claude_notice::Launch::from_record(&record) else {
            continue;
        };
        if record.agent != provider
            || current.generation < receipt.launch.generation
            || (current.generation == receipt.launch.generation && current != receipt.launch)
        {
            continue;
        }
        if found.is_some() {
            return Lookup::Missing;
        }
        found = Some(receipt);
    }
    let Some(receipt) = found else {
        return Lookup::Missing;
    };
    if !receipt.eligible() {
        return Lookup::Missing;
    }
    let dir = crate::session_dir(&context, &receipt.launch.session_id);
    match first_row(
        provider,
        provider_session_id,
        transcript_path,
        deadline,
        &receipt,
    ) {
        Lookup::Found(row) => receipt.resolve(&dir, row),
        Lookup::Missing => Lookup::Missing,
        Lookup::Incomplete => Lookup::Incomplete,
    }
}

// A complete first candidate settles the claim even on mismatch. EOF before a
// candidate is retryable and must leave the submitted receipt untouched.
fn first_row(
    provider: &str,
    provider_session_id: &str,
    transcript_path: &Path,
    deadline: std::time::Instant,
    receipt: &Receipt,
) -> Lookup<Option<BoundRow>> {
    use std::io::{BufRead, Read};
    let Ok(file) = std::fs::File::open(transcript_path) else {
        return Lookup::Incomplete;
    };
    let mut reader = std::io::BufReader::new(file.take(1024 * 1024 + 1));
    let mut line = Vec::new();
    let mut offset = 0u64;
    loop {
        line.clear();
        if std::time::Instant::now() >= deadline {
            return Lookup::Incomplete;
        }
        let Ok(read) = reader.read_until(b'\n', &mut line) else {
            return Lookup::Incomplete;
        };
        if read == 0 {
            return if reader.get_ref().limit() == 0 {
                Lookup::Incomplete
            } else {
                Lookup::Missing
            };
        }
        if line.len() > 1024 * 1024 || offset > 1024 * 1024 {
            return Lookup::Incomplete;
        }
        if !line.ends_with(b"\n") {
            return if reader.get_ref().limit() == 0 {
                Lookup::Incomplete
            } else {
                Lookup::Missing
            };
        }
        let Ok(value) = serde_json::from_slice::<Value>(&line) else {
            return Lookup::Incomplete;
        };
        match provider {
            "claude" => {
                if value["type"] == "user" && value["message"]["role"] == "user" {
                    if value["sessionId"].as_str() != Some(provider_session_id)
                        || value["isSidechain"].as_bool() != Some(false)
                    {
                        return Lookup::Found(None);
                    }
                    let Some(inner) = value["message"]["content"]
                        .as_str()
                        .and_then(|text| receipt_text(text, receipt.bytes, &receipt.sha256))
                    else {
                        return Lookup::Found(None);
                    };
                    if !receipt.matches_metadata(inner) {
                        return Lookup::Found(None);
                    }
                    return Lookup::Found(Some(BoundRow {
                        offset,
                        text: inner.to_owned(),
                        row_sha256: sha256(crate::provider_prompt::native_notice::payload(&line)),
                        paired_event: None,
                        paired_pending: false,
                    }));
                }
            }
            "codex" => {
                if value["type"] == "response_item"
                    && value["payload"]["type"] == "message"
                    && value["payload"]["role"] == "user"
                {
                    let kinds = value
                        .pointer(
                            "/payload/internal_chat_message_metadata_passthrough/content_item_kinds",
                        )
                        .and_then(Value::as_array);
                    if kinds.is_some_and(|kinds| {
                        !kinds
                            .iter()
                            .any(|kind| matches!(kind.as_str(), Some("user.text" | "user.image")))
                    }) {
                        offset += line.len() as u64;
                        continue;
                    }
                    // The history text projection can discard images and insert
                    // separators. Neither is valid evidence for a single paste.
                    let content = &value["payload"]["content"];
                    if kinds.is_some_and(|kinds| kinds.iter().any(|kind| kind == "user.image"))
                        || content.as_array().is_some_and(|items| {
                            items.len() != 1 || items[0]["type"] != "input_text"
                        })
                    {
                        return Lookup::Found(None);
                    }
                    let Some(text) = codex_user_text(&value) else {
                        return Lookup::Found(None);
                    };
                    if !crate::provider_prompt::row_classes::human_user_text("codex", &text)
                        || crate::provider_prompt::row_classes::notice::matches(
                            "codex", &text, &value,
                        )
                    {
                        offset += line.len() as u64;
                        continue;
                    }
                    if text.len() != receipt.bytes
                        || sha256(text.as_bytes()) != receipt.sha256
                        || !receipt.matches_metadata(&text)
                    {
                        return Lookup::Found(None);
                    }
                    let row_sha256 = sha256(crate::provider_prompt::native_notice::payload(&line));
                    let next_offset = offset + line.len() as u64;
                    let (paired_event, paired_pending) =
                        match peek_codex_paired_event(&mut reader, next_offset, &text) {
                            PairedEvent::Found(at, hash) => (Some((at, hash)), false),
                            PairedEvent::Pending if reader.get_ref().limit() == 0 => {
                                return Lookup::Incomplete;
                            }
                            PairedEvent::Pending => (None, true),
                            PairedEvent::ReadError => return Lookup::Incomplete,
                            PairedEvent::Absent => (None, false),
                        };
                    return Lookup::Found(Some(BoundRow {
                        offset,
                        text,
                        row_sha256,
                        paired_event,
                        paired_pending,
                    }));
                }
            }
            _ => return Lookup::Found(None),
        }
        offset += line.len() as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::unwrap_paste;

    #[test]
    fn accepts_only_exact_single_paste_envelope() {
        let notice = "<!-- agent-notice:v1 kind=example source=fixture -->\n\nbody\n";
        let wrapped =
            format!("\n\n<pasted_content id=\"abcd\">\n{notice}</pasted_content id=\"abcd\">\n");
        assert_eq!(unwrap_paste(notice), Some(notice));
        assert_eq!(unwrap_paste(&wrapped), Some(notice));
        for changed in [
            wrapped.replace(
                "</pasted_content id=\"abcd\">",
                "</pasted_content id=\"abce\">",
            ),
            format!("prefix{wrapped}"),
            format!("{wrapped}extra"),
            format!("\n\n<pasted_content id=\"abcd\">\n{wrapped}</pasted_content id=\"abcd\">\n"),
        ] {
            assert_eq!(unwrap_paste(&changed), None);
        }
    }
}

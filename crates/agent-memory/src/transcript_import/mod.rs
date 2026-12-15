//! Transcript readers and one-shot backfill importer for the conversation
//! archive.
//!
//! This module is self-contained (it depends only on `serde`, `serde_json`,
//! `sha2`, `jiff` and `libc`) so it can move into the archive crate unchanged.
//! Row fields and the dedup key follow the draft in #4730; they are bound to
//! the frozen v1 spec once it lands.
//!
//! Only the user prompt and the final assistant answer of each turn are
//! extracted. Thinking, tool calls, tool results, commentary and sidechains
//! never reach a [`Row`].

mod claude;
mod codex;
mod store;

use std::path::PathBuf;

use serde::Serialize;
use sha2::{Digest, Sha256};

pub use store::{Counts, ImportOptions, Report, import};

/// Redaction hook: returns the redacted text and the number of redactions.
/// The caller passes the same redactor the live writer uses.
pub type Redactor = fn(&str) -> (String, u32);

/// Per-row text cap (1 MiB), matching the live writer.
const MAX_TEXT_BYTES: usize = 1 << 20;

/// agy is out of scope here: its key is defined by #4731.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Harness {
    Claude,
    Codex,
}

impl Harness {
    pub fn name(&self) -> &'static str {
        match self {
            Harness::Claude => "claude",
            Harness::Codex => "codex",
        }
    }
}

/// The agent-session record that owns a transcript.
#[derive(Debug, Clone)]
pub struct Owner {
    pub role: String,
    pub session_id: String,
    pub host: String,
    pub account: Option<String>,
}

/// One transcript to import. `owner: None` means no known session owns it.
#[derive(Debug, Clone)]
pub struct Source {
    pub harness: Harness,
    pub owner: Option<Owner>,
    /// Transcript files in chronological order; rotated files may repeat rows.
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RowSource {
    pub kind: String,
    pub msg_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub v: u32,
    pub id: String,
    pub ts: String,
    pub turn_id: String,
    pub role: String,
    pub session_id: String,
    pub provider_session_id: Option<String>,
    pub provider_msg_id: Option<String>,
    pub host: String,
    pub speaker: String,
    pub who: Option<String>,
    pub cls: String,
    pub source: RowSource,
    pub text: String,
    pub capture: String,
    pub redactions: u32,
    pub harness: String,
    // Agent-row fields; null when unknown (and on user rows).
    pub model: Option<String>,
    pub effort: Option<String>,
    pub account: Option<String>,
    pub stop_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

/// `sha256(harness|provider_session_id|turn component|cls)` as hex (spec).
pub fn dedup_key(harness: &str, provider_session_id: &str, turn: &str, cls: &str) -> String {
    sha256_hex(format!("{harness}|{provider_session_id}|{turn}|{cls}").as_bytes())
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `role` is a path component: separators, `.`, `..` and empty become
/// `_unassigned`.
pub(crate) fn safe_role(role: &str) -> String {
    if role.is_empty() || role == "." || role == ".." || role.contains(['/', '\\']) {
        "_unassigned".into()
    } else {
        role.into()
    }
}

/// Parse transcript file contents (in order) into archive rows.
/// Unparsable lines are skipped. Rows with a repeated `id` keep the first.
pub fn parse(harness: Harness, files: &[&str], owner: &Owner, redact: Redactor) -> Vec<Row> {
    parse_counted(harness, files, owner, redact).rows
}

/// Rows plus the number of transcript rows skipped because the transcript
/// does not state which provider session they belong to.
pub struct Parsed {
    pub rows: Vec<Row>,
    pub unattributed: usize,
}

pub fn parse_counted(harness: Harness, files: &[&str], owner: &Owner, redact: Redactor) -> Parsed {
    let mut build = RowBuilder {
        harness: harness.name(),
        owner,
        redact,
    };
    let mut unattributed = 0;
    let mut rows = match harness {
        Harness::Claude => claude::parse(files, &mut build, &mut unattributed),
        Harness::Codex => codex::parse(files, &mut build, &mut unattributed),
    };
    // Same id, same text is one record. A `final` with different text stays
    // so it can supersede; other classes keep the first row.
    let mut ids = std::collections::HashSet::new();
    let mut finals = std::collections::HashSet::new();
    rows.retain(|row| {
        if row.cls == "final" {
            finals.insert((row.id.clone(), row.text.clone()))
        } else {
            ids.insert(row.id.clone())
        }
    });
    Parsed { rows, unattributed }
}

/// Fields common to every row a reader emits.
pub(crate) struct Draft<'a> {
    pub cls: &'a str,
    pub ts: &'a str,
    /// Provider turn id; empty means none, and `text:<text key>` applies.
    pub turn_id: &'a str,
    pub provider_session_id: &'a str,
    pub provider_msg_id: Option<&'a str>,
    pub text: &'a str,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub stop_reason: Option<&'a str>,
}

pub(crate) struct RowBuilder<'a> {
    harness: &'static str,
    owner: &'a Owner,
    redact: Redactor,
}

impl RowBuilder<'_> {
    /// Returns `None` when the timestamp is unusable or the text is empty.
    pub(crate) fn build(&mut self, draft: Draft<'_>) -> Option<Row> {
        let ts = normalize_ts(draft.ts)?;
        if draft.text.trim().is_empty() {
            return None;
        }
        // Redact the whole text first, then cap the redacted result, so a
        // secret straddling the cap is never half kept and an expanding
        // redactor cannot exceed the cap.
        let (redacted, redactions) = (self.redact)(draft.text);
        let (text, truncated) = cap(&redacted);
        let text = text.to_string();
        let agent = draft.cls == "final";
        // Text key: first 16 hex of sha256 of the raw trimmed text, before
        // redaction and truncation.
        let text_key = sha256_hex(draft.text.trim().as_bytes())[..16].to_string();
        let turn_id = if draft.turn_id.is_empty() {
            format!("text:{text_key}")
        } else {
            draft.turn_id.to_string()
        };
        let component = if draft.cls == "human" {
            format!("{turn_id}#{text_key}")
        } else {
            turn_id.clone()
        };
        let key_session = if draft.provider_session_id.is_empty() {
            self.owner.session_id.as_str()
        } else {
            draft.provider_session_id
        };
        // The key joins its inputs with `|`; a value containing one is invalid.
        if key_session.contains('|') || turn_id.contains('|') {
            return None;
        }
        Some(Row {
            v: 1,
            id: dedup_key(self.harness, key_session, &component, draft.cls),
            ts,
            turn_id,
            role: safe_role(&self.owner.role),
            session_id: self.owner.session_id.clone(),
            provider_session_id: (!draft.provider_session_id.is_empty())
                .then(|| draft.provider_session_id.to_string()),
            provider_msg_id: draft.provider_msg_id.map(str::to_string),
            host: self.owner.host.clone(),
            speaker: if agent { "agent" } else { "user" }.into(),
            who: None,
            cls: draft.cls.into(),
            source: RowSource {
                kind: "terminal".into(),
                msg_id: None,
            },
            text,
            capture: "import".into(),
            redactions,
            harness: self.harness.to_string(),
            model: draft.model.filter(|_| agent).map(str::to_string),
            effort: draft.effort.filter(|_| agent).map(str::to_lowercase),
            account: self.owner.account.clone().filter(|_| agent),
            stop_reason: draft.stop_reason.filter(|_| agent).map(str::to_string),
            truncated: truncated.then_some(true),
        })
    }
}

fn cap(text: &str) -> (&str, bool) {
    if text.len() <= MAX_TEXT_BYTES {
        return (text, false);
    }
    let mut end = MAX_TEXT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

/// UTC RFC 3339 with milliseconds.
fn normalize_ts(raw: &str) -> Option<String> {
    let ts: jiff::Timestamp = raw.parse().ok()?;
    Some(ts.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

/// Stop reasons the archive accepts (ACP values); anything else is unknown.
pub(crate) fn known_stop_reason(raw: Option<&str>) -> Option<&str> {
    raw.filter(|value| matches!(*value, "end_turn" | "max_tokens" | "refusal" | "cancelled"))
}

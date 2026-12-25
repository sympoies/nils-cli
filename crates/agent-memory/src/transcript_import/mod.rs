//! Transcript readers and one-shot backfill importer for the conversation
//! archive.
//!
//! Only the user prompt and the final assistant answer of each turn are
//! extracted. Thinking, tool calls, tool results, commentary and sidechains
//! never reach a [`Row`].

mod agy;
mod claude;
mod codex;
mod discover;
mod store;

use std::path::PathBuf;

use crate::{Cls, Row, SessionContext};
pub use agy::user_request;
pub use discover::{Owners, Root};
pub use store::{Counts, ImportOptions, Incomplete, Report, import, import_roots};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Harness {
    Claude,
    Codex,
    Agy,
}

impl Harness {
    pub fn name(&self) -> &'static str {
        match self {
            Harness::Claude => "claude",
            Harness::Codex => "codex",
            Harness::Agy => "agy",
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
    /// The provider conversation the files are stored under.
    pub conversation: String,
    /// Transcript files in chronological order; rotated files may repeat rows.
    pub files: Vec<PathBuf>,
}

/// Splits a prompt that is an agent-session notice into its message id and body.
pub type NoticeParser = fn(&str) -> Option<(Option<String>, String)>;

/// Parse transcript file contents (in order) into archive rows.
/// Unparsable lines are skipped. Rows with a repeated `id` keep the first.
pub fn parse(harness: Harness, files: &[&str], owner: &Owner) -> Vec<Row> {
    parse_counted(harness, files, owner).rows
}

/// Rows plus the number of transcript rows skipped because the transcript
/// does not state which provider session they belong to.
pub struct Parsed {
    pub rows: Vec<Row>,
    pub unattributed: usize,
}

pub fn parse_counted(harness: Harness, files: &[&str], owner: &Owner) -> Parsed {
    parse_source(harness, files, "", owner, |_| None)
}

pub(crate) fn parse_source(
    harness: Harness,
    files: &[&str],
    conversation: &str,
    owner: &Owner,
    notice: NoticeParser,
) -> Parsed {
    let mut build = RowBuilder {
        harness: harness.name(),
        ctx: SessionContext {
            session_id: owner.session_id.clone(),
            role: Some(owner.role.clone()),
            host: owner.host.clone(),
            account: owner.account.clone(),
            ..Default::default()
        },
        notice,
    };
    let mut unattributed = 0;
    let mut rows = match harness {
        Harness::Claude => claude::parse(files, &mut build, &mut unattributed),
        Harness::Codex => codex::parse(files, &mut build, &mut unattributed),
        Harness::Agy => agy::parse(files, conversation, &mut build),
    };
    // Same id, same text is one record. A `final` with different text stays
    // so it can supersede; other classes keep the first row.
    let mut ids = std::collections::HashSet::new();
    let mut finals = std::collections::HashSet::new();
    rows.retain(|row| {
        if row.cls == Cls::Final {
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

pub(crate) struct RowBuilder {
    harness: &'static str,
    ctx: SessionContext,
    notice: NoticeParser,
}

impl RowBuilder {
    fn build(&mut self, draft: Draft<'_>) -> Option<Row> {
        let ts = normalize_ts(draft.ts)?;
        crate::capture::imported(&self.ctx, self.harness, ts, draft, self.notice)
    }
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

//! Transcript readers and one-shot backfill importer for the conversation
//! archive.
//!
//! Only the user prompt and the final assistant answer of each turn are
//! extracted. Thinking, tool calls, tool results, commentary and sidechains
//! never reach a [`Row`].

mod agy;
mod claude;
mod claude_fork;
mod claude_versions;
mod codex;
mod compressed;
mod discover;
mod repeated;
mod store;
mod unchanged;
mod without_role;

use std::path::PathBuf;

use crate::{Cls, Row, SessionContext};
pub use agy::user_request;
pub use claude::is_machine_prompt;
pub use claude_versions::{SkippedPrompts, VersionCounts, VersionRange};
pub use compressed::CompressedRolloutErrors;
pub use discover::{Owners, Root};
pub use store::{Counts, ImportOptions, Incomplete, Report, import, import_roots};
pub use without_role::{WithoutRole, WithoutRoleMonth};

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

/// What to do with the last turn of a transcript, which may still run. Every
/// turn before it has ended. The variants go from careful to certain.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum LastTurn {
    /// The session works on it, so more text can follow.
    Hold,
    /// Store it unless a tool call follows its text.
    #[default]
    IfEnded,
    /// The session no longer runs. Store the text that exists.
    Store,
}

/// The agent-session record that owns a transcript.
#[derive(Debug, Clone, Default)]
pub struct Owner {
    pub role: String,
    pub session_id: String,
    pub host: String,
    pub account: Option<String>,
    pub last_turn: LastTurn,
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
    pub(crate) versions: Option<claude_versions::Versions>,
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
    let mut build = RowBuilder::new(harness, owner, notice);
    let mut unattributed = 0;
    let mut versions = None;
    let mut rows = match harness {
        Harness::Claude => {
            let (rows, found) = claude::parse(files, &mut build, &mut unattributed);
            versions = Some(found);
            rows
        }
        Harness::Codex => codex::parse(files, &mut build, &mut unattributed),
        Harness::Agy => agy::parse(files, conversation, &mut build),
    };
    deduplicate(&mut rows);
    Parsed {
        rows,
        unattributed,
        versions,
    }
}

fn deduplicate(rows: &mut Vec<Row>) {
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
    /// The text is not an answer, because the turn never got one.
    pub incomplete: bool,
}

pub(crate) struct RowBuilder {
    harness: &'static str,
    ctx: SessionContext,
    notice: NoticeParser,
    last_turn: LastTurn,
}

impl RowBuilder {
    fn new(harness: Harness, owner: &Owner, notice: NoticeParser) -> Self {
        Self {
            harness: harness.name(),
            ctx: SessionContext {
                session_id: owner.session_id.clone(),
                role: Some(owner.role.clone()),
                host: owner.host.clone(),
                account: owner.account.clone(),
                ..Default::default()
            },
            notice,
            last_turn: owner.last_turn,
        }
    }

    /// Whether the last turn of the transcript is stored. `open` means that
    /// it has no answer yet.
    fn keeps_last(&self, open: bool) -> bool {
        match self.last_turn {
            LastTurn::Hold => false,
            LastTurn::IfEnded => !open,
            LastTurn::Store => true,
        }
    }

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

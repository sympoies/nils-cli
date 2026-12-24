//! Idempotent append of parsed rows into `<archive>/<role>/<YYYY-MM>.<host>.jsonl`.

use super::discover::{Ownership, discover};
use super::{Harness, NoticeParser, Owner, Owners, Parsed, Root, Row, Source, parse_source};
use crate::lock::IMPORT_WAIT;
use crate::writer::append_batch;
use crate::{ArchiveConfig, Cls};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::{fmt, fs};

#[derive(Clone)]
pub struct ImportOptions {
    /// The directory, the roles and the source switches. Other rows are ignored.
    pub config: ArchiveConfig,
    pub host: String,
    /// Only rows whose UTC date is on or after this `YYYY-MM-DD`.
    pub since: Option<String>,
    pub dry_run: bool,
    /// Finds the prompts that are notices, which are a source of their own.
    pub notice: NoticeParser,
    /// Attributes a copied row to the session that ran the turn.
    pub owners: Owners,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub written: usize,
    pub skipped: usize,
}

/// Counts keyed by `(role, harness, YYYY-MM)`.
#[derive(Debug, Default)]
pub struct Report {
    pub counts: BTreeMap<(String, String, String), Counts>,
    /// Transcripts with no owning session (skipped, never guessed).
    pub unowned: usize,
    /// Those of them that have several claims and no single owner.
    pub conflicting: usize,
    /// Rows of those transcripts, keyed by `(harness, YYYY-MM)`.
    pub unowned_rows: BTreeMap<(String, String), usize>,
    /// Copied transcript rows whose origin session is not stated, or has no
    /// known or no single owner, and those that a fork copied. Also rows that
    /// two conversations hold, when nothing shows which one copied them.
    pub unattributed: usize,
    /// Answers of the archived roles whose turn has no prompt. Some
    /// turns have none, such as those of a command. Many can mean that the
    /// provider has a new record for prompts.
    pub answers_without_prompt: usize,
}

impl Report {
    pub fn total_written(&self) -> usize {
        self.counts.values().map(|c| c.written).sum()
    }
    pub fn total_skipped(&self) -> usize {
        self.counts.values().map(|c| c.skipped).sum()
    }
}

/// An import that could not read or write everything. The rest is done, and
/// a repeat only adds what is still missing.
#[derive(Debug)]
pub struct Incomplete {
    pub report: Report,
    pub failures: Vec<String>,
}

impl fmt::Display for Incomplete {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} records, transcripts or months failed; the first is {}",
            self.failures.len(),
            self.failures.first().map_or("unknown", String::as_str)
        )
    }
}

/// Find every transcript under `roots` and import it. `failures` starts with
/// what the caller could not read while it collected the owners.
pub fn import_roots(
    roots: &[Root],
    options: &ImportOptions,
    mut failures: Vec<String>,
) -> Result<Report, Incomplete> {
    let sources = discover(roots, &options.owners, &mut failures);
    run(&sources, options, failures)
}

/// Import every source. Transcripts are only read. Rows whose `id` is already
/// in the target file are skipped, so a re-run appends nothing.
pub fn import(sources: &[Source], options: &ImportOptions) -> Result<Report, Incomplete> {
    run(sources, options, Vec::new())
}

fn run(
    sources: &[Source],
    options: &ImportOptions,
    mut failures: Vec<String>,
) -> Result<Report, Incomplete> {
    let mut report = Report::default();
    // (role, month) -> rows with their harness label
    let mut groups: BTreeMap<(String, String), Vec<Row>> = BTreeMap::new();
    let mut held = HeldRows::default();
    for source in sources {
        let parsed = match read(source, options) {
            Ok(parsed) => parsed,
            Err(failure) => {
                failures.push(failure);
                continue;
            }
        };
        report.unattributed += parsed.unattributed;
        if source.harness == Harness::Claude {
            held.add(&parsed.rows);
        }
        let turn = |row: &Row| (row.provider_session_id.clone(), row.turn_id.clone());
        let prompts = parsed.rows.iter().filter(|row| row.cls != Cls::Final);
        let prompted: HashSet<_> = prompts.map(turn).collect();
        let wanted = parsed.rows.into_iter().filter(|row| {
            let since = options.since.as_deref();
            options.config.source_enabled(row) && since.is_none_or(|since| row.ts[..10] >= *since)
        });
        if source.owner.is_none() {
            let before = report.unowned_rows.values().sum::<usize>();
            for row in wanted {
                let key = (row.harness, row.ts[..7].to_string());
                *report.unowned_rows.entry(key).or_default() += 1;
            }
            if report.unowned_rows.values().sum::<usize>() > before {
                report.unowned += 1;
                let owner = options.owners.of(source.harness, &source.conversation);
                report.conflicting += usize::from(matches!(owner, Ownership::Conflicting));
            }
            continue;
        }
        for mut row in wanted {
            let conversation = row.provider_session_id.as_deref().unwrap_or_default();
            match options.owners.of(source.harness, conversation) {
                Ownership::Owned(owner) => {
                    row.role = crate::row::sanitize_role(&owner.role);
                    row.session_id = owner.session_id.clone();
                }
                // The transcript has an owner, so its own turns belong to it.
                Ownership::Unknown if conversation == source.conversation => {}
                Ownership::Conflicting | Ownership::Unknown => {
                    report.unattributed += 1;
                    continue;
                }
            }
            if !options.config.archives(&row.role) {
                continue;
            }
            let answer = row.cls == Cls::Final;
            report.answers_without_prompt += usize::from(answer && !prompted.contains(&turn(&row)));
            let key = (row.role.clone(), row.ts[..7].to_string());
            groups.entry(key).or_default().push(row);
        }
    }
    for ((role, month), mut rows) in groups {
        let found = rows.len();
        rows.retain(|row| !held.by_two_conversations(row));
        report.unattributed += found - rows.len();
        if rows.is_empty() {
            continue;
        }
        let outcome = match append_batch(&options.config.dir, &rows, options.dry_run, IMPORT_WAIT) {
            Ok(outcome) => outcome,
            Err(error) => {
                failures.push(format!("{role}/{month}: {error}"));
                continue;
            }
        };
        for (row, written) in rows.iter().zip(outcome) {
            let counts = report
                .counts
                .entry((role.clone(), row.harness.clone(), month.clone()))
                .or_default();
            if written {
                counts.written += 1;
            } else {
                counts.skipped += 1;
            }
        }
    }
    if failures.is_empty() {
        Ok(report)
    } else {
        Err(Incomplete { report, failures })
    }
}

/// The conversation that holds each Claude row, by the `uuid` of the row. `None`
/// means that several do. A fork of an older Claude Code version repeats the
/// rows of its parent under its own session id and marks nothing.
#[derive(Default)]
struct HeldRows(HashMap<String, Option<String>>);

impl HeldRows {
    fn add(&mut self, rows: &[Row]) {
        for row in rows {
            let (Some(uuid), session) = (&row.provider_msg_id, &row.provider_session_id) else {
                continue;
            };
            let held = self
                .0
                .entry(uuid.clone())
                .or_insert_with(|| session.clone());
            if held != session {
                *held = None;
            }
        }
    }

    fn by_two_conversations(&self, row: &Row) -> bool {
        let uuid = row.provider_msg_id.as_ref();
        uuid.is_some_and(|uuid| self.0.get(uuid) == Some(&None))
    }
}

fn read(source: &Source, options: &ImportOptions) -> Result<Parsed, String> {
    let mut contents = Vec::with_capacity(source.files.len());
    for path in &source.files {
        let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        // A live transcript can end inside a character; that line is skipped.
        contents.push(String::from_utf8_lossy(&bytes).into_owned());
    }
    let files: Vec<&str> = contents.iter().map(String::as_str).collect();
    // An unowned transcript is parsed only to count its rows.
    let mut owner = source.owner.clone().unwrap_or_else(|| Owner {
        role: String::new(),
        session_id: String::new(),
        host: String::new(),
        account: None,
    });
    owner.host = options.host.clone();
    Ok(parse_source(
        source.harness,
        &files,
        &source.conversation,
        &owner,
        options.notice,
    ))
}

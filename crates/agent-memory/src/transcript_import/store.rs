//! Idempotent append of parsed rows into `<archive>/<role>/<YYYY-MM>.<host>.jsonl`.

use super::discover::{Ownership, discover};
use super::repeated::{Repeated, Texts};
use super::unchanged::Unchanged;
use super::{CompressedRolloutErrors, RowBuilder, codex, compressed, deduplicate};
use super::{Harness, NoticeParser, Owners, Parsed, Root, Row, Source, parse_source};
use super::{VersionCounts, VersionRange, WithoutRole};
use crate::lock::IMPORT_WAIT;
use crate::removed::Marks;
use crate::row::{UNASSIGNED, sanitize_role};
use crate::writer::{Outcome, append_batch};
use crate::{ArchiveConfig, Cls};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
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
    /// The `capture` value of the rows: `import` or `reconcile`.
    pub capture: &'static str,
    /// The `batch` value of the rows, which names this run.
    pub batch: Option<String>,
    /// Only the conversations that this session ran, also those that it resumed
    /// from another session.
    pub session: Option<String>,
    /// Skip a conversation that has not changed since the run that this file
    /// records.
    pub unchanged: Option<PathBuf>,
    /// Also store a row when another role has the same text at another time.
    pub repeated_text: bool,
    /// Remembers the repeated texts that this and earlier runs held back.
    pub held_texts: Option<PathBuf>,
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
    /// Rows of those transcripts, keyed by `(harness, YYYY-MM)`, with the
    /// prompts that the reader dropped because of their version.
    pub unowned_rows: BTreeMap<(String, String), usize>,
    /// The conversations whose session has no role. Nothing of them is stored.
    pub without_role: WithoutRole,
    /// Copied transcript rows whose origin session is not stated, or has no
    /// known or no single owner, and those that a fork copied. Also rows that
    /// two conversations hold, when nothing shows which one copied them.
    pub unattributed: usize,
    /// Answers of the archived roles whose turn has no prompt. Some
    /// turns have none, such as those of a command. Many can mean that the
    /// provider has a new record for prompts.
    pub answers_without_prompt: usize,
    /// Compressed Codex rollouts skipped in their entirety.
    pub compressed_rollout_errors: CompressedRolloutErrors,
    /// The transcripts of archived roles, by the version that wrote them.
    pub claude: BTreeMap<VersionRange, VersionCounts>,
    /// Rows that were held back, because another role has the same text at the
    /// same time, or at another time.
    pub same_text_same_time: usize,
    pub same_text_other_time: usize,
    /// Rows from before `since` that the archive does not have. A reconcile run
    /// has no first date and would store them.
    pub missing_before_since: usize,
    /// Rows that were removed, and rows of removed sessions.
    pub removed: usize,
    /// Transcripts that were not read, because nothing had changed.
    pub unchanged: usize,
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
    pub report: Box<Report>,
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
    let mut report = Report::default();
    let sources = discover(
        roots,
        &options.owners,
        &mut failures,
        &mut report.compressed_rollout_errors,
    );
    run(&sources, options, failures, report)
}

/// Import every source. Transcripts are only read. Rows whose `id` is already
/// in the target file are skipped, so a re-run appends nothing.
pub fn import(sources: &[Source], options: &ImportOptions) -> Result<Report, Incomplete> {
    run(sources, options, Vec::new(), Report::default())
}

fn run(
    sources: &[Source],
    options: &ImportOptions,
    mut failures: Vec<String>,
    mut report: Report,
) -> Result<Report, Incomplete> {
    let marks = match Marks::load(&options.config.dir) {
        Ok(marks) => marks,
        Err(error) => {
            failures.push(format!("the marks of removed rows: {error}"));
            let report = Box::new(report);
            return Err(Incomplete { report, failures });
        }
    };
    // (role, month) -> rows, and the source of each
    let mut groups: BTreeMap<(String, String), Vec<(Row, usize)>> = BTreeMap::new();
    let mut held = HeldRows::default();
    let texts = options.held_texts.as_deref().map(Texts::load);
    let mut texts = texts.unwrap_or_default();
    let mut versions = HashMap::new();
    let mut unchanged = options
        .unchanged
        .as_ref()
        .map(|path| Unchanged::load(path, options));
    let selected = |source: &Source| {
        options.session.as_ref().is_none_or(|session| {
            let owners = &options.owners;
            owners.claimed_by(source.harness, &source.conversation, session)
        })
    };
    let too_early = |ts: &str| {
        let since = options.since.as_deref();
        since.is_some_and(|since| ts[..10] < *since)
    };
    let early = |row: &Row| too_early(&row.ts);
    for (index, source) in sources.iter().enumerate() {
        if !selected(source) {
            continue;
        }
        if unchanged
            .as_mut()
            .is_some_and(|known| known.skips(index, source))
        {
            report.unchanged += 1;
            continue;
        }
        let errors = &mut report.compressed_rollout_errors;
        let before = errors.total();
        let parsed = read(source, options, errors);
        if (parsed.is_err() || errors.total() != before)
            && let Some(unchanged) = &mut unchanged
        {
            unchanged.failed(index);
        }
        let parsed = match parsed {
            Ok(parsed) => parsed,
            Err(failure) => {
                failures.push(failure);
                continue;
            }
        };
        report.unattributed += parsed.unattributed;
        let owner = source.owner.as_ref();
        let mut old_prompts = Vec::new();
        if let Some(found) = &parsed.versions
            && options.config.user
        {
            let prompts = found.old_rows.iter().filter(|row| row.cls != Cls::Final);
            let times = prompts.map(|row| row.ts.clone());
            old_prompts.extend(times.filter(|ts| !too_early(ts)));
        }
        // They are not stored, but another transcript can have a copy of them.
        let mut old_rows = Vec::new();
        if let Some(found) = parsed.versions {
            old_rows = found.old_rows;
            if owner.is_some_and(|owner| options.config.archives(&owner.role)) {
                let counts = report.claude.entry(found.oldest).or_default();
                counts.transcripts += 1;
                counts.skipped += found.skipped;
                versions.insert(index, found.oldest);
            }
        }
        old_rows.retain(|row| options.config.source_enabled(row));
        for row in &old_rows {
            let conversation = row.provider_session_id.as_deref().unwrap_or_default();
            let role = match options.owners.of(source.harness, conversation) {
                Ownership::Owned(owner) => sanitize_role(&owner.role),
                _ => owner.map_or_else(String::new, |owner| sanitize_role(&owner.role)),
            };
            texts.add(row, Some((&role, false)));
        }
        if source.harness == Harness::Claude {
            held.add(index, parsed.rows.iter().chain(&old_rows));
        }
        let turn = |row: &Row| (row.provider_session_id.clone(), row.turn_id.clone());
        let prompts = parsed.rows.iter().filter(|row| row.cls != Cls::Final);
        let prompted: HashSet<_> = prompts.map(turn).collect();
        let wanted = parsed.rows.into_iter();
        let wanted = wanted.filter(|row| options.config.source_enabled(row));
        if source.owner.is_none() {
            let before = report.unowned_rows.values().sum::<usize>();
            for ts in &old_prompts {
                let key = (source.harness.name().to_string(), ts[..7].to_string());
                *report.unowned_rows.entry(key).or_default() += 1;
            }
            for row in wanted {
                texts.add(&row, None);
                if early(&row) {
                    continue;
                }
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
        if owner.is_some_and(|owner| sanitize_role(&owner.role) == UNASSIGNED) {
            for ts in &old_prompts {
                let without_role = &mut report.without_role;
                without_role.add_old(source.harness, ts, &source.conversation);
            }
        }
        for mut row in wanted {
            row.capture = options.capture.into();
            row.batch.clone_from(&options.batch);
            let conversation = row.provider_session_id.as_deref().unwrap_or_default();
            match options.owners.of(source.harness, conversation) {
                Ownership::Owned(owner) => {
                    row.role = sanitize_role(&owner.role);
                    row.session_id = owner.session_id.clone();
                }
                // The transcript has an owner, so its own turns belong to it.
                Ownership::Unknown if conversation == source.conversation => {}
                Ownership::Conflicting | Ownership::Unknown => {
                    report.unattributed += usize::from(!early(&row));
                    continue;
                }
            }
            let archived = options.config.archives(&row.role);
            texts.add(&row, Some((&row.role, archived)));
            if !archived {
                if row.role == UNASSIGNED && !early(&row) {
                    report.without_role.add(&row);
                }
                continue;
            }
            if marks.hold(&row) {
                report.removed += usize::from(!early(&row));
                continue;
            }
            let answer = row.cls == Cls::Final && !early(&row);
            report.answers_without_prompt += usize::from(answer && !prompted.contains(&turn(&row)));
            let key = (row.role.clone(), row.ts[..7].to_string());
            groups.entry(key).or_default().push((row, index));
        }
    }
    if let Some(unchanged) = &mut unchanged {
        // The next run must read all of them again to see the common rows.
        let sources = held.shared.iter();
        sources.for_each(|index| unchanged.failed(*index));
    }
    for ((role, month), mut found) in groups {
        found.retain(|(row, index)| {
            if early(row) {
                return !held.by_two_conversations(row) && texts.repeated(row).is_none();
            }
            let mut unused = VersionCounts::default();
            let version = versions.get(index);
            let counts = version.and_then(|version| report.claude.get_mut(version));
            let counts = counts.unwrap_or(&mut unused);
            let prompt = usize::from(row.cls != Cls::Final);
            if held.by_two_conversations(row) {
                report.unattributed += 1;
                counts.skipped.in_two_transcripts += prompt;
                return false;
            }
            match texts.repeated(row) {
                Some(Repeated::SameTime) => {
                    report.same_text_same_time += 1;
                    counts.skipped.same_text_same_time += prompt;
                    false
                }
                Some(Repeated::OtherTime) if !options.repeated_text => {
                    report.same_text_other_time += 1;
                    counts.skipped.same_text_other_time += prompt;
                    false
                }
                _ => {
                    counts.prompts += prompt;
                    true
                }
            }
        });
        let (before, found): (Vec<_>, Vec<_>) = found.into_iter().partition(|(row, _)| early(row));
        let before: Vec<Row> = before.into_iter().map(|(row, _)| row).collect();
        if !before.is_empty() {
            match append_batch(&options.config.dir, &before, true, IMPORT_WAIT) {
                Ok(missing) => {
                    let missing = missing.iter().filter(|row| **row == Outcome::Written);
                    report.missing_before_since += missing.count();
                }
                Err(error) => failures.push(format!("{role}/{month}: {error}")),
            }
        }
        if found.is_empty() {
            continue;
        }
        let (rows, from): (Vec<Row>, HashSet<usize>) = found.into_iter().unzip();
        let outcome = match append_batch(&options.config.dir, &rows, options.dry_run, IMPORT_WAIT) {
            Ok(outcome) => outcome,
            Err(error) => {
                failures.push(format!("{role}/{month}: {error}"));
                if let Some(unchanged) = &mut unchanged {
                    from.into_iter().for_each(|index| unchanged.failed(index));
                }
                continue;
            }
        };
        for (row, written) in rows.iter().zip(outcome) {
            let counts = report
                .counts
                .entry((role.clone(), row.harness.clone(), month.clone()))
                .or_default();
            if written == Outcome::Written {
                counts.written += 1;
            } else {
                counts.skipped += 1;
            }
        }
    }
    if let Some(path) = &options.held_texts
        && let Err(error) = texts.save(path)
    {
        failures.push(format!("the list of repeated texts: {error}"));
    }
    if let Some(Err(error)) = unchanged.map(Unchanged::save) {
        failures.push(format!("the list of unchanged transcripts: {error}"));
    }
    if failures.is_empty() {
        Ok(report)
    } else {
        let report = Box::new(report);
        Err(Incomplete { report, failures })
    }
}

/// The conversation that holds each Claude row. A fork of an older Claude Code
/// version repeats the rows of its parent under its own session id and marks
/// nothing.
#[derive(Default)]
struct HeldRows {
    /// By the `uuid` of the row: its conversation, or `None` for several, and
    /// the first source that holds it.
    rows: HashMap<String, (Option<String>, usize)>,
    /// The sources that hold a row of another conversation.
    shared: HashSet<usize>,
}

impl HeldRows {
    fn add<'a>(&mut self, index: usize, rows: impl Iterator<Item = &'a Row>) {
        for row in rows {
            let (Some(uuid), session) = (&row.provider_msg_id, &row.provider_session_id) else {
                continue;
            };
            let held = self.rows.entry(uuid.clone());
            let (held, first) = held.or_insert_with(|| (session.clone(), index));
            if held != session {
                *held = None;
                self.shared.extend([*first, index]);
            }
        }
    }

    fn by_two_conversations(&self, row: &Row) -> bool {
        let uuid = row.provider_msg_id.as_ref();
        uuid.is_some_and(|uuid| self.rows.get(uuid).is_some_and(|(held, _)| held.is_none()))
    }
}

fn read(
    source: &Source,
    options: &ImportOptions,
    errors: &mut CompressedRolloutErrors,
) -> Result<Parsed, String> {
    // An unowned transcript is parsed only to count its rows.
    let mut owner = source.owner.clone().unwrap_or_default();
    owner.host = options.host.clone();
    if source.harness == Harness::Codex {
        let mut build = RowBuilder::new(source.harness, &owner, options.notice);
        return read_codex(source, &mut build, errors);
    }
    let mut contents = Vec::with_capacity(source.files.len());
    for path in &source.files {
        let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        // A live transcript can end inside a character; that line is skipped.
        contents.push(String::from_utf8_lossy(&bytes).into_owned());
    }
    let files: Vec<&str> = contents.iter().map(String::as_str).collect();
    Ok(parse_source(
        source.harness,
        &files,
        &source.conversation,
        &owner,
        options.notice,
    ))
}

fn read_codex(
    source: &Source,
    build: &mut RowBuilder,
    errors: &mut CompressedRolloutErrors,
) -> Result<Parsed, String> {
    // Only the newest readable rollout can have a turn still in progress.
    let mut files = Vec::new();
    let mut unattributed = 0;
    for path in source.files.iter().rev() {
        let failed = |error| format!("{}: {error}", path.display());
        let file = fs::File::open(path).map_err(failed)?;
        let last = files.is_empty();
        let parsed = if compressed::is_compressed(path) {
            let Some(parsed) = compressed::read(file, build, last, errors) else {
                continue;
            };
            parsed
        } else {
            codex::parse_file(std::io::BufReader::new(file), build, last, false).map_err(failed)?
        };
        files.push(parsed.rows);
        unattributed += parsed.unattributed;
    }
    let mut rows = files.into_iter().rev().flatten().collect();
    deduplicate(&mut rows);
    Ok(Parsed {
        rows,
        unattributed,
        versions: None,
    })
}

//! Idempotent append of parsed rows into `<archive>/<role>/<YYYY-MM>.<host>.jsonl`.

use super::{Row, Source, parse_counted};
use crate::lock::IMPORT_WAIT;
use crate::writer::append_batch;
use std::collections::BTreeMap;
use std::{fs, io, path::PathBuf};

#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub archive_dir: PathBuf,
    pub host: String,
    /// Only rows whose UTC date is on or after this `YYYY-MM-DD`.
    pub since: Option<String>,
    pub dry_run: bool,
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
    /// Copied transcript rows whose origin session is not stated.
    pub unattributed: usize,
}

impl Report {
    pub fn total_written(&self) -> usize {
        self.counts.values().map(|c| c.written).sum()
    }
    pub fn total_skipped(&self) -> usize {
        self.counts.values().map(|c| c.skipped).sum()
    }
}

/// Import every source. Transcripts are only read. Rows whose `id` is already
/// in the target file are skipped, so a re-run appends nothing.
pub fn import(sources: &[Source], options: &ImportOptions) -> io::Result<Report> {
    let mut report = Report::default();
    // (role, month) -> rows with their harness label
    let mut groups: BTreeMap<(String, String), Vec<Row>> = BTreeMap::new();
    for source in sources {
        let Some(owner) = &source.owner else {
            report.unowned += 1;
            continue;
        };
        let contents = source
            .files
            .iter()
            .map(fs::read_to_string)
            .collect::<io::Result<Vec<_>>>()?;
        let refs: Vec<&str> = contents.iter().map(String::as_str).collect();
        let mut owner = owner.clone();
        owner.host = options.host.clone();
        let parsed = parse_counted(source.harness, &refs, &owner);
        report.unattributed += parsed.unattributed;
        for row in parsed.rows {
            if options
                .since
                .as_deref()
                .is_some_and(|since| row.ts[..10] < *since)
            {
                continue;
            }
            let key = (row.role.clone(), row.ts[..7].to_string());
            groups.entry(key).or_default().push(row);
        }
    }
    for ((role, month), rows) in groups {
        let outcome = append_batch(&options.archive_dir, &rows, options.dry_run, IMPORT_WAIT)?;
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
    Ok(report)
}

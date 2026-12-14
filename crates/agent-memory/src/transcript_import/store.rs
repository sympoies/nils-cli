//! Idempotent append of parsed rows into `<archive>/<role>/<YYYY-MM>.<host>.jsonl`.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{Redactor, Row, Source, parse_counted, safe_role};

const LOCK_WAIT: Duration = Duration::from_secs(10);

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
pub fn import(sources: &[Source], options: &ImportOptions, redact: Redactor) -> io::Result<Report> {
    let mut report = Report::default();
    // (role, month) -> rows with their harness label
    let mut groups: BTreeMap<(String, String), Vec<(String, Row)>> = BTreeMap::new();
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
        let parsed = parse_counted(source.harness, &refs, &owner, redact);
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
            groups
                .entry(key)
                .or_default()
                .push((source.harness.name().to_string(), row));
        }
    }
    for ((role, month), rows) in groups {
        let path = options
            .archive_dir
            .join(safe_role(&role))
            .join(format!("{month}.{}.jsonl", options.host));
        let outcome = append_new(&path, &rows, options.dry_run)?;
        for ((harness, _), written) in rows.iter().zip(outcome) {
            let counts = report
                .counts
                .entry((role.clone(), harness.clone(), month.clone()))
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

/// Appends rows whose id is absent. Returns, per input row, whether it was
/// (or in a dry run would be) written.
fn append_new(path: &Path, rows: &[(String, Row)], dry_run: bool) -> io::Result<Vec<bool>> {
    if dry_run {
        let mut known = match File::open(path) {
            Ok(file) => existing_ids(file)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => HashSet::new(),
            Err(error) => return Err(error),
        };
        return Ok(rows.iter().map(|(_, row)| admit(&mut known, row)).collect());
    }
    if let Some(dir) = path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    // One lock file per role/month/host, shared with every other writer.
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path.with_extension("lock"))?;
    lock_exclusive(&lock)?;
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    repair_partial_line(&mut file)?;
    let mut known = existing_ids(file.try_clone()?)?;
    let outcome: Vec<bool> = rows.iter().map(|(_, row)| admit(&mut known, row)).collect();
    let mut buffer = String::new();
    for ((_, row), fresh) in rows.iter().zip(&outcome) {
        if *fresh {
            buffer.push_str(&serde_json::to_string(row).map_err(io::Error::other)?);
            buffer.push('\n');
        }
    }
    if !buffer.is_empty() {
        file.write_all(buffer.as_bytes())?;
    }
    Ok(outcome)
}

fn lock_exclusive(file: &File) -> io::Result<()> {
    let start = Instant::now();
    loop {
        // SAFETY: `flock` on a valid open descriptor.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::WouldBlock || start.elapsed() > LOCK_WAIT {
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Drops a trailing partial line (a file whose last byte is not `\n`).
fn repair_partial_line(file: &mut File) -> io::Result<()> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    file.read_to_end(&mut bytes)?;
    if bytes.last().is_some_and(|byte| *byte != b'\n') {
        let keep = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        file.set_len(keep as u64)?;
    }
    Ok(())
}

/// Existing records, as `id` and `id\0text` entries.
fn existing_ids(mut file: File) -> io::Result<HashSet<String>> {
    let mut text = String::new();
    file.seek(SeekFrom::Start(0))?;
    file.read_to_string(&mut text)?;
    let mut known = HashSet::new();
    for row in text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
    {
        if let Some(id) = row["id"].as_str() {
            known.insert(id.to_string());
            if let Some(text) = row["text"].as_str() {
                known.insert(format!("{id}\0{text}"));
            }
        }
    }
    Ok(known)
}

/// Spec rule: skip when the id exists with identical text; a `final` with
/// different text is appended so it can supersede. Other classes keep the
/// first row for an id.
fn admit(known: &mut HashSet<String>, row: &Row) -> bool {
    let with_text = format!("{}\0{}", row.id, row.text);
    if row.cls == "final" {
        known.insert(row.id.clone());
        known.insert(with_text)
    } else {
        known.insert(with_text);
        known.insert(row.id.clone())
    }
}

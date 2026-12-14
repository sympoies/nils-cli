//! The append-only, fail-open writer (spec sections "Appending", "Fail open"
//! and "Redaction").

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::config::ArchiveConfig;
use crate::key::{sha256_hex, text_key};
use crate::lock::Lock;
use crate::read::parse_rows;
use crate::row::{Cls, Row, sanitize_role};
use crate::zstd;

const MAX_TEXT_BYTES: usize = 1_048_576;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The row was appended.
    Written,
    /// An equal record already exists; nothing was written.
    Duplicate,
    /// The archive could not be written; the row is in the spool.
    Spooled,
    /// The row's source switch is off; nothing was written, not even a spool row.
    Disabled,
    /// Neither the archive nor the spool could be written.
    Failed,
}

#[derive(Clone, Debug)]
pub struct Archive {
    pub config: ArchiveConfig,
}

enum Appended {
    Written,
    Duplicate,
}

impl Archive {
    pub fn new(config: ArchiveConfig) -> Self {
        Self { config }
    }

    /// Redact, then append `row`. Never fails the caller: a row that cannot be
    /// written goes to the spool, and the next call drains it.
    pub fn append(&self, mut row: Row) -> Outcome {
        if !self.config.enabled(&row) {
            return Outcome::Disabled;
        }
        prepare(&mut row);
        match self.append_prepared(&row) {
            Ok(appended) => {
                self.drain_spool();
                match appended {
                    Appended::Written => Outcome::Written,
                    Appended::Duplicate => Outcome::Duplicate,
                }
            }
            Err(_) => match self.spool(&row) {
                Ok(()) => Outcome::Spooled,
                Err(_) => Outcome::Failed,
            },
        }
    }

    /// Append every spooled row and delete its spool file. Returns the number
    /// of spool files cleared.
    pub fn drain_spool(&self) -> usize {
        let Ok(entries) = fs::read_dir(self.spool_dir()) else {
            return 0;
        };
        let mut drained = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(row) = fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<Row>(&text).ok())
            else {
                continue;
            };
            if self.append_prepared(&row).is_ok() && fs::remove_file(&path).is_ok() {
                drained += 1;
            }
        }
        drained
    }

    fn spool_dir(&self) -> PathBuf {
        let mut name = self.config.dir.as_os_str().to_owned();
        name.push(".spool");
        PathBuf::from(name)
    }

    fn spool(&self, row: &Row) -> io::Result<()> {
        let dir = self.spool_dir();
        private_dir(&dir)?;
        let name = format!("{}-{}.json", row.id, text_key(&row.text));
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(dir.join(name))?;
        file.write_all(row.to_line().as_bytes())
    }

    fn append_prepared(&self, row: &Row) -> io::Result<Appended> {
        let month = row
            .month()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "row ts has no month"))?;
        let role_dir = self.config.dir.join(&row.role);
        private_dir(&role_dir)?;
        let base = format!("{month}.{}", row.host);
        let _lock = Lock::acquire(&role_dir.join(format!("{base}.lock")))?;
        let closed = role_dir.join(format!("{base}.jsonl.zst"));
        if closed.exists() {
            return append_late_frame(&role_dir, &base, &closed, row);
        }
        append_jsonl(&role_dir.join(format!("{base}.jsonl")), row)
    }
}

/// Redact the text, cut it at the per-row cap and make the role path-safe.
fn prepare(row: &mut Row) {
    row.role = sanitize_role(&row.role);
    let scrubbed = nils_scrub::scrub_text(&row.text);
    if !scrubbed.matches.is_empty() {
        row.redactions += scrubbed.matches.len() as u32;
        row.text = scrubbed.redacted;
    }
    if row.text.len() > MAX_TEXT_BYTES {
        let mut end = MAX_TEXT_BYTES;
        while !row.text.is_char_boundary(end) {
            end -= 1;
        }
        row.text.truncate(end);
        row.truncated = Some(true);
    }
}

fn private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Whether `content` already holds the record `row` would add: the same id,
/// and for a `final` row the same text.
fn already_recorded(content: &[u8], row: &Row) -> bool {
    parse_rows(content).rows.iter().any(|existing| {
        existing.get("id").and_then(Value::as_str) == Some(row.id.as_str())
            && (row.cls != Cls::Final
                || existing.get("text").and_then(Value::as_str) == Some(row.text.as_str()))
    })
}

fn append_jsonl(path: &Path, row: &Row) -> io::Result<Appended> {
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    let mut content = Vec::new();
    file.read_to_end(&mut content)?;
    if content.last().is_some_and(|byte| *byte != b'\n') {
        let keep = content
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1);
        file.set_len(keep as u64)?;
        content.truncate(keep);
    }
    if already_recorded(&content, row) {
        return Ok(Appended::Duplicate);
    }
    let mut line = row.to_line();
    line.push('\n');
    file.write_all(line.as_bytes())?;
    Ok(Appended::Written)
}

/// A row for a month already compressed becomes one more zstd frame.
fn append_late_frame(
    role_dir: &Path,
    base: &str,
    closed: &Path,
    row: &Row,
) -> io::Result<Appended> {
    let existing = zstd::decompress(closed)?;
    if already_recorded(&existing, row) {
        return Ok(Appended::Duplicate);
    }
    let scratch = role_dir.join(format!("{base}.late.tmp"));
    let mut line = row.to_line();
    line.push('\n');
    fs::write(&scratch, line)?;
    let frame = zstd::compress_to_bytes(&scratch);
    let _ = fs::remove_file(&scratch);
    OpenOptions::new()
        .append(true)
        .open(closed)?
        .write_all(&frame?)?;
    Ok(Appended::Written)
}

/// SHA-256 of `bytes`, for the close verification.
pub(crate) fn digest(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

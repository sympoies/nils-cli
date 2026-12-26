//! Monthly close: compress finished months with zstd (spec section "Monthly
//! close").

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use jiff::civil::Date;

use crate::config::ArchiveConfig;
use crate::key::sha256_hex as digest;
use crate::lock::{LIVE_WAIT, Lock};
use crate::zstd;

const GRACE_SECONDS: i64 = 7 * 24 * 60 * 60;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct CloseReport {
    pub closed: Vec<PathBuf>,
}

/// Compress each of `host`'s months that ended at least 7 days before
/// `now_unix_seconds` into `<YYYY-MM>.<host>.jsonl.zst`, verify it, and only
/// then remove the original.
pub fn close_months(
    config: &ArchiveConfig,
    host: &str,
    now_unix_seconds: i64,
) -> io::Result<CloseReport> {
    let mut report = CloseReport::default();
    let suffix = format!(".{host}.jsonl");
    let roles = match fs::read_dir(&config.dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(report),
        roles => roles?,
    };
    for role in roles.flatten() {
        if !role.file_type()?.is_dir() {
            continue;
        }
        let mut months: Vec<String> = fs::read_dir(role.path())?
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let month = name.strip_suffix(&suffix)?;
                (month.len() == 7).then(|| month.to_string())
            })
            .collect();
        months.sort();
        for month in months {
            let Some(end) = month_end_seconds(&month) else {
                continue;
            };
            if now_unix_seconds < end + GRACE_SECONDS {
                continue;
            }
            if let Some(path) = close_one(&role.path(), &month, host)? {
                report.closed.push(path);
            }
        }
    }
    report.closed.sort();
    Ok(report)
}

fn month_end_seconds(month: &str) -> Option<i64> {
    if month.as_bytes().get(4) != Some(&b'-') {
        return None;
    }
    let year: i16 = month.get(..4)?.parse().ok()?;
    let number: i8 = month.get(5..)?.parse().ok()?;
    let start = Date::new(year, number, 1).ok()?;
    let next = start.checked_add(jiff::Span::new().months(1)).ok()?;
    let zoned = next.at(0, 0, 0, 0).in_tz("UTC").ok()?;
    Some(zoned.timestamp().as_second())
}

fn close_one(role_dir: &Path, month: &str, host: &str) -> io::Result<Option<PathBuf>> {
    let base = format!("{month}.{host}");
    let _lock = Lock::acquire(&role_dir.join(format!("{base}.lock")), LIVE_WAIT)?;
    let original = role_dir.join(format!("{base}.jsonl"));
    let closed = role_dir.join(format!("{base}.jsonl.zst"));
    if closed.exists() || !original.exists() {
        return Ok(None);
    }
    let mut content = fs::read(&original)?;
    if content.last().is_some_and(|byte| *byte != b'\n') {
        let keep = content
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1);
        content.truncate(keep);
        fs::OpenOptions::new()
            .write(true)
            .open(&original)?
            .set_len(keep as u64)?;
    }
    let partial = tempfile::NamedTempFile::new_in(role_dir)?;
    compress_and_verify(&original, partial.path(), &content)?;
    partial.persist_noclobber(&closed)?;
    fs::remove_file(&original)?;
    Ok(Some(closed))
}

pub(crate) fn compress_and_verify(
    original: &Path,
    partial: &Path,
    content: &[u8],
) -> io::Result<()> {
    zstd::compress_file(original, partial)?;
    zstd::test(partial)?;
    let round_trip = zstd::decompress(partial)?;
    let lines = |bytes: &[u8]| bytes.iter().filter(|byte| **byte == b'\n').count();
    if lines(&round_trip) != lines(content) || digest(&round_trip) != digest(content) {
        return Err(io::Error::other(
            "the compressed month does not match the original",
        ));
    }
    Ok(())
}

//! Removal of rows from the months of a host, and of one batch: the rows that
//! one import or reconcile run added.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

use serde_json::Value;

use crate::ArchiveConfig;
use crate::close::compress_and_verify;
use crate::lock::{IMPORT_WAIT, Lock};
use crate::row::validate;
use crate::zstd;

/// The removed rows in one month of one role.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Month {
    pub role: String,
    pub month: String,
    pub rows: usize,
}

#[derive(Debug, Default)]
pub struct Removal {
    pub months: Vec<Month>,
    /// The months that could not be read or replaced. They are unchanged.
    pub failures: Vec<String>,
}

/// Remove every row of `host` whose `batch` is exactly `batch`. Without
/// `execute` the rows are only counted.
pub fn remove(config: &ArchiveConfig, host: &str, batch: &str, execute: bool) -> Removal {
    match months(&config.dir, host) {
        Ok(months) => {
            let mut matches = |row: &Value| row["batch"] == batch;
            remove_rows(config, host, months, &mut matches, execute)
        }
        Err(error) => Removal {
            months: Vec::new(),
            failures: vec![format!("{}: {error}", config.dir.display())],
        },
    }
}

/// Remove the matching rows of `host` from `months`. Each month is replaced as a
/// whole, so a removal that stops leaves complete files, and the next one finds
/// the rest. `matches` gets only valid rows. With `execute` it runs under the lock
/// of the month.
pub(crate) fn remove_rows(
    config: &ArchiveConfig,
    host: &str,
    months: impl IntoIterator<Item = (String, String)>,
    matches: &mut dyn FnMut(&Value) -> bool,
    execute: bool,
) -> Removal {
    let mut removal = Removal::default();
    for (role, month) in months {
        let base = config.dir.join(&role).join(format!("{month}.{host}"));
        match remove_from(&base, matches, execute) {
            Ok(0) => {}
            Ok(rows) => removal.months.push(Month { role, month, rows }),
            Err(error) => removal.failures.push(format!("{role}/{month}: {error}")),
        }
    }
    removal
}

/// The role and month of each open or closed file of `host`, and of each lock. A
/// writer creates the lock before it checks the marks and creates the file.
pub(crate) fn months(dir: &Path, host: &str) -> io::Result<BTreeSet<(String, String)>> {
    let mut months = BTreeSet::new();
    let roles = match fs::read_dir(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(months),
        roles => roles?,
    };
    let suffixes = ["jsonl", "jsonl.zst", "lock"].map(|end| format!(".{host}.{end}"));
    for role in roles {
        let role = role?;
        if !role.file_type()?.is_dir() {
            continue;
        }
        for file in fs::read_dir(role.path())? {
            let (role, file) = (role.file_name(), file?.file_name());
            let (Some(role), Some(file)) = (role.to_str(), file.to_str()) else {
                continue;
            };
            let month = suffixes.iter().find_map(|suffix| file.strip_suffix(suffix));
            if let Some(month) = month.filter(|month| month.len() == 7) {
                months.insert((role.to_owned(), month.to_owned()));
            }
        }
    }
    Ok(months)
}

fn remove_from(
    base: &Path,
    matches: &mut dyn FnMut(&Value) -> bool,
    execute: bool,
) -> io::Result<usize> {
    let path = |suffix: &str| {
        let mut path = base.as_os_str().to_owned();
        path.push(suffix);
        std::path::PathBuf::from(path)
    };
    let _lock = match execute {
        true => Some(Lock::acquire(&path(".lock"), IMPORT_WAIT)?),
        false => None,
    };
    let mut removed = 0;
    for (path, closed) in [(path(".jsonl"), false), (path(".jsonl.zst"), true)] {
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => return Err(io::Error::other("expected a regular archive file")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        let content = match closed {
            true => zstd::decompress(&path)?,
            false => fs::read(&path)?,
        };
        let (kept, rows) = without(&content, matches);
        if execute && rows != 0 {
            replace(&path, &kept, closed)?;
        }
        // A close that stopped leaves the same rows in both files.
        removed = removed.max(rows);
    }
    Ok(removed)
}

/// The value of `line` if it is a valid row.
pub(crate) fn row(line: &[u8]) -> Option<Value> {
    let row = serde_json::from_slice(line).ok()?;
    validate(&row).is_ok().then_some(row)
}

/// Every other line keeps its bytes, also one that is not a row.
fn without(content: &[u8], matches: &mut dyn FnMut(&Value) -> bool) -> (Vec<u8>, usize) {
    let mut kept = Vec::with_capacity(content.len());
    let mut rows = 0;
    for line in content.split_inclusive(|byte| *byte == b'\n') {
        match row(line) {
            Some(row) if matches(&row) => rows += 1,
            _ => kept.extend_from_slice(line),
        }
    }
    (kept, rows)
}

fn replace(path: &Path, content: &[u8], closed: bool) -> io::Result<()> {
    let dir = path
        .parent()
        .expect("a month is in the directory of a role");
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(content)?;
    if closed {
        let compressed = tempfile::NamedTempFile::new_in(dir)?;
        compress_and_verify(file.path(), compressed.path(), content)?;
        file = compressed;
    }
    // `zstd` can write to a new file at the same path, so open it again.
    File::open(file.path())?.sync_all()?;
    file.persist(path)?;
    File::open(dir)?.sync_all()
}

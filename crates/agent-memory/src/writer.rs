//! The open and compressed files share one lock and one admission rule.
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::lock::{IMPORT_WAIT, LIVE_WAIT, Lock};
use crate::removed::refused;
use crate::{ArchiveConfig, Cls, Row, zstd};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Written,
    Duplicate,
    Spooled,
    Disabled,
    Failed,
}

/// Rows of the spool after a complete drain.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Drained {
    pub drained: usize,
    /// Rows that were not stored, or that changed meanwhile.
    pub kept: usize,
}

pub struct Archive {
    pub config: ArchiveConfig,
}

impl Archive {
    pub fn new(config: ArchiveConfig) -> Self {
        Self { config }
    }

    pub fn append(&self, row: Row) -> Outcome {
        self.append_turn(vec![row], || {})[0]
    }

    /// A notification can include several prompts and an answer. Share one
    /// lock wait per destination so every row can spool before the hook exits.
    /// `saved` runs after the rows are in the spool and before a month is read.
    pub fn append_turn(&self, mut rows: Vec<Row>, saved: impl FnOnce()) -> Vec<Outcome> {
        let mut outcomes = Vec::with_capacity(rows.len());
        let mut indices = Vec::with_capacity(rows.len());
        let mut admission = None;
        rows.retain_mut(|row| {
            if !self.config.enabled(row) {
                outcomes.push(Outcome::Disabled);
                return false;
            }
            if !row.valid_target() {
                outcomes.push(Outcome::Failed);
                return false;
            }
            // Keep the text of a removed row out of the spool as well. The
            // month has its own check, under its lock.
            admission
                .get_or_insert_with(|| Lock::shared(admission_file(&self.config.dir)?, LIVE_WAIT));
            if refused(&self.config.dir, std::slice::from_ref(row)).is_ok_and(|row| row[0]) {
                outcomes.push(Outcome::Disabled);
                return false;
            }
            row.prepare();
            indices.push(outcomes.len());
            outcomes.push(Outcome::Failed);
            true
        });
        // A live helper may exit at its deadline while the month is still
        // being scanned. Save the redacted receipts first.
        let receipts = match admission {
            Some(Ok(_held)) => self.spool(&mut rows),
            _ => vec![None; rows.len()],
        };
        let mut pending = indices.into_iter().zip(receipts);
        saved();
        let mut stored = Vec::new();
        let mut appended = false;
        for group in
            rows.chunk_by(|a, b| a.role == b.role && a.host == b.host && a.ts[..7] == b.ts[..7])
        {
            let result = append_batch(&self.config.dir, group, false, LIVE_WAIT);
            for ((i, row), (index, receipt)) in group.iter().enumerate().zip(&mut pending) {
                outcomes[index] = match &result {
                    Ok(written) => {
                        appended = true;
                        // A removal needs the receipt of a removed row.
                        let receipt = receipt.filter(|_| written[i] != Outcome::Disabled);
                        stored.extend(receipt.map(|receipt| (row.id.as_str(), receipt)));
                        written[i]
                    }
                    Err(_) if receipt.is_some() => Outcome::Spooled,
                    Err(_) => Outcome::Failed,
                };
            }
        }
        if appended {
            let stored = stored.iter().map(|(id, receipt)| (*id, &receipt[..]));
            self.remove_receipts(stored, LIVE_WAIT);
            self.drain_spool();
        }
        outcomes
    }

    fn spool_dir(&self) -> PathBuf {
        spool_dir(&self.config.dir)
    }

    /// The receipt of each row, or `None` for a row that was not saved.
    fn spool(&self, rows: &mut [Row]) -> Vec<Option<Vec<u8>>> {
        if rows.is_empty() {
            return Vec::new();
        }
        let dir = self.spool_dir();
        // The rows share one lock wait. A wait for each of them could use up
        // the caller's deadline.
        let mut lock = None;
        let ready = private_dir(&dir).is_ok();
        rows.iter_mut()
            .map(|row| {
                ready.then_some(())?;
                self.save_receipt(&dir, row, &mut lock).ok()
            })
            .collect()
    }

    fn save_receipt(
        &self,
        dir: &Path,
        row: &mut Row,
        lock: &mut Option<io::Result<Lock>>,
    ) -> io::Result<Vec<u8>> {
        let path = dir.join(format!("{}.json", row.id));
        let receipt = serde_json::to_vec(row)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&receipt)?;
        // A new id needs no lock, so other writers cannot delay it.
        let Some(tmp) = persist_new(tmp, &path)? else {
            return Ok(receipt);
        };
        // Serialize replacement and removal without leaving lock files among
        // the spool rows. Preserve the winner when the same id fails twice.
        if let Err(error) = lock.get_or_insert_with(|| spool_lock(dir, LIVE_WAIT)) {
            return Err(error.kind().into());
        }
        // The holder may have removed the row, and then the path is open to a
        // writer without the lock. Replace only a row that was compared here.
        let Some(tmp) = persist_new(tmp, &path)? else {
            return Ok(receipt);
        };
        let previous = fs::read(&path)?;
        if let Ok(old) = serde_json::from_slice::<Row>(&previous)
            && old.id == row.id
            && self.stores(&old)
            && self.config.enabled(&old)
            && (!row.attributed() || old.attributed())
            && (row.cls != Cls::Final
                || row.text.is_empty()
                || (!old.text.is_empty() && old.ts >= row.ts))
        {
            *row = old;
            return Ok(previous);
        }
        tmp.persist(path)?;
        Ok(receipt)
    }

    /// Remove the receipts of stored rows, and count them. A concurrent writer
    /// can replace the same id with a later final answer, which stays.
    fn remove_receipts<'a>(
        &self,
        receipts: impl Iterator<Item = (&'a str, &'a [u8])>,
        wait: Duration,
    ) -> usize {
        let dir = self.spool_dir();
        let Ok(_lock) = spool_lock(&dir, wait) else {
            return 0;
        };
        receipts
            .filter(|(id, receipt)| {
                let path = dir.join(format!("{id}.json"));
                fs::read(&path).is_ok_and(|current| current == *receipt)
                    && fs::remove_file(path).is_ok()
            })
            .count()
    }

    /// Give the next hook a bounded recovery budget, even after a long outage.
    pub fn drain_spool(&self) -> usize {
        let Ok(entries) = fs::read_dir(self.spool_dir()) else {
            return 0;
        };
        let started = std::time::Instant::now();
        let mut drained = 0;
        for entry in entries.flatten() {
            if started.elapsed() >= Duration::from_millis(50) {
                break;
            }
            let path = entry.path();
            if !path.extension().is_some_and(|e| e == "json")
                || !entry.file_type().is_ok_and(|t| t.is_file())
            {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else { continue };
            let Ok(row) = serde_json::from_slice::<Row>(&bytes) else {
                continue;
            };
            if !self.config.enabled(&row)
                || !self.stores(&row)
                || path.file_stem() != Some(row.id.as_ref())
            {
                continue;
            }
            let row_alone = std::slice::from_ref(&row);
            if append_batch(&self.config.dir, row_alone, false, LIVE_WAIT)
                .is_ok_and(|written| written[0] != Outcome::Disabled)
            {
                let receipt = (row.id.as_str(), &bytes[..]);
                drained += self.remove_receipts([receipt].into_iter(), LIVE_WAIT);
            }
        }
        drained
    }

    /// Store every spooled row, without the limits of a hook: one lock, scan
    /// and append for each month. A row that is replaced meanwhile stays in
    /// the spool, and so does one that cannot be read or stored. A removed row
    /// stays too: it can be all that a stopped removal has to continue.
    pub fn drain_whole_spool(&self, failures: &mut Vec<String>) -> Drained {
        let dir = self.spool_dir();
        let paths = match fs::read_dir(&dir).and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<io::Result<Vec<_>>>()
        }) {
            Ok(paths) => paths,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Drained::default(),
            Err(error) => {
                failures.push(format!("{}: {error}", dir.display()));
                return Drained::default();
            }
        };
        let mut months: BTreeMap<_, (Vec<Row>, Vec<Vec<u8>>)> = BTreeMap::new();
        let mut found = 0;
        for path in paths {
            if !path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                continue;
            }
            found += 1;
            let row = fs::read(&path).and_then(|bytes| {
                let row: Row = serde_json::from_slice(&bytes)?;
                if self.stores(&row) && path.file_stem() == Some(row.id.as_ref()) {
                    Ok((row, bytes))
                } else {
                    Err(io::Error::other("not a row of this archive"))
                }
            });
            match row {
                Ok((row, _)) if !self.config.enabled(&row) => {}
                Ok((row, bytes)) => {
                    let month = (row.role.clone(), row.ts[..7].to_owned(), row.host.clone());
                    let (rows, receipts) = months.entry(month).or_default();
                    rows.push(row);
                    receipts.push(bytes);
                }
                // Another writer can store the row first.
                Err(error) if error.kind() == io::ErrorKind::NotFound => found -= 1,
                Err(error) => failures.push(format!("{}: {error}", path.display())),
            }
        }
        let mut drained = 0;
        for ((role, month, _), (rows, receipts)) in months {
            match append_batch(&self.config.dir, &rows, false, IMPORT_WAIT) {
                Ok(written) => {
                    let ids = rows.iter().map(|row| row.id.as_str());
                    let receipts = ids.zip(receipts.iter().map(Vec::as_slice));
                    let stored = receipts.zip(written);
                    let stored = stored.filter(|(_, written)| *written != Outcome::Disabled);
                    let stored = stored.map(|(receipt, _)| receipt);
                    drained += self.remove_receipts(stored, IMPORT_WAIT);
                }
                Err(error) => failures.push(format!("{role}/{month}: {error}")),
            }
        }
        Drained {
            drained,
            kept: found - drained,
        }
    }

    /// A spooled row names its own target file, so check it like new input.
    fn stores(&self, row: &Row) -> bool {
        row.valid_target() && row.role == crate::row::sanitize_role(&row.role)
    }
}

/// Returns the file when `path` is already taken.
fn persist_new(
    tmp: tempfile::NamedTempFile,
    path: &Path,
) -> io::Result<Option<tempfile::NamedTempFile>> {
    match tmp.persist_noclobber(path) {
        Ok(_) => Ok(None),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(Some(error.file)),
        Err(error) => Err(error.error),
    }
}

pub(crate) fn spool_dir(archive: &Path) -> PathBuf {
    let mut path = archive.as_os_str().to_owned();
    path.push(".spool");
    path.into()
}

/// The archive directory. A writer holds a shared lock on it from the check of
/// the marks until its receipts are saved. A removal takes the exclusive lock
/// once after it has marked. So it finds each receipt that was saved without a
/// look at its marks.
pub(crate) fn admission_file(archive: &Path) -> io::Result<File> {
    match File::open(archive) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            private_dir(archive)?;
            File::open(archive)
        }
        file => file,
    }
}

/// Shared by everything that replaces or removes a spooled row.
pub(crate) fn spool_lock(dir: &Path, wait: Duration) -> io::Result<Lock> {
    #[cfg(test)]
    tests::SPOOL_WAITS.set(tests::SPOOL_WAITS.get() + 1);
    Lock::on(File::open(dir)?, wait)
}

pub(crate) fn private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Every caller supplies a single prepared role/month/host group. Dry runs
/// consult the same records without creating directories, locks or files. A
/// removed row is `Disabled`.
pub(crate) fn append_batch(
    root: &Path,
    rows: &[Row],
    dry: bool,
    wait: Duration,
) -> io::Result<Vec<Outcome>> {
    let row = &rows[0];
    let dir = root.join(&row.role);
    let base = dir.join(format!("{}.{}", &row.ts[..7], row.host));
    let path = |suffix: &str| {
        let mut name = base.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    let _lock = if dry {
        None
    } else {
        private_dir(&dir)?;
        Some(Lock::acquire(&path(".lock"), wait)?)
    };
    let refused = refused(root, rows)?;
    if refused.iter().all(|refused| *refused) {
        return Ok(vec![Outcome::Disabled; rows.len()]);
    }
    let closed = path(".jsonl.zst");
    let compressed = closed.try_exists()?;
    let mut known = Known::default();
    let mut target = None;
    if compressed {
        existing(&zstd::decompress(&closed)?[..], rows, &mut known)?;
        if !dry {
            target = Some(OpenOptions::new().append(true).open(closed)?);
        }
    } else {
        let plain = path(".jsonl");
        if !dry || plain.try_exists()? {
            let file = OpenOptions::new()
                .read(true)
                .create(!dry)
                .append(!dry)
                .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
                .mode(0o600)
                .open(plain)?;
            if !file.metadata()?.is_file() {
                return Err(io::Error::other("expected a regular archive file"));
            }
            if !dry {
                repair_tail(&file)?;
            }
            existing(BufReader::new(&file), rows, &mut known)?;
            target = Some(file);
        }
    }
    let mut outcome = Vec::with_capacity(rows.len());
    for (row, refused) in rows.iter().zip(refused) {
        if refused {
            outcome.push(Outcome::Disabled);
            continue;
        }
        let fresh = known.add(row);
        if fresh && !dry {
            let mut line = serde_json::to_vec(row)?;
            line.push(b'\n');
            if compressed {
                let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
                tmp.write_all(&line)?;
                line = zstd::compress_to_bytes(tmp.path())?;
            }
            let file = target.as_mut().expect("non-dry append has an open file");
            let len = file.metadata()?.len();
            if file.write(&line)? != line.len() {
                file.set_len(len)?;
                return Err(io::Error::other("short archive write"));
            }
        }
        outcome.push(match fresh {
            true => Outcome::Written,
            false => Outcome::Duplicate,
        });
    }
    Ok(outcome)
}

fn repair_tail(file: &File) -> io::Result<()> {
    let mut end = file.metadata()?.len();
    let mut buf = [0; 8192];
    while end > 0 {
        let start = end.saturating_sub(buf.len() as u64);
        let bytes = &mut buf[..(end - start) as usize];
        file.read_exact_at(bytes, start)?;
        if let Some(i) = bytes.iter().rposition(|b| *b == b'\n') {
            let keep = start + i as u64 + 1;
            if keep != file.metadata()?.len() {
                file.set_len(keep)?;
            }
            return Ok(());
        }
        end = start;
    }
    file.set_len(0)
}

/// What a month holds for each id.
#[derive(Default)]
struct Known(HashSet<(String, Seen)>);

#[derive(PartialEq, Eq, Hash)]
enum Seen {
    Row,
    Attributed,
    /// A `final` row with text from a turn that ended.
    Answer,
    Text(String),
    Incomplete(String),
}

impl Known {
    fn note(&mut self, id: &str, text: &str, incomplete: bool) -> bool {
        if incomplete {
            return self.insert(id, Seen::Incomplete(text.into()));
        }
        if !text.is_empty() {
            self.insert(id, Seen::Answer);
        }
        self.insert(id, Seen::Text(text.into()))
    }

    fn insert(&mut self, id: &str, seen: Seen) -> bool {
        self.0.insert((id.into(), seen))
    }

    /// Whether `row` adds something. A `final` row with other text can
    /// supersede, and an incomplete one is of no use beside an answer.
    fn add(&mut self, row: &Row) -> bool {
        let incomplete = row.incomplete == Some(true);
        if row.attributed() {
            self.insert(&row.id, Seen::Row);
            self.insert(&row.id, Seen::Attributed)
        } else if row.cls != Cls::Final {
            self.insert(&row.id, Seen::Row)
        } else if incomplete && self.0.contains(&(row.id.clone(), Seen::Answer)) {
            false
        } else {
            self.note(&row.id, &row.text, incomplete)
        }
    }
}

fn existing(mut input: impl BufRead, rows: &[Row], known: &mut Known) -> io::Result<()> {
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line)? != 0 {
        // For a live turn, parse only lines containing a candidate id.
        // A bulk append must not scan for every id on every line.
        if line.ends_with(b"\n")
            && (rows.len() > 8 || {
                let raw = String::from_utf8_lossy(&line);
                rows.iter().any(|row| raw.contains(&row.id))
            })
            && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&line)
            && let Some(id) = value["id"].as_str()
        {
            known.insert(id, Seen::Row);
            if crate::read::attributed(&value) {
                known.insert(id, Seen::Attributed);
            }
            if let Some(text) = value["text"].as_str() {
                known.note(id, text, value["incomplete"] == true);
            }
        }
        line.clear();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionContext, capture};
    use pretty_assertions::assert_eq;
    use serde_json::json;

    thread_local! {
        pub(super) static SPOOL_WAITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn the_rows_of_one_turn_share_one_wait_for_a_held_spool() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = ArchiveConfig::with_dir(tmp.path().join("archive"));
        config.roles.push("role-a".into());
        let archive = Archive::new(config);
        let ctx = SessionContext {
            host: "example".into(),
            session_id: "session".into(),
            role: Some("role-a".into()),
            ..Default::default()
        };
        let inputs: Vec<_> = (0..20).map(|i| format!("input {i}")).collect();
        let turn = |id: &str| {
            let payload = json!({"type":"agent-turn-complete","thread-id":"thread","turn-id":id,
                "input-messages":inputs});
            capture::codex_notify(&ctx, &payload, 0)
        };
        fs::create_dir(archive.spool_dir()).unwrap();
        let lock = File::open(archive.spool_dir()).unwrap();
        lock.lock().unwrap();

        // Saving new IDs needs no lock. Afterwards cleanup waits once for all
        // receipts, and one failed attempt uses up the drain budget.
        let outcomes = archive.append_turn(turn("new"), || assert_eq!(SPOOL_WAITS.get(), 0));
        assert_eq!(outcomes, vec![Outcome::Written; 20]);
        let waits = SPOOL_WAITS.replace(0);
        assert!(waits <= 2, "{waits} waits after the month write");

        // Replay IDs that are already spooled to force contention, and count
        // the waits before receipt cleanup and draining begin.
        let mut rows = turn("replayed");
        assert_eq!(archive.spool(&mut rows).iter().flatten().count(), 20);
        assert_eq!(SPOOL_WAITS.get(), 0);
        let outcomes = archive.append_turn(rows, || assert_eq!(SPOOL_WAITS.get(), 1));
        assert_eq!(outcomes, vec![Outcome::Written; 20]);
    }
}

//! The open and compressed files share one lock and one admission rule.
use std::collections::HashSet;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::lock::{LIVE_WAIT, Lock};
use crate::{ArchiveConfig, Cls, Row, zstd};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Written,
    Duplicate,
    Spooled,
    Disabled,
    Failed,
}

pub struct Archive {
    pub config: ArchiveConfig,
}

impl Archive {
    pub fn new(config: ArchiveConfig) -> Self {
        Self { config }
    }

    pub fn append(&self, row: Row) -> Outcome {
        self.append_turn(vec![row])[0]
    }

    /// A notification can include several prompts and an answer. Share one
    /// lock wait per destination so every row can spool before the hook exits.
    pub fn append_turn(&self, mut rows: Vec<Row>) -> Vec<Outcome> {
        let mut outcomes = Vec::with_capacity(rows.len());
        let mut pending = Vec::new();
        rows.retain_mut(|row| {
            if !self.config.enabled(row) {
                outcomes.push(Outcome::Disabled);
                return false;
            }
            if !row.valid_target() {
                outcomes.push(Outcome::Failed);
                return false;
            }
            row.prepare();
            // A live helper may exit at its deadline while the month is
            // still being scanned. Make the redacted receipt durable first.
            pending.push((outcomes.len(), self.spool(row).ok()));
            outcomes.push(Outcome::Failed);
            true
        });
        let mut indices = pending.into_iter();
        let mut appended = false;
        for group in
            rows.chunk_by(|a, b| a.role == b.role && a.host == b.host && a.ts[..7] == b.ts[..7])
        {
            let result = append_batch(&self.config.dir, group, false, LIVE_WAIT);
            for ((i, row), (index, receipt)) in group.iter().enumerate().zip(&mut indices) {
                outcomes[index] = match &result {
                    Ok(written) => {
                        appended = true;
                        if let Some(receipt) = receipt {
                            self.remove_receipt(&row.id, &receipt);
                        }
                        if written[i] {
                            Outcome::Written
                        } else {
                            Outcome::Duplicate
                        }
                    }
                    Err(_) if receipt.is_some() => Outcome::Spooled,
                    Err(_) => Outcome::Failed,
                };
            }
        }
        if appended {
            self.drain_spool();
        }
        outcomes
    }

    fn spool_dir(&self) -> PathBuf {
        let mut path = self.config.dir.as_os_str().to_owned();
        path.push(".spool");
        path.into()
    }

    fn spool(&self, row: &mut Row) -> io::Result<Vec<u8>> {
        let dir = self.spool_dir();
        private_dir(&dir)?;
        // Serialize replacement and removal without leaving lock files among
        // the spool rows. Preserve the winner when the same id fails twice.
        let _lock = Lock::on(File::open(&dir)?, LIVE_WAIT)?;
        let path = dir.join(format!("{}.json", row.id));
        if let Ok(previous) = fs::read(&path)
            && let Ok(old) = serde_json::from_slice::<Row>(&previous)
            && old.id == row.id
            && old.valid_target()
            && old.role == crate::row::sanitize_role(&old.role)
            && self.config.enabled(&old)
            && (row.cls != Cls::Final
                || row.text.is_empty()
                || (!old.text.is_empty() && old.ts >= row.ts))
        {
            *row = old;
            return Ok(previous);
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        let receipt = serde_json::to_vec(row)?;
        tmp.write_all(&receipt)?;
        tmp.persist(path)?;
        Ok(receipt)
    }

    // A concurrent writer can replace the same id with a later final answer.
    fn remove_receipt(&self, id: &str, receipt: &[u8]) -> bool {
        let dir = self.spool_dir();
        let path = dir.join(format!("{id}.json"));
        let Ok(_lock) = File::open(dir).and_then(|dir| Lock::on(dir, LIVE_WAIT)) else {
            return false;
        };
        fs::read(&path).is_ok_and(|current| current == receipt) && fs::remove_file(path).is_ok()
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
                || !row.valid_target()
                || row.role != crate::row::sanitize_role(&row.role)
                || path.file_stem() != Some(row.id.as_ref())
            {
                continue;
            }
            if append_batch(
                &self.config.dir,
                std::slice::from_ref(&row),
                false,
                LIVE_WAIT,
            )
            .is_ok()
                && self.remove_receipt(&row.id, &bytes)
            {
                drained += 1;
            }
        }
        drained
    }
}

fn private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Every caller supplies a single prepared role/month/host group. Dry runs
/// consult the same records without creating directories, locks or files.
pub(crate) fn append_batch(
    root: &Path,
    rows: &[Row],
    dry: bool,
    wait: Duration,
) -> io::Result<Vec<bool>> {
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
    let closed = path(".jsonl.zst");
    let compressed = closed.try_exists()?;
    let mut known = HashSet::new();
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
    for row in rows {
        let fresh = known.insert((
            row.id.clone(),
            (row.cls == Cls::Final).then(|| row.text.clone()),
        ));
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
        outcome.push(fresh);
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

type Known = HashSet<(String, Option<String>)>;

fn existing(mut input: impl BufRead, rows: &[Row], known: &mut Known) -> io::Result<()> {
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line)? != 0 {
        // For a live turn, parse only lines containing a candidate id.
        // A bulk import must not scan for every imported id on every line.
        if line.ends_with(b"\n")
            && (rows[0].capture == "import" || {
                let raw = String::from_utf8_lossy(&line);
                rows.iter().any(|row| raw.contains(&row.id))
            })
            && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&line)
            && let Some(id) = value["id"].as_str()
        {
            known.insert((id.to_owned(), None));
            if let Some(text) = value["text"].as_str() {
                known.insert((id.to_owned(), Some(text.to_owned())));
            }
        }
        line.clear();
    }
    Ok(())
}

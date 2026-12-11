//! A bounded probe of the same selected transcript as the history messages GET.
use super::*;
use std::io;
use std::os::unix::fs::FileExt;

const SAMPLE_BYTES: u64 = 64 * 1024;
const ANCHOR_BYTES: u64 = 256;
const RETRY_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) enum WatchError {
    History(HistoryError),
    Unsupported,
}

impl HistoryCatalog {
    pub(crate) fn watch_changes(&self, id: &str) -> Result<ChangeWatch, WatchError> {
        if !is_stable_history_id(id) {
            return Err(WatchError::History(HistoryError::NotFound));
        }
        let mut session = self.change_session(id, false)?;
        if !session.catalog_stamp.digest.is_empty()
            && incremental_catalog_generation_changed(std::slice::from_ref(&session))
        {
            // A rotation while the client was disconnected can predate this
            // watch but still be newer than the catalog used by messages GET.
            session = self.change_session(id, true)?;
        }
        ChangeWatch::open(self, &session)
    }

    fn change_session(&self, id: &str, refresh: bool) -> Result<HistorySession, WatchError> {
        if let Some(session) = self.direct_session(id) {
            return Ok(session);
        }
        if refresh {
            self.cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .refreshed_at = None;
        }
        self.snapshot()
            .sessions
            .iter()
            .find(|session| session.id == id)
            .cloned()
            .ok_or(WatchError::History(HistoryError::NotFound))
    }
}

pub(crate) struct ChangeWatch {
    path: PathBuf,
    root: PathBuf,
    configured_root: PathBuf,
    directories: Vec<FileStamp>,
    probe: FileProbe,
    retry_after: Option<Instant>,
}

impl ChangeWatch {
    fn open(catalog: &HistoryCatalog, session: &HistorySession) -> Result<Self, WatchError> {
        if !matches!(session.provider.as_str(), "claude" | "codex") {
            return Err(WatchError::Unsupported);
        }
        let source = catalog
            .sources
            .iter()
            .find(|source| {
                source.provider == session.provider
                    && source.agent_profile == session.agent_profile
                    && session.transcript_path.starts_with(&source.root)
            })
            .ok_or(WatchError::History(HistoryError::NotFound))?;
        let relative = session
            .transcript_path
            .strip_prefix(&source.root)
            .expect("matched source root");
        let root = fs::canonicalize(&source.root).map_err(read_failed)?;
        let path = root.join(relative);
        let directories = directory_stamps(&path, &root, &source.root).map_err(read_failed)?;
        let probe = FileProbe::open(&path).map_err(read_failed)?;
        Ok(Self {
            path,
            root,
            configured_root: source.root.clone(),
            directories,
            probe,
            retry_after: None,
        })
    }

    pub(crate) fn sample(&mut self, catalog: &HistoryCatalog, id: &str) -> bool {
        let directories = directory_stamps(&self.path, &self.root, &self.configured_root);
        if directories.as_ref().ok() != Some(&self.directories) {
            if self.retry_after.is_some_and(|at| Instant::now() < at) {
                return false;
            }
            let replacement = catalog
                .change_session(id, true)
                .and_then(|session| Self::open(catalog, &session));
            let Ok(replacement) = replacement else {
                // A rotation can leave a gap between the old and new paths.
                // Retry discovery without rescanning the catalog on every tick.
                self.retry_after = Some(Instant::now() + RETRY_INTERVAL);
                return false;
            };
            if self.path != replacement.path
                || !self.probe.stamp.same_file(&replacement.probe.stamp)
            {
                *self = replacement;
                return true;
            }
            self.directories = replacement.directories;
            self.retry_after = None;
        }
        // A concurrent truncate or rename can invalidate an in-flight read.
        // The probe commits its offsets only after reading the sample.
        self.probe.sample(&self.path).unwrap_or(false)
    }
}

fn read_failed(_: io::Error) -> WatchError {
    WatchError::History(HistoryError::Io)
}

fn directory_stamps(
    path: &Path,
    root: &Path,
    configured_root: &Path,
) -> io::Result<Vec<FileStamp>> {
    let mut stamps = Vec::new();
    for directory in path
        .ancestors()
        .skip(1)
        .take_while(|directory| directory.starts_with(root))
    {
        let metadata = fs::symlink_metadata(directory)?;
        if !metadata.is_dir() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        stamps.push(FileStamp::of(&metadata));
    }
    if configured_root != root {
        stamps.push(FileStamp::of(&fs::metadata(configured_root)?));
    }
    Ok(stamps)
}

#[derive(PartialEq, Eq)]
struct FileStamp {
    device: u64,
    inode: u64,
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl FileStamp {
    fn of(metadata: &fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            len: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }

    fn same_file(&self, other: &Self) -> bool {
        self.device == other.device && self.inode == other.inode
    }
}

struct FileProbe {
    stamp: FileStamp,
    scanned: u64,
    anchor: [u8; 32],
}

impl FileProbe {
    fn open(path: &Path) -> io::Result<Self> {
        let (file, stamp) = open_transcript(path)?;
        let scanned = stamp.len;
        let anchor = read_anchor(&file, scanned)?;
        Ok(Self {
            stamp,
            scanned,
            anchor,
        })
    }

    fn sample(&mut self, path: &Path) -> io::Result<bool> {
        let (file, stamp) = open_transcript(path)?;
        if stamp == self.stamp && self.scanned == stamp.len {
            return Ok(false);
        }
        // A replacement must go through catalog rebinding before a signal
        // can be attributed to this identity.
        if !stamp.same_file(&self.stamp) {
            return Ok(false);
        }
        let rewritten = stamp.len < self.stamp.len
            || (stamp.len == self.stamp.len && stamp != self.stamp)
            || read_anchor(&file, self.scanned)? != self.anchor;
        let (scanned, changed) = if rewritten {
            (stamp.len, true)
        } else {
            scan_append(&file, self.scanned, stamp.len)?
        };
        let anchor = read_anchor(&file, scanned)?;
        *self = Self {
            stamp,
            scanned,
            anchor,
        };
        Ok(changed)
    }
}

fn open_transcript(path: &Path) -> io::Result<(fs::File, FileStamp)> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((file, FileStamp::of(&metadata)))
}

fn read_anchor(file: &fs::File, offset: u64) -> io::Result<[u8; 32]> {
    let start = offset.saturating_sub(ANCHOR_BYTES);
    let mut bytes = [0; ANCHOR_BYTES as usize];
    let anchor = &mut bytes[..(offset - start) as usize];
    file.read_exact_at(anchor, start)?;
    Ok(Sha256::digest(anchor).into())
}

fn scan_append(file: &fs::File, start: u64, end: u64) -> io::Result<(u64, bool)> {
    let mut bytes = vec![0; (end - start).min(SAMPLE_BYTES) as usize];
    if end - start > SAMPLE_BYTES {
        // A burst of complete rows can coalesce immediately. If its tail is
        // partial, advance the forward scan so earlier complete rows still
        // get a signal without a transcript-sized read.
        file.read_exact_at(&mut bytes, end - SAMPLE_BYTES)?;
        if bytes.contains(&b'\n') {
            return Ok((end, true));
        }
    }
    file.read_exact_at(&mut bytes, start)?;
    Ok((start + bytes.len() as u64, bytes.contains(&b'\n')))
}

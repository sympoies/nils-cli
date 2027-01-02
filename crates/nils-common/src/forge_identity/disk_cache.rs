//! Owner-only, cross-process store for short-lived identity cache entries.
//!
//! Entries live in `<state>/forge-cli/cache/`. The directory is created `0700`
//! and each entry `0600`; a directory or entry that is not a plain owner-only
//! file of the current user, is oversized, malformed, expired or dated in the
//! future is a miss. Writers serialise on an advisory lock and publish an entry
//! by renaming a complete temporary file, so a reader never sees a partial
//! entry. The cache is best effort: every failure is a miss, never an error.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

const DIR_NAME: &str = "cache";
const MAX_ENTRY_BYTES: u64 = 4096;
const WRITE_LOCK_TIMEOUT: Duration = Duration::from_secs(1);
/// Entries older than this are removed whenever a writer holds the lock.
const PRUNE_AFTER: Duration = Duration::from_secs(60 * 60);

#[derive(Serialize, Deserialize)]
struct Envelope<T> {
    stored_at: i64,
    value: T,
}

pub(super) struct Store {
    pub(super) dir: PathBuf,
}

/// An advisory lock that is released when dropped.
pub(super) struct Lock(#[allow(dead_code)] File);

pub(super) fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

fn open_private(path: &Path, create_new: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    if create_new {
        options.create_new(true);
    } else {
        options.create(true).truncate(false);
    }
    options.open(path)
}

impl Store {
    /// The cache directory, created when `create` is set. `None` when it is
    /// absent, or is not a `0700` directory owned by the current user.
    pub(super) fn open(create: bool) -> Option<Self> {
        Self::open_dir(DIR_NAME, create)
    }

    pub(super) fn open_dir(name: &str, create: bool) -> Option<Self> {
        let parent = super::state_home()?.join("forge-cli");
        let dir = parent.join(name);
        if create {
            fs::create_dir_all(&parent).ok()?;
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return None,
                _ => {}
            }
        }
        let metadata = fs::symlink_metadata(&dir).ok()?;
        (metadata.is_dir() && metadata.uid() == euid() && metadata.mode() & 0o777 == 0o700)
            .then_some(Self { dir })
    }

    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.json"))
    }

    pub(super) fn read<T: DeserializeOwned>(&self, name: &str, ttl: Duration) -> Option<T> {
        self.read_at(name, ttl, now())
    }

    fn read_at<T: DeserializeOwned>(&self, name: &str, ttl: Duration, now: i64) -> Option<T> {
        let bytes = self.read_private(name, MAX_ENTRY_BYTES)?;
        let entry: Envelope<T> = serde_json::from_slice(&bytes).ok()?;
        let age = now.checked_sub(entry.stored_at)?;
        (0..ttl.as_secs() as i64)
            .contains(&age)
            .then_some(entry.value)
    }

    pub(super) fn read_private(&self, name: &str, limit: u64) -> Option<Vec<u8>> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path(name))
            .ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file()
            || metadata.uid() != euid()
            || metadata.mode() & 0o777 != 0o600
            || metadata.len() > limit
        {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 <= limit).then_some(bytes)
    }

    pub(super) fn write<T: Serialize>(&self, name: &str, value: &T) {
        let _ = self.write_at(name, value, now());
    }

    fn write_at<T: Serialize>(&self, name: &str, value: &T, now: i64) -> io::Result<()> {
        let bytes = serde_json::to_vec(&Envelope {
            stored_at: now,
            value,
        })
        .map_err(io::Error::other)?;
        let _lock = self.lock("cache", WRITE_LOCK_TIMEOUT)?;
        let published = self.publish(name, &bytes);
        self.prune();
        published
    }

    pub(super) fn publish(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let temporary = self.dir.join(format!("{name}.{}.tmp", std::process::id()));
        let _ = fs::remove_file(&temporary);
        let published = open_private(&temporary, true)
            .and_then(|mut file| file.write_all(bytes))
            .and_then(|()| fs::rename(&temporary, self.path(name)));
        if published.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        published
    }

    /// Unlinking needs no lock: a rename publishes whole entries, so removal is
    /// atomic and must not be skipped when a writer holds the lock.
    pub(super) fn remove(&self, name: &str) {
        let _ = fs::remove_file(self.path(name));
    }

    fn prune(&self) {
        for entry in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let stale = entry
                .metadata()
                .ok()
                .filter(|metadata| metadata.is_file())
                .and_then(|metadata| metadata.modified().ok())
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age > PRUNE_AFTER);
            if stale && entry.path().extension().is_some_and(|ext| ext != "lock") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// Wait up to `timeout` for the advisory lock named `name`.
    pub(super) fn lock(&self, name: &str, timeout: Duration) -> io::Result<Lock> {
        let file = open_private(&self.dir.join(format!("{name}.lock")), false)?;
        let metadata = file.metadata()?;
        if metadata.uid() != euid() || metadata.mode() & 0o777 != 0o600 {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let deadline = super::probe::now() + timeout;
        loop {
            // SAFETY: the descriptor remains open while the lock is acquired.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(Lock(file));
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::WouldBlock
                && error.kind() != io::ErrorKind::Interrupted
            {
                return Err(error);
            }
            let remaining = deadline.saturating_duration_since(super::probe::now());
            if remaining.is_zero() {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    }
}

/// Lower-case hexadecimal form of a digest, safe to use in a file name.
pub(super) fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::os::unix::fs::PermissionsExt;

    fn store() -> (tempfile::TempDir, Store) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(DIR_NAME);
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        (root, Store { dir })
    }

    const TTL: Duration = Duration::from_secs(60);

    #[test]
    fn open_refuses_a_directory_that_is_not_private_or_is_a_symlink() {
        let lock = nils_test_support::GlobalStateLock::new();
        let state = tempfile::tempdir().unwrap();
        let _env = nils_test_support::EnvGuard::set(
            &lock,
            "XDG_STATE_HOME",
            state.path().to_str().unwrap(),
        );
        let dir = state.path().join("forge-cli").join(DIR_NAME);
        assert!(Store::open(true).is_some());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Store::open(true).is_none());
        fs::remove_dir(&dir).unwrap();
        let elsewhere = state.path().join("elsewhere");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&elsewhere)
            .unwrap();
        std::os::unix::fs::symlink(&elsewhere, &dir).unwrap();
        assert!(Store::open(true).is_none());
        assert!(Store::open(false).is_none());
    }

    #[test]
    fn a_lock_file_that_is_not_private_is_refused() {
        let (_root, store) = store();
        let path = store.dir.join("flight.lock");
        fs::write(&path, "").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let error = store.lock("flight", Duration::from_secs(1)).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn removal_succeeds_while_a_writer_holds_the_lock() {
        let (_root, store) = store();
        store.write_at("a", &1_u64, 1000).unwrap();
        let _held = store.lock("cache", Duration::from_secs(1)).unwrap();
        store.remove("a");
        assert_eq!(store.read_at::<u64>("a", TTL, 1000), None);
    }

    #[test]
    fn an_entry_is_fresh_only_inside_its_ttl_and_never_from_the_future() {
        let (_root, store) = store();
        store.write_at("a", &"value", 1000).unwrap();
        let read = |now| store.read_at::<String>("a", TTL, now);
        assert_eq!(read(1000), Some("value".to_owned()));
        assert_eq!(read(1059), Some("value".to_owned()));
        assert_eq!(read(1060), None);
        assert_eq!(read(999), None);
    }

    #[test]
    fn entries_are_private_and_removable() {
        let (_root, store) = store();
        store.write_at("a", &1_u64, 1000).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&store.path("a")), 0o600);
        assert_eq!(mode(&store.dir.join("cache.lock")), 0o600);
        store.remove("a");
        assert_eq!(store.read_at::<u64>("a", TTL, 1000), None);
    }

    #[test]
    fn an_entry_that_is_not_a_private_plain_file_is_a_miss() {
        let (_root, store) = store();
        store.write_at("a", &1_u64, 1000).unwrap();
        let path = store.path("a");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(store.read_at::<u64>("a", TTL, 1000), None);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(store.read_at::<u64>("a", TTL, 1000), Some(1));
        fs::write(&path, "not json").unwrap();
        assert_eq!(store.read_at::<u64>("a", TTL, 1000), None);
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("elsewhere", &path).unwrap();
        assert_eq!(store.read_at::<u64>("a", TTL, 1000), None);
        let large = store.path("large");
        let mut file = open_private(&large, true).unwrap();
        file.write_all(&vec![b' '; MAX_ENTRY_BYTES as usize + 1])
            .unwrap();
        assert_eq!(store.read_at::<u64>("large", TTL, 1000), None);
    }

    #[test]
    fn a_lock_excludes_other_holders_until_it_is_dropped() {
        let (_root, store) = store();
        let held = store.lock("flight", Duration::from_secs(1)).unwrap();
        let error = store
            .lock("flight", Duration::from_millis(30))
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        drop(held);
        assert!(store.lock("flight", Duration::from_secs(1)).is_ok());
    }
}

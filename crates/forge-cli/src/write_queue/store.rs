//! Owner-only on-disk store of queued write jobs.
//!
//! Layout under `<state>/forge-cli/write-queue/`: `pending/<id>.json` and
//! `payloads/<id>/<n>`. Directories are `0700` and files `0600`. A directory or file
//! that is a symlink, is owned by another user, has the wrong mode or is oversized is
//! refused, never trusted. Jobs hold no token; payload files hold only the bytes the
//! original call would have sent.
use super::Job;
use serde::de::DeserializeOwned;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(super) const MAX_JOB_BYTES: u64 = 256 * 1024;
const ROOT: &str = "write-queue";
const PENDING: &str = "pending";
const PAYLOADS: &str = "payloads";
const RUNNING: &str = "running";
const DONE: &str = "done";

pub(crate) struct Store {
    root: PathBuf,
}

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

fn refused(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, what.to_string())
}

/// `dir` exists as a real directory of the current user with mode `0700`.
fn check_dir(dir: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(dir)?;
    if !metadata.is_dir() || metadata.uid() != euid() || metadata.mode() & 0o777 != 0o700 {
        return Err(refused("write queue directory is not a private directory"));
    }
    Ok(())
}

fn private_dir(dir: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    check_dir(dir)
}

fn state_home() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
}

/// Create a new private file; fails when it exists.
fn create_private(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// Publish one payload file whole or not at all: write a private temporary file and
/// link it into place. A file already there is accepted only when it holds exactly
/// these bytes, so a truncated copy left by a crashed writer is never adopted.
fn publish_payload(dir: &Path, index: usize, bytes: &[u8]) -> io::Result<()> {
    let path = dir.join(index.to_string());
    let temporary = dir.join(format!("{index}.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&temporary);
    create_private(&temporary).and_then(|mut file| file.write_all(bytes))?;
    let linked = fs::hard_link(&temporary, &path);
    let _ = fs::remove_file(&temporary);
    match linked {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let existing = read_private(&path, bytes.len() as u64)?;
            if existing == bytes {
                Ok(())
            } else {
                Err(refused("write queue payload differs from the queued copy"))
            }
        }
        Err(error) => Err(error),
    }
}

pub(super) fn read_private(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != euid()
        || metadata.mode() & 0o777 != 0o600
        || metadata.len() > limit
    {
        return Err(refused("write queue file is not a private regular file"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

impl Store {
    /// The queue, created when absent. Any component that is not a private directory
    /// of the current user is refused.
    pub(crate) fn open() -> io::Result<Self> {
        let state = state_home().ok_or_else(|| refused("no state directory"))?;
        let parent = state.join("forge-cli");
        fs::create_dir_all(&parent)?;
        let root = parent.join(ROOT);
        private_dir(&root)?;
        private_dir(&root.join(PENDING))?;
        private_dir(&root.join(PAYLOADS))?;
        private_dir(&root.join(RUNNING))?;
        private_dir(&root.join(DONE))?;
        Ok(Self { root })
    }

    pub(crate) fn pending_path(&self, id: &str) -> PathBuf {
        self.root.join(PENDING).join(format!("{id}.json"))
    }

    pub(crate) fn running_path(&self, id: &str) -> PathBuf {
        self.root.join(RUNNING).join(format!("{id}.json"))
    }

    pub(crate) fn done_path(&self, id: &str) -> PathBuf {
        self.root.join(DONE).join(format!("{id}.json"))
    }

    pub(crate) fn payload_dir(&self, id: &str) -> PathBuf {
        self.root.join(PAYLOADS).join(id)
    }

    pub(crate) fn read_pending<T: DeserializeOwned>(&self, id: &str) -> io::Result<T> {
        let bytes = read_private(&self.pending_path(id), MAX_JOB_BYTES)?;
        serde_json::from_slice(&bytes).map_err(io::Error::other)
    }

    /// Publish `job` as pending unless a job with its id is already pending, in which
    /// case the existing job is returned and nothing is written. Payload files go
    /// first and the job is linked into place last, so a visible job always has its
    /// payloads, and concurrent writers of one id publish exactly one job.
    pub(crate) fn put(&self, job: &Job, payloads: &[Vec<u8>]) -> io::Result<Job> {
        let final_path = self.pending_path(&job.id);
        if let Ok(existing) = self.read_pending::<Job>(&job.id) {
            return Ok(existing);
        }
        let dir = self.payload_dir(&job.id);
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        check_dir(&dir)?;
        for (index, bytes) in payloads.iter().enumerate() {
            publish_payload(&dir, index, bytes)?;
        }
        let bytes = serde_json::to_vec_pretty(job).map_err(io::Error::other)?;
        let temporary =
            self.root
                .join(PENDING)
                .join(format!("{}.{}.tmp", job.id, std::process::id()));
        let _ = fs::remove_file(&temporary);
        create_private(&temporary).and_then(|mut file| file.write_all(&bytes))?;
        // `link` fails when the job exists, which makes publication atomic.
        let linked = fs::hard_link(&temporary, &final_path);
        let _ = fs::remove_file(&temporary);
        match linked {
            Ok(()) => Ok(job.clone()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                self.read_pending::<Job>(&job.id)
            }
            Err(error) => Err(error),
        }
    }

    /// The ids of the jobs in `state` (`pending`, `running` or `done`), sorted.
    pub(crate) fn ids(&self, state: &str) -> Vec<String> {
        let mut ids: Vec<String> = fs::read_dir(self.root.join(state))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let id = name.strip_suffix(".json")?;
                super::valid_id(id).then(|| id.to_string())
            })
            .collect();
        ids.sort();
        ids
    }

    pub(crate) fn read_running(&self, id: &str) -> io::Result<Job> {
        let bytes = read_private(&self.running_path(id), MAX_JOB_BYTES)?;
        serde_json::from_slice(&bytes).map_err(io::Error::other)
    }

    pub(crate) fn read_done(&self, id: &str) -> io::Result<super::Done> {
        let bytes = read_private(&self.done_path(id), MAX_JOB_BYTES)?;
        serde_json::from_slice(&bytes).map_err(io::Error::other)
    }

    /// Take the right to send pending job `id`. Linking it into `running` fails when
    /// the job is already there, so of any number of concurrent replayers exactly one
    /// wins; the others get `None`, as they do when the job is gone.
    pub(crate) fn claim(&self, id: &str) -> io::Result<Option<Job>> {
        match fs::hard_link(self.pending_path(id), self.running_path(id)) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::AlreadyExists
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
        let _ = fs::remove_file(self.pending_path(id));
        self.read_running(id).map(Some)
    }

    fn publish(&self, path: &Path, job_bytes: &[u8]) -> io::Result<()> {
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        let _ = fs::remove_file(&temporary);
        create_private(&temporary).and_then(|mut file| file.write_all(job_bytes))?;
        fs::rename(&temporary, path).inspect_err(|_| {
            let _ = fs::remove_file(&temporary);
        })
    }

    /// Return a claimed job to `pending`, as it was not sent.
    pub(crate) fn requeue(&self, job: &Job) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(job).map_err(io::Error::other)?;
        self.publish(&self.pending_path(&job.id), &bytes)?;
        let _ = fs::remove_file(self.running_path(&job.id));
        Ok(())
    }

    /// Record the terminal outcome of a claimed job and drop its payload copies.
    pub(crate) fn finish(&self, done: &super::Done) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(done).map_err(io::Error::other)?;
        self.publish(&self.done_path(&done.job.id), &bytes)?;
        let _ = fs::remove_file(self.running_path(&done.job.id));
        let _ = fs::remove_dir_all(self.payload_dir(&done.job.id));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nils_test_support::{EnvGuard, GlobalStateLock};
    use pretty_assertions::assert_eq;
    use std::os::unix::fs::PermissionsExt;

    fn job(id: &str) -> Job {
        Job::fixture(id)
    }

    fn state() -> (GlobalStateLock, tempfile::TempDir) {
        (GlobalStateLock::new(), tempfile::tempdir().unwrap())
    }

    #[test]
    fn a_job_is_published_privately_and_a_second_put_returns_the_first() {
        let (lock, dir) = state();
        let _env = EnvGuard::set(&lock, "XDG_STATE_HOME", dir.path().to_str().unwrap());
        let store = Store::open().unwrap();
        let first = store.put(&job("a1"), &[b"payload".to_vec()]).unwrap();
        let mut again = job("a1");
        again.not_before = 99;
        let second = store.put(&again, &[b"other".to_vec()]).unwrap();
        assert_eq!(first.not_before, second.not_before);
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&store.pending_path("a1")), 0o600);
        assert_eq!(mode(&store.payload_dir("a1")), 0o700);
        assert_eq!(mode(&store.payload_dir("a1").join("0")), 0o600);
        assert_eq!(
            fs::read(store.payload_dir("a1").join("0")).unwrap(),
            b"payload"
        );
        assert_eq!(
            fs::read_dir(dir.path().join("forge-cli/write-queue/pending"))
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn a_symlinked_or_wrongly_moded_directory_is_refused() {
        let (lock, dir) = state();
        let _env = EnvGuard::set(&lock, "XDG_STATE_HOME", dir.path().to_str().unwrap());
        let root = dir.path().join("forge-cli/write-queue");
        Store::open().unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Store::open().is_err());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let pending = root.join(PENDING);
        fs::remove_dir(&pending).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&elsewhere)
            .unwrap();
        std::os::unix::fs::symlink(&elsewhere, &pending).unwrap();
        assert!(Store::open().is_err());
    }

    #[test]
    fn a_job_file_with_the_wrong_mode_or_a_symlink_is_not_read() {
        let (lock, dir) = state();
        let _env = EnvGuard::set(&lock, "XDG_STATE_HOME", dir.path().to_str().unwrap());
        let store = Store::open().unwrap();
        store.put(&job("b2"), &[]).unwrap();
        let path = store.pending_path("b2");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(store.read_pending::<Job>("b2").is_err());
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("elsewhere", &path).unwrap();
        assert!(store.read_pending::<Job>("b2").is_err());
    }

    #[test]
    fn a_truncated_payload_left_by_a_crashed_writer_is_never_adopted() {
        let (lock, dir) = state();
        let _env = EnvGuard::set(&lock, "XDG_STATE_HOME", dir.path().to_str().unwrap());
        let store = Store::open().unwrap();
        let payload_dir = store.payload_dir("c3");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&payload_dir)
            .unwrap();
        let stale = payload_dir.join("0");
        create_private(&stale).unwrap().write_all(b"par").unwrap();
        assert!(
            store
                .put(&job("c3"), &[b"partial payload".to_vec()])
                .is_err()
        );
        assert!(!store.pending_path("c3").exists());
        // The same bytes are accepted, so a retry after the crash can finish.
        fs::remove_file(&stale).unwrap();
        create_private(&stale)
            .unwrap()
            .write_all(b"partial payload")
            .unwrap();
        assert!(
            store
                .put(&job("c3"), &[b"partial payload".to_vec()])
                .is_ok()
        );
    }
}

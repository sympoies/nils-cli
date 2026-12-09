//! Per-session record of submitted batch item ids, held exclusively from the
//! first read through the send to the final write.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::send_guard::key;
use crate::{CliContext, CliError, SessionRecord};

/// Recently submitted item ids kept per session for resend deduplication.
const KEEP: usize = 4096;
const FILE: &str = "notice-batch-ids.txt";
const LOCK: &str = "notice-batch.lock";
const BINDING_PREFIX: &str = "notice-batch-key-";

pub(super) struct Ledger {
    _lock: File,
    dir: PathBuf,
    ids: Vec<String>,
}

fn failed(err: io::Error) -> CliError {
    CliError::runtime(
        "notice-batch-ledger-failed",
        format!("could not open the notice batch ledger: {err}"),
        None,
    )
}

impl Ledger {
    /// Wait for any other batch submitter of this session, then read the ids.
    pub(super) fn open(dir: &Path) -> Result<Self, CliError> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(dir.join(LOCK))
            .map_err(failed)?;
        // SAFETY: flock only observes the valid descriptor owned by lock.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(failed(io::Error::last_os_error()));
        }
        let ids = fs::read_to_string(dir.join(FILE))
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default();
        Ok(Self {
            _lock: lock,
            dir: dir.to_owned(),
            ids,
        })
    }

    pub(super) fn contains(&self, id: &str) -> bool {
        self.ids.iter().any(|known| known == id)
    }

    /// Remember submitted ids. A failure only risks showing a resent row twice,
    /// and the notice is already delivered, so it never turns into an error.
    pub(super) fn record(&mut self, new: impl IntoIterator<Item = String>) {
        self.ids.extend(new);
        let keep = self.ids.len().saturating_sub(KEEP);
        self.ids.drain(..keep);
        let mut bytes = self.ids.join("\n").into_bytes();
        bytes.push(b'\n');
        let path = self.dir.join(FILE);
        let temporary = self.dir.join(format!("{FILE}.{}.tmp", std::process::id()));
        let written = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)
            .and_then(|mut file| file.write_all(&bytes).and_then(|()| file.sync_all()))
            .and_then(|()| fs::rename(&temporary, path));
        if written.is_err() {
            let _ = fs::remove_file(&temporary);
        }
    }

    fn binding(&self, key: &str) -> PathBuf {
        let digest = Sha256::new()
            .chain_update(b"agent-session.notice-batch-key.v1\0")
            .chain_update(key)
            .finalize();
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        self.dir.join(format!("{BINDING_PREFIX}{hex}"))
    }

    /// Whether `key` was already spent on exactly `text`, so only the id write
    /// was lost. A terminal delivery leaves its claim unknown, so any claim
    /// except a recorded non-submission settles; the items are never resent.
    pub(super) fn delivered(
        &self,
        context: &CliContext,
        record: &SessionRecord,
        key: &str,
        text: &str,
    ) -> Result<bool, CliError> {
        let bound = fs::read_to_string(self.binding(key)).unwrap_or_default();
        Ok(bound == key::input_digest(text)
            && key::load(context, record, key)?
                .is_some_and(|claim| !matches!(claim.evidence, key::Evidence::NotSubmitted { .. })))
    }

    /// Tie an unclaimed `key` to the text it is about to deliver. A claimed key
    /// keeps its binding, so it can never vouch for text it did not send.
    pub(super) fn bind(
        &self,
        context: &CliContext,
        record: &SessionRecord,
        key: &str,
        text: &str,
    ) -> Result<(), CliError> {
        if key::load(context, record, key)?.is_some() {
            return Ok(());
        }
        crate::write_private_file(&self.binding(key), key::input_digest(text).as_bytes())
    }
}

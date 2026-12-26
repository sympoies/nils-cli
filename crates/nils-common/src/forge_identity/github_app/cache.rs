//! Owner-only installation-token cache shared by concurrent processes.
//!
//! `<state>/forge-cli/app-tokens/` (0700) holds one `<digest>.json` (0600) per
//! host, App, installation and comment repository (when writing), guarded by an advisory lock on `<digest>.lock` so
//! processes that need a token at the same time mint it once.
use super::super::{Error, Result, probe};
use super::{EXPIRY_MARGIN_SECS, GithubApp, exchange};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::time::Duration;

const ENTRY_LIMIT: u64 = 32 * 1024;
const LOCK_POLL: Duration = Duration::from_millis(10);

#[derive(Serialize, Deserialize)]
struct Entry {
    v: u32,
    token: String,
    expires_at: String,
}

pub(super) struct Cache {
    entry: PathBuf,
    temp: PathBuf,
    lock: PathBuf,
}

/// Held for the duration of a check-mint-write; released when the file closes.
pub(super) struct Lock(#[allow(dead_code)] File);

fn unavailable() -> Error {
    Error::new("identity_app_token_cache_unavailable")
}

fn euid() -> u32 {
    unsafe { libc::geteuid() }
}

impl Cache {
    pub(super) fn open(host: &str, app: &GithubApp, comment_repo: Option<&str>) -> Result<Self> {
        let state = crate::forge_identity::state_home().ok_or_else(unavailable)?;
        let dir = state.join("forge-cli/app-tokens");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|_| unavailable())?;
        let meta = fs::symlink_metadata(&dir).map_err(|_| unavailable())?;
        if !meta.is_dir() || meta.uid() != euid() || meta.mode() & 0o077 != 0 {
            return Err(unavailable());
        }
        let mut digest = Sha256::new();
        for part in [
            "forge-github-app-token-v1",
            host,
            &app.app_id.to_string(),
            &app.installation_id.to_string(),
        ] {
            digest.update((part.len() as u64).to_le_bytes());
            digest.update(part.as_bytes());
        }
        if let Some(repo) = comment_repo {
            digest.update(b"comment_write:");
            digest.update(repo.as_bytes());
        }
        let stem: String = digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Self {
            entry: dir.join(format!("{stem}.json")),
            temp: dir.join(format!("{stem}.tmp")),
            lock: dir.join(format!("{stem}.lock")),
        })
    }

    pub(super) fn lock(&self) -> Result<Lock> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.lock)
            .map_err(|_| unavailable())?;
        loop {
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(Lock(file));
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::WouldBlock {
                return Err(unavailable());
            }
            if !probe::sleep_within_deadline(LOCK_POLL) {
                return Err(Error::new("identity_probe_timeout"));
            }
        }
    }

    /// The cached token while it has more than the expiry margin left. A damaged,
    /// foreign, or expiring entry is removed and reported as absent.
    pub(super) fn read(&self) -> Option<String> {
        let usable = || -> Option<String> {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&self.entry)
                .ok()?;
            let meta = file.metadata().ok()?;
            if !meta.is_file() || meta.uid() != euid() || meta.mode() & 0o077 != 0 {
                return None;
            }
            let mut bytes = Vec::new();
            file.take(ENTRY_LIMIT + 1).read_to_end(&mut bytes).ok()?;
            let entry: Entry = serde_json::from_slice(&bytes).ok()?;
            let expires_at = entry.expires_at.parse::<jiff::Timestamp>().ok()?;
            let remaining = expires_at.as_second() - jiff::Timestamp::now().as_second();
            (entry.v == 1 && remaining > EXPIRY_MARGIN_SECS && exchange::valid_token(&entry.token))
                .then_some(entry.token)
        };
        let token = usable();
        if token.is_none() {
            let _ = fs::remove_file(&self.entry);
        }
        token
    }

    pub(super) fn write(&self, minted: &exchange::Minted) -> Result<()> {
        let bytes = serde_json::to_vec(&Entry {
            v: 1,
            token: minted.token.clone(),
            expires_at: minted.expires_at.to_string(),
        })
        .map_err(|_| unavailable())?;
        let _ = fs::remove_file(&self.temp);
        let result = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.temp)
            .and_then(|mut file| file.write_all(&bytes))
            .and_then(|_| fs::rename(&self.temp, &self.entry));
        if result.is_err() {
            let _ = fs::remove_file(&self.temp);
        }
        result.map_err(|_| unavailable())
    }
}

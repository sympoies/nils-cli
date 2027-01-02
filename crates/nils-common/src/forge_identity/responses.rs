//! Private GitHub GET representations. Age limits retention only. A caller
//! must revalidate the exact entry with the provider before using its body.
use super::disk_cache::{Store, hex, now};
use super::{Authorization, Operation};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::time::Duration;

pub const ENTRY_LIMIT: u64 = 1024 * 1024;
const TOTAL_LIMIT: u64 = 32 * ENTRY_LIMIT;
const TTL: i64 = 3600;

#[derive(PartialEq, Eq)]
pub struct Key(String);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    stored_at: i64,
    etag: String,
    body: String,
    checksum: String,
}

impl Entry {
    pub fn etag(&self) -> &str {
        &self.etag
    }

    pub fn into_body(self) -> String {
        self.body
    }
}

fn digest(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hex(&hash.finalize())
}

pub fn valid_etag(tag: &str) -> bool {
    let quoted = tag.strip_prefix("W/").unwrap_or(tag);
    tag.len() <= 512
        && quoted
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_graphic() && b != b'"'))
}

impl Key {
    pub fn get(auth: &Authorization, endpoint: &str, projection: &str) -> Option<Self> {
        let s = &auth.selection;
        if s.operation != Operation::ApiRead
            || s.principal.is_empty()
            || s.profile_id.is_empty()
            || auth.actor.is_empty()
        {
            return None;
        }
        Some(Self(digest(&[
            "github-response-v1",
            &s.principal,
            &s.profile_id,
            &s.profile.credential,
            &auth.actor,
            &auth.policy_digest,
            &s.target.host,
            "GET",
            endpoint,
            projection,
        ])))
    }

    pub fn load(&self) -> Option<Entry> {
        let store = Store::open_dir("responses", false)?;
        // Atomic rename gives each reader one complete file. Expiry cleanup
        // may unlink a concurrent replacement, which only costs a cache miss.
        self.read(&store, now())
    }

    fn read(&self, store: &Store, time: i64) -> Option<Entry> {
        let modified = fs::symlink_metadata(store.path(&self.0)).ok()?.mtime();
        if !(0..TTL).contains(&time.checked_sub(modified)?) {
            store.remove(&self.0);
            return None;
        }
        let raw = store.read_private(&self.0, ENTRY_LIMIT)?;
        let entry: Entry = serde_json::from_slice(&raw).ok()?;
        let age = time.checked_sub(entry.stored_at)?;
        if !(0..TTL).contains(&age) {
            store.remove(&self.0);
            return None;
        }
        if !valid_etag(&entry.etag)
            || entry.checksum
                != digest(&[
                    &self.0,
                    &entry.stored_at.to_string(),
                    &entry.etag,
                    &entry.body,
                ])
        {
            return None;
        }
        Some(entry)
    }

    pub fn save(&self, etag: &str, body: &str) {
        if body.len() as u64 > ENTRY_LIMIT || !valid_etag(etag) {
            return;
        }
        if let Some(store) = Store::open_dir("responses", true) {
            let _ = self.write(&store, etag, body);
        }
    }

    fn write(&self, store: &Store, etag: &str, body: &str) -> io::Result<()> {
        let stored_at = now();
        let bytes = serde_json::to_vec(&Entry {
            stored_at,
            etag: etag.into(),
            body: body.into(),
            checksum: digest(&[&self.0, &stored_at.to_string(), etag, body]),
        })?;
        if bytes.len() as u64 > ENTRY_LIMIT {
            return Ok(());
        }
        let _lock = store.lock("responses", Duration::from_secs(1))?;
        // A preceding writer may have published after this entry was prepared.
        prune(store, now(), TOTAL_LIMIT - bytes.len() as u64)?;
        store.publish(&self.0, &bytes)
    }
}

// Writers hold the directory lock, so any temporary file is an interrupted write.
// Reserve space for the entire temporary file before the atomic replacement.
fn prune(store: &Store, time: i64, available: u64) -> io::Result<()> {
    let mut entries = Vec::new();
    let mut total = 0;
    for item in fs::read_dir(&store.dir)? {
        let path = item?.path();
        if path
            .file_name()
            .is_some_and(|name| name == "responses.lock")
        {
            continue;
        }
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if path.extension().is_none_or(|ext| ext != "json")
            || !(0..TTL).contains(&time.saturating_sub(meta.mtime()))
        {
            fs::remove_file(path)?;
            continue;
        }
        total += meta.len();
        entries.push((meta.mtime(), meta.mtime_nsec(), path, meta.len()));
    }
    entries.sort_unstable();
    for (_, _, path, size) in entries {
        if total <= available {
            break;
        }
        fs::remove_file(path)?;
        total -= size;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::fs::{File, FileTimes};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::UNIX_EPOCH;

    fn fixture() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            dir: dir.path().into(),
        };
        (dir, store)
    }

    fn with_response_store(test: impl FnOnce(Store, Key)) {
        let lock = nils_test_support::GlobalStateLock::new();
        let state = tempfile::tempdir().unwrap();
        let _env = nils_test_support::EnvGuard::set(
            &lock,
            "XDG_STATE_HOME",
            state.path().to_str().unwrap(),
        );
        test(
            Store::open_dir("responses", true).unwrap(),
            Key("review".into()),
        );
    }

    #[test]
    fn load_reads_a_complete_entry_while_a_writer_holds_the_lock() {
        with_response_store(|store, key| {
            key.save("\"one\"", "complete");
            let _writer = store.lock("responses", Duration::ZERO).unwrap();
            assert_eq!(
                key.load().map(Entry::into_body).as_deref(),
                Some("complete")
            );
        });
    }

    #[test]
    fn save_waits_for_a_contending_writer_to_publish() {
        with_response_store(|store, key| {
            let writer = store.lock("responses", Duration::ZERO).unwrap();
            let path = store.path(&key.0);
            std::thread::scope(|scope| {
                // Hold past the short contention window and verify that the
                // second writer publishes only after the lock is released.
                scope.spawn(move || {
                    std::thread::sleep(Duration::from_millis(100));
                    assert!(!path.exists());
                    drop(writer);
                });
                key.save("\"two\"", "replacement");
            });
            assert_eq!(
                key.load().map(Entry::into_body).as_deref(),
                Some("replacement")
            );
        });
    }

    #[test]
    fn representation_and_integrity_are_bound_to_the_exact_key_and_time() {
        let (_dir, store) = fixture();
        let key = Key("review".into());
        key.write(&store, "\"one\"", "complete").unwrap();
        let time = now();
        let entry = key.read(&store, time).unwrap();
        assert_eq!(entry.body, "complete");
        assert!(key.read(&store, entry.stored_at - 1).is_none());
        assert!(!store.path(&key.0).exists());
        key.write(&store, "\"one\"", "complete").unwrap();
        assert!(key.read(&store, now() + TTL).is_none());
        assert!(!store.path(&key.0).exists());
        key.write(&store, "\"one\"", "complete").unwrap();
        let time = now();
        let other = Key("different".into());
        fs::copy(store.path(&key.0), store.path(&other.0)).unwrap();
        assert!(other.read(&store, time).is_none());
        fs::set_permissions(store.path(&key.0), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(key.read(&store, time).is_none());
        fs::remove_file(store.path(&key.0)).unwrap();
        symlink(store.path(&other.0), store.path(&key.0)).unwrap();
        assert!(key.read(&store, time).is_none());
    }

    #[test]
    fn write_prunes_expired_files_and_reserves_space_oldest_first() {
        let (_dir, store) = fixture();
        let time = now();
        for (name, age) in [("old", 50), ("new", 1), ("expired", TTL), ("future", -10)] {
            let file = File::create(store.path(name)).unwrap();
            file.set_len(ENTRY_LIMIT).unwrap();
            file.set_times(
                FileTimes::new()
                    .set_modified(UNIX_EPOCH + Duration::from_secs((time - age) as u64)),
            )
            .unwrap();
        }
        prune(&store, time, ENTRY_LIMIT).unwrap();
        assert!(store.path("new").exists());
        for name in ["old", "expired", "future"] {
            assert!(!store.path(name).exists());
        }
        let key = Key("oversized".into());
        key.write(&store, "\"one\"", &"x".repeat(ENTRY_LIMIT as usize))
            .unwrap();
        assert!(!store.path(&key.0).exists());
    }
}

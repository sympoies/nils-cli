//! Cleanup of registry temporary files orphaned by an interrupted write.
//!
//! `write_atomic` creates `.registry.json.tmp-*` beside the registry and
//! renames it into place. A writer killed in between leaves a registry-sized
//! file behind. Every registry writer creates that file while holding
//! `registry.lock`, so a writer that holds the lock has no live peer; the age
//! threshold additionally spares a file whose creator is still finishing.
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, SystemTime};

const TEMP_PREFIX: &str = ".registry.json.tmp-";
const STALE_AFTER: Duration = Duration::from_secs(10 * 60);

/// Remove stale temporary files next to `registry_path`. Best effort: a file
/// that cannot be inspected or removed is left for the next writer.
pub(super) fn remove_stale(registry_path: &Path) {
    let Some(directory) = registry_path.parent() else {
        return;
    };
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(TEMP_PREFIX) {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        let stale = metadata.is_file()
            // SAFETY: geteuid has no preconditions.
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata
                .modified()
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age >= STALE_AFTER);
        if stale {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};

    use super::*;

    fn temp_file(directory: &Path, name: &str, age: Duration) {
        let path = directory.join(name);
        fs::write(&path, b"{}").unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
    }

    #[test]
    fn only_stale_registry_temp_files_are_removed() {
        let temporary = tempfile::TempDir::new().unwrap();
        let directory = temporary.path();
        let registry = directory.join("registry.json");
        fs::write(&registry, b"{}").unwrap();
        let hour = Duration::from_secs(3600);
        temp_file(directory, ".registry.json.tmp-1-1-0", hour);
        temp_file(
            directory,
            ".registry.json.tmp-2-2-0",
            Duration::from_secs(5),
        );
        temp_file(directory, ".broker-state.json.tmp-3-3-0", hour);
        temp_file(directory, "registry.json.old", hour);

        remove_stale(&registry);

        let mut remaining: Vec<_> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        remaining.sort();
        assert_eq!(
            remaining,
            [
                ".broker-state.json.tmp-3-3-0",
                ".registry.json.tmp-2-2-0",
                "registry.json",
                "registry.json.old",
            ]
        );
    }
}

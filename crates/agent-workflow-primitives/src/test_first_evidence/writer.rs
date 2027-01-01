use super::*;

pub(super) struct RecordWriter<'a> {
    record_file: &'a Path,
    _lock: fs::File,
}

impl<'a> RecordWriter<'a> {
    // Replacement changes the JSON inode. Keep the sibling lock file in place
    // across writes so every writer competes for the same inode.
    pub(super) fn lock(record_file: &'a Path) -> Result<Self, CliError> {
        let path = record_file.with_added_extension("lock");
        let lock_error = |err: std::io::Error| {
            CliError::runtime(
                "record-lock-failed",
                format!("failed to lock {}: {err}", record_file.display()),
                Some(json!({ "record_file": display_path(record_file) })),
            )
        };
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    missing_record(record_file)
                } else {
                    lock_error(err)
                }
            })?;
        file.try_lock().map_err(|err| match err {
            std::fs::TryLockError::WouldBlock => CliError::runtime(
                "record-busy",
                "another writer holds the evidence record; retry the command",
                Some(json!({ "record_file": display_path(record_file) })),
            ),
            std::fs::TryLockError::Error(err) => lock_error(err),
        })?;
        Ok(Self {
            record_file,
            _lock: file,
        })
    }

    pub(super) fn replace(self, record: &EvidenceRecord) -> Result<(), CliError> {
        let record_file = self.record_file;
        let mut contents = serde_json::to_string_pretty(record).map_err(|err| {
            CliError::runtime(
                "record-render-failed",
                format!("failed to render record JSON: {err}"),
                Some(json!({ "record_file": display_path(record_file) })),
            )
        })?;
        contents.push('\n');
        nils_common::fs::write_atomic(record_file, contents.as_bytes(), 0o600).map_err(|err| {
            CliError::runtime(
                "record-write-failed",
                format!("failed to write {}: {err}", record_file.display()),
                Some(json!({ "record_file": display_path(record_file) })),
            )
        })
    }
}

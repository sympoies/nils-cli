//! The id that marks the rows of one import or reconcile run, and
//! `archive remove-batch`.

use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use agent_memory::ArchiveConfig;
use agent_memory::batch::remove;
use agent_memory::transcript_import::Report;
use nils_common::cli_contract::OutputFormat;
use serde_json::{Value, json};

use crate::{CliContext, CliError};

/// What a removal does not do.
const NOTES: [&str; 2] = [
    "Replace the copy of each listed month on the central host. It still has the removed rows.",
    "Keep reconcile off until the cause is repaired. It can add the same rows again.",
];

#[derive(Debug, clap::Args)]
pub struct Args {
    /// The `batch` of the run, from its result or from one of its rows.
    #[arg(value_name = "ID")]
    pub id: String,
    /// Remove the rows. Without this option they are only counted.
    #[arg(long)]
    pub execute: bool,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

/// The batch of a run that writes. The run holds the lock of a file that is
/// named after the batch. A run that was stopped leaves the file, and the next
/// run of the same command continues its batch.
pub(super) struct Run {
    id: String,
    continued: bool,
    path: PathBuf,
    _lock: File,
}

impl Run {
    pub(super) fn start(context: &CliContext, command: &str) -> Result<Self, CliError> {
        let dir = context.state_dir.join("archive-batches");
        Self::start_in(&dir, command).map_err(|error| {
            CliError::runtime(
                "archive-batch-failed",
                format!("{}: {error}", dir.display()),
                None,
            )
        })
    }

    fn start_in(dir: &Path, command: &str) -> io::Result<Self> {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let prefix = format!("{command}.");
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let id = name.to_str().and_then(|name| name.strip_prefix(&prefix));
            if let Some(id) = id
                && let Some(lock) = hold(&entry.path())?
            {
                return Ok(Self {
                    id: id.to_owned(),
                    continued: true,
                    path: entry.path(),
                    _lock: lock,
                });
            }
        }
        let id = uuid::Uuid::now_v7().to_string();
        let path = dir.join(format!("{prefix}{id}"));
        // Another run can see the file only after it is locked.
        let hidden = dir.join(format!(".{id}"));
        let mut options = OpenOptions::new();
        let options = options.write(true).create_new(true).mode(0o600);
        let file = options.open(&hidden)?;
        file.lock()?;
        fs::rename(hidden, &path)?;
        Ok(Self {
            id,
            continued: false,
            path,
            _lock: file,
        })
    }

    pub(super) fn id(&self) -> String {
        self.id.clone()
    }

    /// End the batch, and return its id if a row can have it.
    pub(super) fn finish(&self, report: &Report, failed: bool) -> Value {
        // A file that stays only makes the next run continue this batch.
        let _ = fs::remove_file(&self.path);
        if self.continued || failed || report.total_written() != 0 {
            self.id().into()
        } else {
            Value::Null
        }
    }
}

/// Lock the file of a run that was stopped. `None` if its run is active or
/// has just ended.
fn hold(path: &Path) -> io::Result<Option<File>> {
    let file = match OpenOptions::new().write(true).open(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    match file.try_lock() {
        Ok(()) => Ok(path.try_exists()?.then_some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

pub(super) fn run(args: Args) -> Result<Value, CliError> {
    let config = ArchiveConfig::from_env();
    let removal = remove(&config, &super::host(), &args.id, args.execute);
    let mut value = json!({
        "batch": args.id,
        "dry_run": !args.execute,
        "rows": removal.months.iter().map(|month| month.rows).sum::<usize>(),
        "months": removal.months,
        "notes": if args.execute { &NOTES[..] } else { &[] },
    });
    if !removal.failures.is_empty() {
        let failed = removal.failures.len();
        let message = format!(
            "{failed} months failed; the first is {}",
            removal.failures[0]
        );
        value["failures"] = json!(removal.failures);
        let code = "archive-remove-batch-incomplete";
        return Err(CliError::runtime(code, message, Some(value)));
    }
    if removal.months.is_empty() {
        return Err(CliError::runtime(
            "archive-batch-not-found",
            "no row of this host has this batch",
            Some(value),
        ));
    }
    Ok(value)
}

pub(super) fn text(value: &Value) -> String {
    let mut text = month_lines(value);
    text.push_str(&format!("total: {} {}\n", verb(value), value["rows"]));
    if value["dry_run"] == true {
        text.push_str("Nothing was changed. Use --execute to remove the rows.\n");
    }
    for note in value["notes"].as_array().into_iter().flatten() {
        text.push_str(note.as_str().unwrap_or_default());
        text.push('\n');
    }
    text
}

pub(super) fn verb(value: &Value) -> &'static str {
    match value["dry_run"] == true {
        true => "would remove",
        false => "removed",
    }
}

pub(super) fn month_lines(value: &Value) -> String {
    let verb = verb(value);
    let field = |row: &Value, key: &str| row[key].as_str().unwrap_or_default().to_owned();
    let mut text = String::new();
    for row in value["months"].as_array().into_iter().flatten() {
        let (role, month) = (field(row, "role"), field(row, "month"));
        text.push_str(&format!("{role} {month}: {verb} {}\n", row["rows"]));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::{assert_eq, assert_ne};

    #[test]
    fn only_a_stopped_run_of_the_same_command_is_continued() {
        let dir = tempfile::tempdir().unwrap();
        let start = |command| Run::start_in(dir.path(), command).unwrap();
        let active = start("import");
        let stopped = start("import");
        assert_ne!(active.id(), stopped.id());
        let id = stopped.id();
        drop(stopped);
        assert_ne!(start("reconcile").id(), id);

        let next = start("import");
        assert_eq!((next.id(), next.continued), (id.clone(), true));
        assert_eq!(next.finish(&Report::default(), false), json!(id));

        let new = start("import");
        assert!(!new.continued);
        assert_eq!(new.finish(&Report::default(), false), Value::Null);
    }
}

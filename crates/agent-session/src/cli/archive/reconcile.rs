//! `archive reconcile`: one run at a time on a host. It stores the spooled rows
//! and then the turns that only the provider transcripts have.

use std::fs::{self, DirBuilder, File, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::time::{Duration, Instant};

use agent_memory::Archive;
use agent_memory::transcript_import::{ImportOptions, Incomplete, Report, import_roots};
use agent_memory::writer::Drained;
use nils_common::cli_contract::OutputFormat;
use serde_json::{Value, json};

use crate::{CliContext, CliError};

#[derive(Debug, clap::Args)]
pub struct Args {
    /// Read only the transcripts of this session.
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
    /// Skip the transcripts that have not changed since the last run with this
    /// option.
    #[arg(long, conflicts_with = "session")]
    pub changed: bool,
    /// How long to wait for another run on this host to end.
    #[arg(long, value_name = "SECONDS", default_value_t = 0)]
    pub wait: u64,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

pub(super) fn run(context: &CliContext, args: Args) -> Result<Value, CliError> {
    if let Some(session) = &args.session {
        crate::validate_id(session)?;
    }
    let dir = context.state_dir.join("archive-reconcile");
    let _lock = lock(&dir, Duration::from_secs(args.wait))?;
    let mut failures = Vec::new();
    let mut notes = super::deleted::notes(context, &mut failures);
    let (owners, roots) = super::inventory(context, &mut notes, &mut failures);
    if let Some(session) = &args.session
        && !owners.names(session)
        && !crate::session_dir(context, session)
            .join("session.json")
            .is_file()
    {
        return Err(CliError::data(
            "session-not-found",
            "no session, delete note or history entry has this id",
            Some(json!({ "id": session })),
        ));
    }
    notes.retain(|note| {
        let session = args.session.as_ref();
        session.is_none_or(|session| note.session.id == *session)
    });
    let batch = super::batch::Run::start(context, "reconcile")?;
    let options = ImportOptions {
        batch: Some(batch.id()),
        session: args.session,
        unchanged: args.changed.then(|| dir.join("unchanged.json")),
        held_texts: Some(dir.join("held-texts.json")),
        ..super::options(owners, "reconcile")
    };
    let spool = Archive::new(options.config.clone()).drain_whole_spool(&mut failures);
    let view = |report: &Report, spool: Drained, failed| {
        let mut value = super::view(report);
        value["batch"] = batch.finish(report, failed);
        value["unchanged"] = report.unchanged.into();
        value["spool"] = json!(spool);
        value
    };
    let mut result = import_roots(&roots, &options, failures);
    let complete = result
        .as_ref()
        .is_ok_and(|report| report.compressed_rollout_errors.total() == 0);
    let expired: Vec<_> = notes
        .iter()
        .filter_map(|note| note.settle(complete))
        .collect();
    if !expired.is_empty() {
        let (report, mut failures) = match result {
            Ok(report) => (Box::new(report), Vec::new()),
            Err(incomplete) => (incomplete.report, incomplete.failures),
        };
        failures.extend(expired);
        result = Err(Incomplete { report, failures });
    }
    result
        .map(|report| view(&report, spool, false))
        .map_err(|incomplete| {
            let mut details = view(&incomplete.report, spool, true);
            details["failures"] = json!(incomplete.failures);
            CliError::runtime(
                "archive-reconcile-incomplete",
                incomplete.to_string(),
                Some(details),
            )
        })
}

fn lock(dir: &Path, wait: Duration) -> Result<File, CliError> {
    let failed = |error: io::Error| {
        CliError::runtime(
            "archive-reconcile-lock-failed",
            format!("{}: {error}", dir.display()),
            None,
        )
    };
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(failed)?;
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join("run.lock"))
        .map_err(failed)?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if started.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(CliError::runtime(
                    "archive-reconcile-busy",
                    "another reconcile run is active on this host",
                    None,
                ));
            }
            Err(TryLockError::Error(error)) => return Err(failed(error)),
        }
    }
}

pub(super) fn text(value: &Value) -> String {
    format!(
        "{}unchanged transcripts {}\nspooled rows: stored {}, kept {}\n",
        super::import_text(value),
        value["unchanged"],
        value["spool"]["drained"],
        value["spool"]["kept"],
    )
}

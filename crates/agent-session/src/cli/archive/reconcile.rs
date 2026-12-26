//! `archive reconcile`: one run at a time on a host. It stores the spooled rows
//! and then the turns that only the provider transcripts have.

use std::fs::{self, DirBuilder, File, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use agent_memory::Archive;
use agent_memory::transcript_import::{ImportOptions, Report, import_roots};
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
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

pub(super) fn run(context: &CliContext, args: Args) -> Result<Value, CliError> {
    let dir = context.state_dir.join("archive-reconcile");
    let _lock = lock(&dir)?;
    let (owners, roots, mut failures) = super::inventory(context);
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
    import_roots(&roots, &options, failures)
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

fn lock(dir: &Path) -> Result<File, CliError> {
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
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(CliError::runtime(
            "archive-reconcile-busy",
            "another reconcile run is active on this host",
            None,
        )),
        Err(TryLockError::Error(error)) => Err(failed(error)),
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

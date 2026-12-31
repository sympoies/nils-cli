use super::*;

const RECORD_DELTA_SCHEMA_VERSION: &str = "cli.test-first-evidence.record-delta.v1";
const RECORD_DELTA_COMMAND: &str = "test-first-evidence record-delta";

#[derive(Debug, clap::Args)]
pub struct RecordDeltaArgs {
    #[command(flatten)]
    pub common: CommonArgs,

    /// Production path affected by the change. Repeat for multiple paths.
    #[arg(long = "production-path", value_name = "PATH", value_hint = clap::ValueHint::AnyPath)]
    pub production_paths: Vec<PathBuf>,

    /// Existing behavior or invariant that must remain unchanged. Repeatable.
    #[arg(long = "retained-behavior", value_name = "TEXT")]
    pub retained_behaviors: Vec<String>,

    /// Existing behavior intentionally changed by this work. Repeatable.
    #[arg(long = "changed-behavior", value_name = "TEXT")]
    pub changed_behaviors: Vec<String>,

    /// Existing behavior intentionally removed by this work. Repeatable.
    #[arg(long = "removed-behavior", value_name = "TEXT")]
    pub removed_behaviors: Vec<String>,

    /// New behavior added by this work. Repeatable.
    #[arg(long = "added-behavior", value_name = "TEXT")]
    pub added_behaviors: Vec<String>,

    /// Cross-change invariant that must continue to hold. Repeatable.
    #[arg(long, value_name = "TEXT")]
    pub invariant: Vec<String>,
}

pub(super) fn run(args: RecordDeltaArgs) -> i32 {
    let format = args.common.format;
    match record_delta(&args) {
        Ok(result) => render_record_success(
            RECORD_DELTA_SCHEMA_VERSION,
            RECORD_DELTA_COMMAND,
            format,
            &result,
        ),
        Err(err) => render_error(
            RECORD_DELTA_SCHEMA_VERSION,
            RECORD_DELTA_COMMAND,
            format,
            err,
        ),
    }
}

fn record_delta(args: &RecordDeltaArgs) -> Result<RecordResult, CliError> {
    let paths: Vec<String> = args
        .production_paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let lists = [
        ("--production-path", paths.as_slice()),
        ("--retained-behavior", args.retained_behaviors.as_slice()),
        ("--changed-behavior", args.changed_behaviors.as_slice()),
        ("--removed-behavior", args.removed_behaviors.as_slice()),
        ("--added-behavior", args.added_behaviors.as_slice()),
        ("--invariant", args.invariant.as_slice()),
    ];
    if lists.iter().all(|(_, values)| values.is_empty()) {
        return Err(CliError::usage(
            "missing-delta-entry",
            "record-delta needs at least one contract delta entry or production path",
            Some(json!({ "flags": lists.map(|(flag, _)| flag) })),
        ));
    }
    if let Some((flag, _)) = lists
        .iter()
        .find(|(_, values)| values.iter().any(|value| value.trim().is_empty()))
    {
        return Err(CliError::usage(
            "blank-delta-entry",
            format!("{flag} must not be empty"),
            Some(json!({ "flag": flag })),
        ));
    }

    update_record(args.common.out_dir.as_path(), |record| {
        append(
            &mut record.production_paths,
            normalized_paths(&args.production_paths),
        );
        let delta = &mut record.contract_delta;
        append(
            &mut delta.retained_behaviors,
            sorted_redacted_strings(&args.retained_behaviors),
        );
        append(
            &mut delta.changed_behaviors,
            sorted_redacted_strings(&args.changed_behaviors),
        );
        append(
            &mut delta.removed_behaviors,
            sorted_redacted_strings(&args.removed_behaviors),
        );
        append(
            &mut delta.added_behaviors,
            sorted_redacted_strings(&args.added_behaviors),
        );
        append(
            &mut delta.invariants,
            sorted_redacted_strings(&args.invariant),
        );
        Ok(())
    })
}

/// Merge already normalized entries into a recorded list, keeping init's sorted, unique order.
fn append(recorded: &mut Vec<String>, entries: Vec<String>) {
    if entries.is_empty() {
        return;
    }
    let merged: BTreeSet<String> = recorded.drain(..).chain(entries).collect();
    recorded.extend(merged);
}

//! Apply Claude Code 2.1.224+ inbound policy only to the child invocation.
use crate::{CliError, SessionRecord};
use serde_json::{Map, Value, json};
use std::{
    borrow::Cow, fs, os::unix::fs::OpenOptionsExt, path::Path, process::Command, time::Duration,
};

fn invalid_settings() -> CliError {
    CliError::usage(
        "invalid-claude-settings",
        "provide the final Claude --settings value as a JSON object or a readable JSON object file",
        None,
    )
}

pub(crate) fn launch_args<'a>(
    record: &SessionRecord,
    args: &'a [String],
    run_provider: Option<&Path>,
) -> Result<Cow<'a, [String]>, CliError> {
    if record.agent != "claude" {
        return Ok(Cow::Borrowed(args));
    }
    prepare(Path::new(&record.cwd), args, run_provider)
}

pub(crate) fn prepare<'a>(
    cwd: &Path,
    args: &'a [String],
    run_provider: Option<&Path>,
) -> Result<Cow<'a, [String]>, CliError> {
    // Claude Code 2.1.354 reads only the last --settings source, even when
    // an earlier file is missing. Leave shadowed options untouched.
    let flags = args
        .iter()
        .enumerate()
        .take_while(|(_, arg)| *arg != "--")
        .filter(|(_, arg)| *arg == "--settings" || arg.starts_with("--settings="));
    let Some((index, flag)) = flags.last() else {
        let mut launch = vec![
            "--settings".into(),
            r#"{"crossSessionInbound":"refuse"}"#.into(),
        ];
        launch.extend_from_slice(args);
        return Ok(Cow::Owned(launch));
    };
    let (slot, prefix, raw) = match flag.strip_prefix("--settings=") {
        Some(raw) => (index, "--settings=", raw),
        None => (
            index + 1,
            "",
            args.get(index + 1).ok_or_else(invalid_settings)?.as_str(),
        ),
    };
    let inline = raw.trim_start().starts_with('{');
    let mut settings: Map<String, Value> = if inline {
        serde_json::from_str(raw)
    } else {
        let path = cwd.join(raw);
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .map_err(|_| invalid_settings())?;
        if !file.metadata().is_ok_and(|meta| meta.is_file()) {
            return Err(invalid_settings());
        }
        serde_json::from_reader(std::io::BufReader::new(file))
    }
    .map_err(|_| invalid_settings())?;
    // Claude anchors /path permission rules at the settings file's parent.
    // Keep the original path and never put the contents of a file on argv.
    let value = match settings.get("crossSessionInbound") {
        Some(Value::String(choice)) if matches!(choice.as_str(), "accept" | "hold" | "refuse") => {
            Cow::Borrowed(raw)
        }
        None if inline => {
            settings.insert("crossSessionInbound".into(), json!("refuse"));
            Cow::Owned(Value::Object(settings).to_string())
        }
        _ => {
            return Err(CliError::usage(
                "invalid-claude-settings",
                "set crossSessionInbound in the final Claude --settings source to refuse (drop peer messages), hold (queue them until accepted), or accept (deliver them)",
                None,
            ));
        }
    };
    if let Some(provider) = run_provider {
        validate_run_source(provider, cwd, &value)?;
    }
    let Cow::Owned(merged) = value else {
        return Ok(Cow::Borrowed(args));
    };
    let mut launch = args.to_vec();
    launch[slot] = format!("{prefix}{merged}");
    Ok(Cow::Owned(launch))
}

// Claude Code 2.1.354 silently drops an invalid source in print mode.
// Its read-only doctor validates the entire source but exits zero even on
// errors. Require a complete report and prove this binary reports errors
// with a negative control before trusting the absence of a diagnostic.
fn validate_run_source(provider: &Path, cwd: &Path, source: &str) -> Result<(), CliError> {
    let unverified = || {
        CliError::usage(
            "invalid-claude-settings",
            "cannot validate Claude --settings for run. Check the source with claude doctor",
            None,
        )
    };
    let home = tempfile::tempdir().map_err(|_| unverified())?;
    let reports_invalid = |value: &str| {
        let mut command = Command::new(provider);
        command
            .current_dir(cwd)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home.path())
            .env("CLAUDE_CONFIG_DIR", home.path())
            .env("TMPDIR", home.path())
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .args(["--setting-sources", "", "--settings", value, "doctor"]);
        let output = crate::run_output_with_timeout_and_strict_cap(
            command,
            Duration::from_secs(10),
            64 * 1024,
        )
        .map_err(|_| unverified())?;
        let report = std::str::from_utf8(&output.stdout).map_err(|_| unverified())?;
        if !output.status.success()
            || !output.stderr.is_empty()
            || !report.starts_with("Claude Code doctor\n")
            || !report
                .trim_end()
                .ends_with("run /doctor in a Claude Code session on this machine.")
        {
            return Err(unverified());
        }
        Ok(report.lines().any(|line| line == "Invalid settings"))
    };
    if !reports_invalid(r#"{"model":123}"#)? || reports_invalid(source)? {
        return Err(unverified());
    }
    Ok(())
}

#[cfg(test)]
mod tests;

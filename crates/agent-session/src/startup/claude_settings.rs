//! Apply Claude Code 2.1.224+ inbound policy only to the child invocation.
use crate::{CliError, SessionRecord, write_private_file};
use serde_json::{Map, Value, json};
use std::{borrow::Cow, fs, os::unix::fs::OpenOptionsExt, path::Path};

fn invalid_settings() -> CliError {
    CliError::usage(
        "invalid-claude-settings",
        "provide the final Claude --settings value as a JSON object or a readable JSON object file",
        None,
    )
}

pub(crate) fn launch_args<'a>(
    state: &Path,
    record: &SessionRecord,
    args: &'a [String],
) -> Result<Cow<'a, [String]>, CliError> {
    if record.agent != "claude" {
        return Ok(Cow::Borrowed(args));
    }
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
        let path = Path::new(&record.cwd).join(raw);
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
    match settings.get("crossSessionInbound") {
        Some(Value::String(choice)) if matches!(choice.as_str(), "accept" | "hold" | "refuse") => {
            return Ok(Cow::Borrowed(args));
        }
        Some(_) => return Err(invalid_settings()),
        None => {}
    }
    settings.insert("crossSessionInbound".into(), json!("refuse"));
    let merged = Value::Object(settings).to_string();
    // Never put file contents on argv. Resume re-reads the caller's original
    // file and replaces only this session's private launch copy.
    let value = if inline {
        merged
    } else {
        let path = state
            .join("sessions")
            .join(&record.id)
            .join("claude-launch-settings.json");
        write_private_file(&path, merged.as_bytes())?;
        path.into_os_string()
            .into_string()
            .map_err(|_| invalid_settings())?
    };
    let mut launch = args.to_vec();
    launch[slot] = format!("{prefix}{value}");
    Ok(Cow::Owned(launch))
}

#[cfg(test)]
mod tests;

//! Carry provider choices into the next launch without replaying display defaults.
use super::{ModelSettings, SessionRecord, effort_label, model_label};

pub(crate) fn apply(record: &mut SessionRecord) {
    let codex = record.agent == "codex";
    if !codex && record.agent != "claude" {
        return;
    }
    let Some(stored) = ModelSettings::stored(record) else {
        return;
    };
    let launch = ModelSettings::from_launch(&record.agent, &record.agent_args);
    let model = stored["model"]
        .as_str()
        .filter(|_| stored["model_selected"] == true)
        .and_then(model_label);
    let effort = stored["reasoning_effort"].as_str().and_then(effort_label);
    if let Some(model) = model.filter(|v| Some(v) != launch.model.as_ref()) {
        let configured = codex && replace_config(&mut record.agent_args, "model", &model);
        replace_option(
            &mut record.agent_args,
            &["--model", "-m"],
            &model,
            codex,
            !configured,
        );
    }
    if let Some(effort) = effort.filter(|v| Some(v) != launch.reasoning_effort.as_ref()) {
        if codex {
            if !replace_config(&mut record.agent_args, "model_reasoning_effort", &effort) {
                record
                    .agent_args
                    .extend(["-c".into(), format!("model_reasoning_effort=\"{effort}\"")]);
            }
        } else {
            replace_option(&mut record.agent_args, &["--effort"], &effort, false, true);
        }
    }
}

fn replace_option(
    args: &mut Vec<String>,
    flags: &[&str],
    value: &str,
    attached: bool,
    insert: bool,
) {
    let end = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    for i in (0..end).rev() {
        let arg = &args[i];
        if flags.contains(&arg.as_str()) && i + 1 < end {
            args[i + 1] = value.into();
            return;
        }
        if let Some((flag, _)) = arg.split_once('=')
            && flags.contains(&flag)
        {
            args[i] = format!("{flag}={value}");
            return;
        }
        if attached && arg.starts_with("-m") && arg.len() > 2 {
            args[i] = format!("-m{value}");
            return;
        }
    }
    if insert {
        args.splice(end..end, [flags[0].into(), value.into()]);
    }
}

fn replace_config(args: &mut [String], name: &str, value: &str) -> bool {
    for i in (0..args.len()).rev() {
        let arg = &args[i];
        let prefix = if i > 0 && matches!(args[i - 1].as_str(), "-c" | "--config") {
            ""
        } else if let Some(prefix) = ["--config=", "-c=", "-c"]
            .into_iter()
            .find(|p| arg.starts_with(p))
        {
            prefix
        } else {
            continue;
        };
        if arg[prefix.len()..]
            .split_once('=')
            .is_some_and(|(key, _)| key.trim() == name)
        {
            args[i] = format!("{prefix}{name}=\"{value}\"");
            return true;
        }
    }
    false
}

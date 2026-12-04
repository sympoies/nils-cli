//! Gate a multi-line paste inside the tmux server command queue.
use crate::{CliError, run_output_with_timeout_and_strict_cap};
use serde_json::json;
use std::{path::Path, process::Command, time::Duration};

pub(super) fn paste(
    tmux: &Path,
    buffer: &str,
    target: &str,
    timeout: Duration,
) -> Result<(), CliError> {
    let safe = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.:".contains(&c))
    };
    if !safe(buffer) || !safe(target) {
        return Err(CliError::runtime(
            "send-multiline-target-unverifiable",
            "multi-line paste target cannot be verified",
            Some(
                json!({"stage":"admission", "pasted":false, "submitted":false, "dispatched":false}),
            ),
        ));
    }
    let command =
        format!("paste-buffer -p -r -d -b {buffer} -t {target} ; display-message -p pasted");
    let mut tmux_command = Command::new(tmux);
    tmux_command.args([
        "if-shell",
        "-F",
        "-t",
        target,
        "#{bracket_paste_flag}",
        &command,
        "display-message -p unavailable",
    ]);
    let output =
        run_output_with_timeout_and_strict_cap(tmux_command, timeout, 1024).map_err(|_| {
            CliError::runtime(
                "send-multiline-paste-unobservable",
                "multi-line paste could not be verified; inspect the composer before retrying",
                None,
            )
        })?;
    if output.status.success() && output.stdout == b"pasted\n" {
        return Ok(());
    }
    if output.status.success() && output.stdout == b"unavailable\n" {
        return Err(CliError::runtime(
            "send-bracketed-paste-unavailable",
            "enable bracketed paste or send one line",
            Some(
                json!({"stage":"admission", "pasted":false, "submitted":false, "dispatched":false}),
            ),
        ));
    }
    Err(CliError::runtime(
        "send-multiline-paste-unobservable",
        "multi-line paste could not be verified; inspect the composer before retrying",
        None,
    ))
}

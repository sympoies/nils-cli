//! Capture logical rows, physical rows and cursor in one tmux command queue.
use crate::{PANE_OBSERVATION_MAX_OUTPUT_BYTES, run_output_with_timeout_and_strict_cap};
use std::{path::Path, process::Command, time::Duration};

pub(super) fn capture(
    tmux: &Path,
    target: &str,
    timeout: Duration,
) -> Option<(String, String, (usize, usize))> {
    let marker = format!("nils-multiline-{}", uuid::Uuid::new_v4());
    let mut command = Command::new(tmux);
    command.args([
        "capture-pane",
        "-p",
        "-e",
        "-N",
        "-T",
        "-J",
        "-t",
        target,
        ";",
        "display-message",
        "-p",
        "-t",
        target,
        &marker,
        ";",
        "capture-pane",
        "-p",
        "-e",
        "-N",
        "-T",
        "-t",
        target,
        ";",
        "display-message",
        "-p",
        "-t",
        target,
        &marker,
        ";",
        "display-message",
        "-p",
        "-t",
        target,
        "#{cursor_x} #{cursor_y}",
    ]);
    let output =
        run_output_with_timeout_and_strict_cap(command, timeout, PANE_OBSERVATION_MAX_OUTPUT_BYTES)
            .ok()?;
    if !output.status.success() {
        return None;
    }
    let output = String::from_utf8(output.stdout).ok()?;
    let delimiter = format!("\n{marker}\n");
    let mut parts = output.split(&delimiter);
    let logical = parts.next()?.to_owned();
    let physical = parts.next()?.to_owned();
    let mut coordinates = parts.next()?.split_whitespace();
    let cursor = (
        coordinates.next()?.parse().ok()?,
        coordinates.next()?.parse().ok()?,
    );
    if coordinates.next().is_some() || parts.next().is_some() {
        return None;
    }
    Some((logical, physical, cursor))
}

mod verify;
pub(super) use verify::check_until_pane_visible;
pub(crate) use verify::{capture_joined, readable_conflict, verify_claude_before_enter};

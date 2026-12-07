//! Observe the exact current glance target in one tmux command queue.
use super::*;
use crate::tmux_inventory::serve::{COMMAND_TIMEOUT, IDENTITY_FORMAT, PaneIdentity};

const MAX_CAPTURE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone)]
pub(in crate::glance) enum Observation {
    Running {
        identity: PaneIdentity,
        tail: String,
        activity: Option<String>,
    },
    Stopped,
    Unavailable,
    CaptureFailed,
}

impl Observation {
    pub(in crate::glance) fn status(&self) -> &'static str {
        match self {
            Self::Running { .. } => "running",
            Self::Stopped => "stopped",
            Self::Unavailable | Self::CaptureFailed => "unknown",
        }
    }

    pub(in crate::glance) fn pane(self) -> (String, Option<String>) {
        match self {
            Self::Running { tail, activity, .. } => (tail, activity),
            _ => (String::new(), None),
        }
    }
}

pub(super) fn observe(tmux: &Path, session: &str, lines: usize) -> Observation {
    let target = format!("={session}:");
    let format = format!("{IDENTITY_FORMAT}|#{{window_activity}}");
    let mut command = ProcessCommand::new(tmux);
    command.env("LC_ALL", "C").args([
        "display-message",
        "-p",
        "-t",
        &target,
        &format,
        ";",
        "capture-pane",
        "-p",
        "-t",
        &target,
        "-S",
        &format!("-{}", lines.max(1)),
    ]);
    let output =
        match run_output_with_timeout_and_strict_cap(command, COMMAND_TIMEOUT, MAX_CAPTURE_BYTES) {
            Ok(output) => output,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::InvalidData
                ) =>
            {
                return Observation::CaptureFailed;
            }
            Err(_) => return Observation::Unavailable,
        };

    let raw = String::from_utf8_lossy(&output.stdout);
    let observed = raw.split_once('\n').and_then(|(header, pane)| {
        let (identity, activity) = header.rsplit_once('|')?;
        let fields: Vec<_> = identity.split('|').collect();
        let identity = PaneIdentity::parse(fields.try_into().ok()?)?;
        let activity =
            parse_tmux_window_activity_seconds(activity).and_then(format_tmux_window_activity);
        Some((identity, pane, activity))
    });
    match observed {
        Some((identity, pane, activity)) if output.status.success() => Observation::Running {
            identity,
            tail: tail_lines(&strip_trailing_blank_lines(pane), lines),
            activity,
        },
        Some(_) => Observation::CaptureFailed,
        None if tmux_output_reports_absent(&output) => Observation::Stopped,
        None if output.status.success() => Observation::CaptureFailed,
        None => Observation::Unavailable,
    }
}

pub(super) fn capture_error(record: &SessionRecord) -> CliError {
    CliError::runtime(
        "tmux-capture-failed",
        "tmux capture-pane failed",
        Some(json!({ "tmux_session": record.tmux_session })),
    )
}

//! Bounded tmux batches reduce guard subprocess round trips.
use crate::{PANE_OBSERVATION_MAX_OUTPUT_BYTES, run_output_with_timeout_and_strict_cap};
use std::{io, path::Path, process::Command, time::Duration};

pub(super) const IDENTITY_KEYS: [&str; 3] = [
    "AGENT_SESSION_ID",
    "AGENT_SESSION_STATE_DIR",
    "AGENT_SESSION_RUNTIME_ID",
];
const IDENTITY_CAP: usize = 16384;

/// How an identity check reads the three values from tmux.
#[derive(Clone, Copy)]
pub(super) enum IdentityRead {
    /// One client for each value.
    Single,
    /// One client; an answer without three usable values is a refusal.
    Batch,
    /// One client; the first unusable value names the refusal, as it does
    /// for single reads.
    OrderedBatch,
}

impl super::Admission<'_> {
    pub(super) fn unobserved_composer(
        &self,
        reason: crate::send_submit::Unobserved,
        stage: &str,
    ) -> crate::CliError {
        unobserved_composer(
            self.record,
            reason,
            stage,
            stage == "submit" && self.verify_composer,
        )
    }
}

pub(super) fn unobserved_composer(
    record: &crate::SessionRecord,
    reason: crate::send_submit::Unobserved,
    stage: &str,
    pasted: bool,
) -> crate::CliError {
    use crate::send_submit::Unobserved;
    let message = match reason {
        Unobserved::PastePlaceholder => "composer contains a paste placeholder",
        Unobserved::RegionNotSingleRow => {
            "multi-row composer cannot be read exactly; send or clear the draft first"
        }
        _ => "composer content cannot be observed exactly",
    };
    let mut error = super::refusal(
        record,
        "send-composer-unobservable",
        message,
        "empty_composer",
        stage,
        pasted,
    );
    error.0.details.as_mut().expect("guard details")["observation"] =
        serde_json::json!(reason.as_str());
    error
}

fn identity_command(tmux: &Path, session: &str) -> Command {
    let mut command = Command::new(tmux);
    for (i, key) in IDENTITY_KEYS.iter().enumerate() {
        if i > 0 {
            command.arg(";");
        }
        command.args(["show-environment", "-t", session, key]);
    }
    command
}

/// The identity values that one client printed, in the order of
/// `IDENTITY_KEYS`, up to the first one that is not usable. tmux stops at a
/// variable that is not set, after it printed the ones before it.
pub(super) fn leading_identity_values(
    tmux: &Path,
    session: &str,
    timeout: Duration,
) -> io::Result<Vec<String>> {
    #[cfg(all(test, target_os = "linux"))]
    if let Some(answer) =
        crate::restart::test_control::leading_identity_values(tmux, IDENTITY_KEYS, timeout)
    {
        return answer;
    }
    let mut command = identity_command(tmux, session);
    // The locale of the single read, so that both see the same characters.
    command.env("LC_ALL", "C");
    let output = run_output_with_timeout_and_strict_cap(command, timeout, IDENTITY_CAP)?;
    let text = String::from_utf8(output.stdout).unwrap_or_default();
    let mut values: Vec<_> = text
        .lines()
        .zip(IDENTITY_KEYS)
        .map_while(|(row, key)| row.strip_prefix(&format!("{key}=")).map(str::to_string))
        .collect();
    // Three values prove the identity. Accept them only from a client that
    // succeeded and printed nothing else.
    if !output.status.success() || text.lines().count() != IDENTITY_KEYS.len() {
        values.truncate(IDENTITY_KEYS.len() - 1);
    }
    Ok(values)
}

pub(super) fn environment(tmux: &Path, session: &str, timeout: Duration) -> Option<[String; 3]> {
    let command = identity_command(tmux, session);
    let output = run_output_with_timeout_and_strict_cap(command, timeout, IDENTITY_CAP).ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let rows: Vec<_> = text.lines().collect();
    if rows.len() != 3 {
        return None;
    }
    let mut values = Vec::new();
    for (row, key) in rows.into_iter().zip(IDENTITY_KEYS) {
        values.push(row.strip_prefix(&format!("{key}="))?.to_string());
    }
    values.try_into().ok()
}

pub(super) fn pane_and_cursor(
    tmux: &Path,
    target: &str,
    timeout: Duration,
) -> Option<(String, (usize, usize))> {
    let mut command = Command::new(tmux);
    command.args([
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
        "#{cursor_x} #{cursor_y}",
    ]);
    let output =
        run_output_with_timeout_and_strict_cap(command, timeout, PANE_OBSERVATION_MAX_OUTPUT_BYTES)
            .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let (pane, cursor) = text.trim_end_matches('\n').rsplit_once('\n')?;
    let mut coordinates = cursor.split_whitespace();
    let x = coordinates.next()?.parse().ok()?;
    let y = coordinates.next()?.parse().ok()?;
    if coordinates.next().is_some() {
        return None;
    }
    Some((pane.to_string(), (x, y)))
}

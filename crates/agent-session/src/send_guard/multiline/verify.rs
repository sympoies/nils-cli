//! Classify Claude composer evidence immediately before Enter.
use super::*;
use crate::{CliError, send_submit};

pub(crate) fn capture_joined(tmux: &Path, target: &str, timeout: Duration) -> Option<String> {
    #[cfg(all(test, target_os = "linux"))]
    if let Some(pane) = crate::restart::test_control::capture(tmux) {
        return pane;
    }
    let mut command = Command::new(tmux);
    command.args(["capture-pane", "-p", "-e", "-N", "-T", "-J", "-t", target]);
    let output =
        run_output_with_timeout_and_strict_cap(command, timeout, PANE_OBSERVATION_MAX_OUTPUT_BYTES)
            .ok()?;
    output.status.success().then_some(())?;
    String::from_utf8(output.stdout).ok()
}

/// Either pane read can veto Enter. Only a caller that proved an empty
/// composer before this paste can permit an unobserved first submission.
pub(crate) fn verify_claude_before_enter(
    joined: Option<&str>,
    physical: Option<&str>,
    pasted: &str,
    allow_unobserved: bool,
    prove_marker: impl FnOnce(&str) -> bool,
) -> Result<bool, CliError> {
    use send_submit::{
        Unobserved, claude_composer_has_dialog, claude_paste_placeholder, composer_holds,
        direct_composer_observation, has_claude_paste_placeholder,
    };

    let mismatch = || {
        CliError::runtime(
            "send-composer-mismatch",
            "Claude composer does not match the pasted prompt",
            None,
        )
    };
    let unavailable = || {
        CliError::runtime(
            "send-composer-unobservable",
            "Claude composer could not be verified before Enter",
            None,
        )
    };
    if physical
        .into_iter()
        .chain(joined)
        .any(claude_composer_has_dialog)
    {
        return Err(mismatch());
    }
    if physical
        .into_iter()
        .chain(joined)
        .any(has_claude_paste_placeholder)
    {
        let label = joined
            .and_then(claude_paste_placeholder)
            .ok_or_else(mismatch)?;
        if physical.is_some_and(|pane| claude_paste_placeholder(pane).as_ref() != Some(&label))
            || !prove_marker(&label)
        {
            return Err(mismatch());
        }
        return Ok(true);
    }
    let single_row_conflict = |input: &str| {
        !input.is_empty() && !composer_holds("claude", input, pasted.trim_end_matches(['\r', '\n']))
    };
    if physical
        .and_then(|pane| direct_composer_observation("claude", pane).ok())
        .is_some_and(|input| single_row_conflict(&input))
    {
        return Err(mismatch());
    }
    if let Some(joined) = joined {
        match direct_composer_observation("claude", joined) {
            Ok(input) if !input.is_empty() && composer_holds("claude", &input, pasted) => {
                return Ok(true);
            }
            Ok(input) if single_row_conflict(&input) => return Err(mismatch()),
            Err(Unobserved::RegionNotSingleRow) => {
                if let Some(input) = send_submit::claude_joined_input(joined) {
                    if composer_holds("claude", &input, pasted) {
                        return Ok(true);
                    }
                    if !could_be_drawn_wrap(&input, pasted) {
                        return Err(mismatch());
                    }
                }
            }
            _ => {}
        }
    }
    if allow_unobserved {
        Ok(false)
    } else {
        Err(unavailable())
    }
}

fn could_be_drawn_wrap(input: &str, pasted: &str) -> bool {
    // Only a rendered row boundary can obscure whitespace. Preserve the
    // characters inside each visible row, including spaces between words.
    let mut remaining = pasted;
    for (index, row) in input.split('\n').enumerate() {
        let row = if index == 0 { row } else { row.trim_start() };
        let Some(suffix) = remaining.strip_prefix(row.trim_end()) else {
            return false;
        };
        remaining = suffix.trim_start();
    }
    remaining.is_empty()
}

impl crate::send_guard::Admission<'_> {
    pub(crate) fn verify_claude_submit(
        &self,
        pasted: &str,
        physical: Option<&str>,
        proven_marker: Option<&str>,
        allow_unobserved: bool,
        stage: &str,
    ) -> Result<bool, CliError> {
        self.identity(stage)?;
        self.idle(stage)?;
        let joined = capture_joined(
            self.tmux_bin,
            &format!("{}:0.0", self.record.tmux_session),
            self.timeout(stage)?,
        );
        let verified = verify_claude_before_enter(
            joined.as_deref(),
            physical,
            pasted,
            allow_unobserved,
            |label| proven_marker == Some(label),
        )
        .map_err(|error| self.refusal(error.code(), error.message(), "composer", stage))?;
        self.idle(stage)?;
        self.identity(stage)?;
        Ok(verified)
    }
}

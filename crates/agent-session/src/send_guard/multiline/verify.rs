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

#[derive(Clone, Copy)]
pub(crate) enum UnobservedSubmit {
    Refuse,
    VerifiedByAdmission,
    AllowFirstStructured,
}

/// Either pane read can veto Enter. Ordinary guarded sends can carry
/// exact input proof from their admission, including a wrapped cursor proof.
pub(crate) fn verify_claude_before_enter(
    joined: Option<&str>,
    physical: Option<&str>,
    pasted: &str,
    unobserved: UnobservedSubmit,
    prove_marker: impl FnOnce(&str) -> bool,
) -> Result<bool, CliError> {
    use send_submit::{
        claude_composer_has_dialog, claude_paste_placeholder, composer_holds,
        has_claude_paste_placeholder,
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
    let conflicts = |input: &str, multiple_rows| {
        !input.is_empty()
            && !composer_holds("claude", input, pasted)
            && if multiple_rows {
                !could_be_drawn_wrap(input, pasted)
            } else {
                !composer_holds("claude", input, pasted.trim_end_matches(['\r', '\n']))
            }
    };
    if physical
        .and_then(composer_input)
        .is_some_and(|(input, multiple_rows)| conflicts(&input, multiple_rows))
    {
        return Err(mismatch());
    }
    if let Some((input, multiple_rows)) = joined.and_then(composer_input) {
        if !input.is_empty() && composer_holds("claude", &input, pasted) {
            return Ok(true);
        }
        if input.is_empty() && matches!(unobserved, UnobservedSubmit::VerifiedByAdmission) {
            return Err(mismatch());
        }
        if conflicts(&input, multiple_rows) {
            return Err(mismatch());
        }
    }
    match unobserved {
        UnobservedSubmit::Refuse => Err(unavailable()),
        UnobservedSubmit::VerifiedByAdmission => Ok(true),
        UnobservedSubmit::AllowFirstStructured => Ok(false),
    }
}

fn composer_input(pane: &str) -> Option<(String, bool)> {
    match send_submit::direct_composer_observation("claude", pane) {
        Ok(input) => Some((input, false)),
        Err(send_submit::Unobserved::RegionNotSingleRow) => {
            send_submit::claude_joined_input(pane).map(|input| (input, true))
        }
        Err(_) => None,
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
        unobserved: UnobservedSubmit,
        stage: &str,
    ) -> Result<bool, CliError> {
        // Keep the shared check within the existing wrapped proof budget.
        let batched = matches!(unobserved, UnobservedSubmit::VerifiedByAdmission);
        self.identity_with(stage, batched)?;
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
            unobserved,
            |label| proven_marker == Some(label),
        )
        .map_err(|error| self.refusal(error.code(), error.message(), "composer", stage))?;
        self.idle(stage)?;
        self.identity_with(stage, batched)?;
        Ok(verified)
    }
}

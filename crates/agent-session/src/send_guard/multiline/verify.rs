//! Require positive Claude composer evidence immediately before Enter.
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

/// The joined read must positively match. A physical read can veto the
/// match, but cannot replace a failed joined read.
pub(crate) fn verify_claude_before_enter(
    joined: Option<&str>,
    physical: Option<&str>,
    pasted: &str,
    prove_marker: impl FnOnce(&str) -> bool,
) -> Result<(), CliError> {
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
    let joined = joined.ok_or_else(unavailable)?;
    if physical
        .into_iter()
        .chain([joined])
        .any(has_claude_paste_placeholder)
    {
        let label = claude_paste_placeholder(joined).ok_or_else(mismatch)?;
        if physical.is_some_and(|pane| claude_paste_placeholder(pane).as_ref() != Some(&label))
            || !prove_marker(&label)
        {
            return Err(mismatch());
        }
        return Ok(());
    }
    let input = match direct_composer_observation("claude", joined) {
        Ok(input) => input,
        Err(Unobserved::RegionNotSingleRow) => {
            send_submit::claude_joined_input(joined).ok_or_else(unavailable)?
        }
        Err(_) => return Err(unavailable()),
    };
    if input.is_empty() {
        return Err(unavailable());
    }
    if !composer_holds("claude", &input, pasted)
        || physical
            .and_then(|pane| direct_composer_observation("claude", pane).ok())
            .is_some_and(|physical_input| {
                !physical_input.is_empty() && !composer_holds("claude", &physical_input, pasted)
            })
    {
        return Err(mismatch());
    }
    Ok(())
}

impl crate::send_guard::Admission<'_> {
    pub(crate) fn verify_claude_submit(
        &self,
        pasted: &str,
        physical: Option<&str>,
        proven_marker: Option<&str>,
        stage: &str,
    ) -> Result<(), CliError> {
        self.identity(stage)?;
        self.idle(stage)?;
        let joined = capture_joined(
            self.tmux_bin,
            &format!("{}:0.0", self.record.tmux_session),
            self.timeout(stage)?,
        );
        verify_claude_before_enter(joined.as_deref(), physical, pasted, |label| {
            proven_marker == Some(label)
        })
        .map_err(|error| self.refusal(error.code(), error.message(), "composer", stage))?;
        self.idle(stage)?;
        self.identity(stage)
    }
}

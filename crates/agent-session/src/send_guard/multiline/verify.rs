//! Classify Claude composer evidence immediately before Enter.
use super::*;
use crate::{CliError, send_guard::IdentityRead, send_submit};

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

/// Return whether the joined input proves the paste. Only the first Enter
/// after empty admission can proceed without that proof. Both reads can veto it.
pub(crate) fn verify_claude_before_enter(
    joined: Option<&str>,
    physical: Option<&str>,
    pasted: &str,
    first_enter: bool,
    known: &mut Option<String>,
    prove_placeholder: impl FnOnce(&str) -> bool,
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
    let panes = physical.into_iter().chain(joined);
    if panes.clone().any(claude_composer_has_dialog) {
        return Err(mismatch());
    }
    if known.is_some() || panes.clone().any(has_claude_paste_placeholder) {
        // A marker is never an unreadable paste. Bind its label across reads
        // and retries, then prove the complete atomic input before each Enter.
        let label = joined
            .and_then(claude_paste_placeholder)
            .ok_or_else(mismatch)?;
        if known.as_ref().is_some_and(|before| before != &label)
            || physical.is_some_and(|pane| claude_paste_placeholder(pane).as_ref() != Some(&label))
        {
            return Err(mismatch());
        }
        *known = Some(label.clone());
        return prove_placeholder(&label)
            .then_some(true)
            .ok_or_else(mismatch);
    }
    let conflicts = |input: &str| {
        !input.is_empty()
            && !composer_holds("claude", input, pasted)
            && if input.contains('\n') {
                !could_be_drawn_wrap(input, pasted)
            } else {
                !composer_holds("claude", input, pasted.trim_end_matches(['\r', '\n']))
            }
    };
    if physical
        .and_then(composer_input)
        .is_some_and(|(input, _)| conflicts(&input))
    {
        return Err(mismatch());
    }
    if let Some((input, complete)) = joined.and_then(composer_input) {
        if complete && !input.is_empty() && composer_holds("claude", &input, pasted) {
            return Ok(true);
        }
        if conflicts(&input) {
            return Err(mismatch());
        }
    }
    if first_enter {
        Ok(false)
    } else {
        Err(CliError::runtime(
            "send-composer-unobservable",
            "Claude composer could not be verified before retry",
            None,
        ))
    }
}

fn composer_input(pane: &str) -> Option<(String, bool)> {
    match send_submit::direct_composer_observation("claude", pane) {
        Ok(input) => Some((input, true)),
        Err(send_submit::Unobserved::RegionNotSingleRow) => {
            send_submit::claude_rendered_input(pane)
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
        first_enter: bool,
        known: &mut Option<String>,
    ) -> Result<bool, CliError> {
        let stage = "submit";
        let boundary = if self.args.expected_idle_ready_boundary.is_some() {
            match self.check_first_submit(pasted, false) {
                Err(error) if first_enter && error.code() == "send-composer-unobservable" => {
                    Some(error)
                }
                result => {
                    result?;
                    None
                }
            }
        } else {
            None
        };
        self.identity_with(stage, IdentityRead::Batch)?;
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
            first_enter,
            known,
            |label| self.prove_placeholder(label),
        )
        .map_err(|error| self.refusal(error.code(), error.message(), "composer", stage))?;
        if verified && let Some(error) = boundary {
            return Err(error);
        }
        self.idle(stage)?;
        self.identity_with(stage, IdentityRead::Batch)?;
        Ok(verified)
    }
}

#[test]
fn ambiguous_paragraph_can_veto_but_never_authorize_a_retry() {
    let pane = "────────────────────\n❯ first\n  \n  second  line\n────────────────────\n";
    let verify = |text, first| {
        verify_claude_before_enter(Some(pane), None, text, first, &mut None, |_| unreachable!())
    };
    assert!(!verify("first\n\nsecond  line", true).unwrap());
    assert!(verify("first\n\nsecond  line", false).is_err());
    assert!(verify("first\n\nsecond line", true).is_err());
}

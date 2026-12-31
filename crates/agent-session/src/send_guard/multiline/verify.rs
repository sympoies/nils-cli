//! Classify Claude composer evidence immediately before Enter.
use super::*;
use crate::{CliError, send_guard::IdentityRead, send_submit};
use std::{thread, time::Instant};

const REREAD_INTERVAL: Duration = Duration::from_millis(200);
/// Time that rereading leaves for the last checks before Enter.
const ENTER_RESERVE: Duration = Duration::from_secs(1);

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
/// after empty admission can proceed without that proof. At least one pane
/// must be visible, and either read can veto the key.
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
    if panes.clone().all(|pane| pane.trim().is_empty()) {
        return Err(CliError::runtime(
            "send-composer-unobservable",
            "cannot rule out a Claude dialog before Enter",
            Some(serde_json::json!({"observation": send_submit::Unobserved::CaptureFailed})),
        ));
    }
    if panes
        .clone()
        .any(crate::conversation::unfollowed::fork_composer)
    {
        return Err(CliError::runtime(
            "conversation-switch-unfollowed",
            "Return to the main Claude conversation before sending",
            None,
        ));
    }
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
                after_drawn_rows(input, pasted) != Some("")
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

/// Repeat the check before the first Enter while no read shows a pane, until
/// `deadline` is near. `check` learns whether it must read the physical pane
/// again, and runs every other check anew, so a pane that appears late meets
/// the same vetoes.
pub(crate) fn check_until_pane_visible(
    deadline: Instant,
    mut check: impl FnMut(bool) -> Result<bool, CliError>,
) -> Result<bool, CliError> {
    let mut unseen = None;
    loop {
        let error = match (check(unseen.is_some()), unseen.take()) {
            (Err(error), _) if is_capture_failure(&error) => error,
            // The budget ended inside a repeat that had no pane to judge yet.
            (Err(error), Some(unseen)) if error.code() == "send-guard-observation-timeout" => {
                return Err(unseen);
            }
            (result, _) => return result,
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining <= ENTER_RESERVE + REREAD_INTERVAL {
            return Err(error);
        }
        unseen = Some(error);
        thread::sleep(REREAD_INTERVAL);
    }
}

fn is_capture_failure(error: &CliError) -> bool {
    error.code() == "send-composer-unobservable"
        && error.details().is_some_and(|details| {
            details["observation"] == send_submit::Unobserved::CaptureFailed.as_str()
        })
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

/// The text of `pasted` that the visible rows of `input` do not reach yet, or
/// `None` when a row does not match. Only a rendered row boundary can obscure
/// whitespace, so the characters inside each row, including spaces between
/// words, must match.
fn after_drawn_rows<'a>(input: &str, pasted: &'a str) -> Option<&'a str> {
    let mut remaining = pasted;
    for (index, row) in input.split('\n').enumerate() {
        let row = if index == 0 { row } else { row.trim_start() };
        remaining = remaining.strip_prefix(row.trim_end())?.trim_start();
    }
    Some(remaining)
}

/// Whether one read before Enter shows a confirmation control or input other
/// than the pasted prompt. Such a read ends the send, whatever later reads
/// show. An empty composer, a paste that is still arriving and a drawn wrap do
/// not. A lone paste marker is left to its ownership proof.
pub(crate) fn readable_conflict(pane: &str, pasted: &str) -> bool {
    use send_submit::{
        claude_composer_has_dialog, claude_paste_placeholder, composer_holds,
        has_claude_paste_placeholder,
    };

    if claude_composer_has_dialog(pane) {
        return true;
    }
    if has_claude_paste_placeholder(pane) {
        // A marker beside other input is never the pasted prompt.
        return claude_paste_placeholder(pane).is_none();
    }
    composer_input(pane).is_some_and(|(input, _)| {
        !composer_holds("claude", &input, pasted) && after_drawn_rows(&input, pasted).is_none()
    })
}

impl crate::send_guard::Admission<'_> {
    /// Remember a conflict shown by any read of this send, and report whether
    /// this read showed one.
    pub(crate) fn note_read(&self, pane: &str, pasted: &str) -> bool {
        let conflict = self.args.claude_structured_prompt && readable_conflict(pane, pasted);
        if conflict {
            self.args.composer_conflict.set(true);
        }
        conflict
    }

    pub(crate) fn refuse_seen_conflict(&self, stage: &str) -> Result<(), CliError> {
        if self.args.composer_conflict.get() {
            return Err(self.composer_conflict(stage));
        }
        Ok(())
    }

    pub(crate) fn composer_conflict(&self, stage: &str) -> CliError {
        self.refusal(
            "send-composer-mismatch",
            "Claude composer does not match the pasted prompt",
            "composer",
            stage,
        )
    }

    pub(crate) fn verify_claude_submit(
        &self,
        pasted: &str,
        physical: Option<&str>,
        first_enter: bool,
        known: &mut Option<String>,
    ) -> Result<bool, CliError> {
        if !first_enter {
            return self.verify_claude_panes(pasted, physical, false, known);
        }
        let mut physical = physical.map(str::to_owned);
        check_until_pane_visible(self.deadline, |reread| {
            if reread {
                physical = crate::capture_visible_pane_with_timeout(
                    self.tmux_bin,
                    &format!("{}:0.0", self.record.tmux_session),
                    self.timeout("submit")?,
                );
            }
            self.verify_claude_panes(pasted, physical.as_deref(), true, known)
        })
    }

    fn verify_claude_panes(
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
            |label| self.prove_placeholder(label, pasted),
        )
        .map_err(|error| {
            let mut refusal = self.refusal(error.code(), error.message(), "composer", stage);
            if let Some(reason) = error
                .details()
                .and_then(|details| details.get("observation"))
            {
                refusal.0.details.as_mut().expect("guard details")["observation"] = reason.clone();
            }
            refusal
        })?;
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

#[test]
fn only_other_input_is_a_readable_conflict() {
    let pane = |rows: &str| format!("────────────────────\n❯ {rows}\n────────────────────\n");
    let pasted = "first line\nsecond line";
    for rows in [
        "",
        "first li",
        "first line\n  sec",
        "first line\n  second line",
        "first\n  line\n  second line",
        "first\n  line\n  sec",
        "[Pasted text #1 +2 lines]",
    ] {
        assert!(!readable_conflict(&pane(rows), pasted), "{rows:?}");
    }
    for rows in [
        "other line\n  second line",
        "first line\n  second line added",
        "[Pasted text #1 +2 lines] added",
    ] {
        assert!(readable_conflict(&pane(rows), pasted), "{rows:?}");
    }
    let dialog = "Do you want to proceed?\n❯ 1. Yes\n  2. No\nEsc to cancel\n";
    assert!(readable_conflict(dialog, pasted));
}

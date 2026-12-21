//! Compare a pasted Claude prompt against a logical tmux capture.
use super::*;

pub(crate) fn capture_joined(tmux: &Path, target: &str, timeout: Duration) -> Option<String> {
    let mut command = Command::new(tmux);
    command.args(["capture-pane", "-p", "-e", "-N", "-T", "-J", "-t", target]);
    let output =
        run_output_with_timeout_and_strict_cap(command, timeout, PANE_OBSERVATION_MAX_OUTPUT_BYTES)
            .ok()?;
    output.status.success().then_some(())?;
    String::from_utf8(output.stdout).ok()
}

pub(crate) enum BeforeEnter {
    Proceed { observed: bool },
    Mismatch,
}

/// A multi-row capture may include Claude's own word breaks and indentation
/// even after tmux joins terminal wraps. Only visible text that cannot be a
/// rendering of the paste establishes a mismatch.
pub(crate) fn verify_before_enter(baseline: Option<&str>, pasted: &str) -> BeforeEnter {
    use crate::send_submit::{self, Unobserved};

    let Some(pane) = baseline else {
        return BeforeEnter::Proceed { observed: false };
    };
    if send_submit::claude_composer_has_dialog(pane)
        || send_submit::has_claude_paste_placeholder(pane)
    {
        return BeforeEnter::Mismatch;
    }
    let (input, wrapped) = match send_submit::direct_composer_observation("claude", pane) {
        Ok(input) => (input, false),
        Err(Unobserved::RegionNotSingleRow) => {
            let Some(input) = send_submit::claude_joined_input(pane) else {
                return BeforeEnter::Proceed { observed: false };
            };
            (input, true)
        }
        Err(_) => return BeforeEnter::Proceed { observed: false },
    };
    if send_submit::composer_holds("claude", &input, pasted) {
        // A joined multiline match permits Enter. The provider must still
        // acknowledge the send after the composer clears.
        return BeforeEnter::Proceed { observed: !wrapped };
    }
    let ambiguous = if wrapped {
        could_be_drawn_wrap(&input, pasted)
    } else {
        input.is_empty()
            || send_submit::composer_holds("claude", &input, pasted.trim_end_matches(['\r', '\n']))
    };
    if ambiguous {
        BeforeEnter::Proceed { observed: false }
    } else {
        BeforeEnter::Mismatch
    }
}

fn could_be_drawn_wrap(input: &str, pasted: &str) -> bool {
    // Only a rendered row boundary can obscure whitespace. Within a visible
    // row, keep every character, including spaces between words.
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
    pub(crate) fn verify_structured_submit(
        &self,
        pasted: &str,
        physical: Option<&str>,
        known_marker: Option<&str>,
    ) -> Result<bool, crate::CliError> {
        use crate::CliError;
        use crate::send_submit::{
            claude_composer_has_dialog, claude_paste_placeholder, has_claude_paste_placeholder,
        };
        let stage = "submit";
        self.identity(stage)?;
        self.idle(stage)?;
        let pane = capture_joined(
            self.tmux_bin,
            &format!("{}:0.0", self.record.tmux_session),
            self.timeout(stage)?,
        );
        let mismatch = || {
            self.refusal(
                "send-composer-mismatch",
                "composer no longer contains exactly the submitted text",
                "composer",
                stage,
            )
        };
        let physical_marker = physical.and_then(claude_paste_placeholder);
        let joined_marker = pane.as_deref().and_then(claude_paste_placeholder);
        for (view, marker) in [
            (physical, &physical_marker),
            (pane.as_deref(), &joined_marker),
        ] {
            if view.is_some_and(|view| {
                claude_composer_has_dialog(view)
                    || (marker.is_none() && has_claude_paste_placeholder(view))
            }) {
                return Err(mismatch());
            }
        }
        let verified = if let Some(label) = joined_marker
            .as_deref()
            .or(physical_marker.as_deref())
            .or(known_marker)
        {
            if [physical_marker.as_deref(), known_marker]
                .into_iter()
                .flatten()
                .any(|seen| seen != label)
                || (pane.is_some() && joined_marker.as_deref() != Some(label))
                || !self.prove_placeholder(label)
            {
                return Err(mismatch());
            }
            false
        } else {
            match verify_before_enter(pane.as_deref(), pasted) {
                BeforeEnter::Proceed { observed } => observed,
                BeforeEnter::Mismatch => return Err(mismatch()),
            }
        };
        self.idle(stage)?;
        self.identity(stage)?;
        Ok::<_, CliError>(verified)
    }
}

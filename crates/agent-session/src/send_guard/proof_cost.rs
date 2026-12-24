//! Refuse before pasting when a slow tmux cannot prove the paste in budget.
use super::{Admission, observation::IdentityRead};
use crate::{CliError, run_output_with_timeout_and_strict_cap};
use std::{process::Command, time::Instant};
use unicode_width::UnicodeWidthStr;

/// Display cells below which a paste fits one row of any usable pane and
/// needs no wrapped-paste proof. Characters are not cells: a wide character
/// takes two.
const SINGLE_ROW_CELLS: usize = 20;
/// Pane cells a one-row Claude prompt cannot use: the two-cell prompt and the
/// right margin before Claude wraps a word. A real 80-column composer kept 74
/// cells of text on its first row and wrapped a word that would have ended in
/// cell 77.
const PROMPT_ROW_RESERVED_CELLS: usize = 6;
/// tmux invocations a send may need after the gate: 37 measured on the clean
/// path for the paste, its proof, Enter and confirmation, when some identity
/// checks still took three invocations, times about 2.4 for
/// observation retries and because one measured round trip is one sample of a
/// latency that is unstable by definition. Cleanup of an unproven paste does
/// not draw on this budget; it measures its own (`clear.rs`).
const PROOF_ROUND_TRIPS: u32 = 90;

impl Admission<'_> {
    /// A wrapped Claude paste is proven with dozens of tmux round trips. On a
    /// saturated host that outlasts the budget, and the send then has to
    /// remove its own paste. Measure one real round trip first and refuse
    /// while nothing is pasted, so the caller can retry.
    pub(crate) fn require_affordable_proof(&self, text: &str) -> Result<(), CliError> {
        if self.record.agent != "claude"
            || !self.args.require_empty_composer
            || text.width() <= SINGLE_ROW_CELLS
        {
            return Ok(());
        }
        // A prompt that fits the first row of this pane is proven from one
        // capture, without the wrapped-paste proof this gate prices.
        if !text.contains('\n')
            && self
                .pane_width()
                .is_some_and(|width| text.width() + PROMPT_ROW_RESERVED_CELLS <= width)
        {
            return Ok(());
        }
        let started = Instant::now();
        // This read spawns one tmux process per value. A batch would be one
        // round trip, and the division below would price it at a third.
        self.identity_with("admission", IdentityRead::Single)?;
        let round_trip = started.elapsed() / 3;
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if round_trip.saturating_mul(PROOF_ROUND_TRIPS) > remaining {
            return Err(self.refusal(
                "send-guard-observation-timeout",
                "tmux is too slow to prove a wrapped paste within the budget; nothing was pasted, retry later",
                "observation",
                "admission",
            ));
        }
        Ok(())
    }

    /// The target pane's width in cells; `None` when tmux does not report it.
    fn pane_width(&self) -> Option<usize> {
        let target = format!("{}:0.0", self.record.tmux_session);
        let mut command = Command::new(self.tmux_bin);
        command.args(["display-message", "-p", "-t", &target, "#{pane_width}"]);
        let timeout = self.timeout("admission").ok()?;
        let output = run_output_with_timeout_and_strict_cap(command, timeout, 64).ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8(output.stdout).ok()?.trim().parse().ok()
    }
}

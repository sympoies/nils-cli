//! Refuse before pasting when a slow tmux cannot prove the paste in budget.
use super::Admission;
use crate::CliError;
use std::time::Instant;
use unicode_width::UnicodeWidthStr;

/// Display cells below which a paste fits one row of any usable pane and
/// needs no wrapped-paste proof. Characters are not cells: a wide character
/// takes two.
const SINGLE_ROW_CELLS: usize = 20;
/// tmux invocations a send may need after the gate: 37 measured on the clean
/// path for the paste, its proof, Enter and confirmation, times about 2.4 for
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
        let started = Instant::now();
        // One unbatched identity check spawns one tmux process per value.
        self.identity("admission")?;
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
}

//! Refuse before pasting when a slow tmux cannot prove the paste in budget.
use super::Admission;
use crate::CliError;
use std::time::Instant;

/// A paste this short fits one row of any usable pane and needs no wrap proof.
const SINGLE_ROW_CHARS: usize = 40;
/// tmux invocations of one wrapped-paste proof, its Enter and its confirmation.
const PROOF_ROUND_TRIPS: u32 = 40;

impl Admission<'_> {
    /// A wrapped Claude paste is proven with dozens of tmux round trips. On a
    /// saturated host that outlasts the budget, and a paste left unproven can
    /// not be cleaned up either. Measure one real round trip first and refuse
    /// while nothing is pasted, so the caller can retry.
    pub(crate) fn require_affordable_proof(&self, text: &str) -> Result<(), CliError> {
        if self.record.agent != "claude"
            || !self.args.require_empty_composer
            || text.chars().count() <= SINGLE_ROW_CHARS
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

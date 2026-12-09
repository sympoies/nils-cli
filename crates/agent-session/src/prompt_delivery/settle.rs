//! Wait for Claude's composer to finish rendering a pasted prompt.
use std::{thread, time::Duration};

/// Pause between composer reads while the rendering settles.
pub(super) const SETTLE_READ_INTERVAL: Duration = Duration::from_millis(100);
/// Reads allowed before the rendering is treated as unproven.
pub(super) const SETTLE_MAX_READS: usize = 20;

/// The rendering the prompt's own composer settles on, read before Enter.
///
/// `observe` proves one captured pane is this prompt's composer. A rendering is
/// returned only when two consecutive reads both pass that proof with identical
/// text, so a composer that is still filling or changing is never accepted. The
/// paste is not repeated here; the caller still submits through its own guard.
pub(super) fn settled_rendering(
    mut capture: impl FnMut() -> Option<String>,
    mut observe: impl FnMut(&str) -> Option<String>,
    interval: Duration,
    max_reads: usize,
) -> Option<String> {
    let mut previous: Option<String> = None;
    for read in 0..max_reads {
        if read > 0 {
            thread::sleep(interval);
        }
        let current = capture().and_then(|pane| observe(&pane));
        if current.is_some() && current == previous {
            return current;
        }
        previous = current;
    }
    None
}

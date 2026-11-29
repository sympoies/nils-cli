//! Spacing between polls while nothing about the checks changes.
//!
//! A wait on slow CI re-reads the same state for most of its life. The delay
//! starts at the configured interval and grows by half per unchanged poll up to
//! [`IDLE_CAP`]; any change in the aggregate state or in a check's state starts
//! it over. A check that finishes during an idle stretch is noticed at the end
//! of the current pause, which is at most [`IDLE_CAP`].
use std::time::Duration;

use crate::ops::pr_checks::PrChecksPayload;

/// Longest pause between polls while the checks are unchanged. A configured
/// interval above the cap is kept as is.
pub(crate) const IDLE_CAP: Duration = Duration::from_secs(120);

/// What "nothing changed" means: the aggregate state plus each check's state.
pub(super) fn fingerprint(snapshot: &PrChecksPayload) -> String {
    let mut out = String::from(snapshot.state);
    for check in &snapshot.checks {
        out.push('\n');
        out.push_str(&check.name);
        out.push('=');
        out.push_str(check.state);
    }
    out
}

/// Pause before the next poll after `unchanged_polls` consecutive polls that
/// observed the same fingerprint.
pub(crate) fn delay(interval: Duration, unchanged_polls: u32) -> Duration {
    let cap = IDLE_CAP.max(interval);
    let mut pause = interval;
    for _ in 0..unchanged_polls {
        if pause >= cap {
            break;
        }
        pause = pause.mul_f64(1.5);
    }
    pause.min(cap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn grows_by_half_per_unchanged_poll_up_to_the_cap() {
        let secs = |n| delay(Duration::from_secs(20), n).as_secs_f64();
        assert_eq!(secs(0), 20.0);
        assert_eq!(secs(1), 30.0);
        assert_eq!(secs(2), 45.0);
        assert_eq!(secs(3), 67.5);
        assert_eq!(secs(5), 120.0);
        assert_eq!(secs(500), 120.0);
    }

    #[test]
    fn an_interval_above_the_cap_is_never_shortened() {
        let long = Duration::from_secs(300);
        assert_eq!(delay(long, 0), long);
        assert_eq!(delay(long, 9), long);
    }
}

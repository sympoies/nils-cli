//! Backoff for provider rate-limit responses seen while polling checks.
//!
//! A throttled read is transient: failing the wait (or re-reading at the
//! fixed poll interval) only adds load to a budget that is already spent. The
//! delay honours a `Retry-After` / `X-RateLimit-Reset` hint (never shorter than
//! the poll interval) when the backend output carries one, and otherwise
//! doubles per consecutive throttled read.
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Upper bound for the computed (hint-less) exponential delay.
const MAX_BACKOFF: Duration = Duration::from_secs(300);

/// Delay before the next read after the `streak`-th consecutive throttled read
/// (1-based). `detail` is the backend stderr attached to the error.
pub(crate) fn delay(detail: Option<&str>, streak: u32, interval: Duration) -> Duration {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    delay_at(detail, streak, interval, now)
}

fn delay_at(detail: Option<&str>, streak: u32, interval: Duration, now_epoch: u64) -> Duration {
    if let Some(hint) = detail.and_then(|text| hint_secs(text, now_epoch)) {
        // A zero or already-past hint must not turn a persistent throttle into
        // a busy loop, so the poll interval is the shortest wait.
        return Duration::from_secs(hint).max(interval);
    }
    interval
        .saturating_mul(2u32.saturating_pow(streak.min(16)))
        .min(MAX_BACKOFF.max(interval))
}

fn hint_secs(detail: &str, now_epoch: u64) -> Option<u64> {
    let header = |name: &str| {
        detail.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().parse::<u64>().ok())
                .flatten()
        })
    };
    header("retry-after")
        .or_else(|| header("x-ratelimit-reset").map(|reset| reset.saturating_sub(now_epoch)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    const INTERVAL: Duration = Duration::from_secs(10);

    #[test]
    fn retry_after_wins_over_the_computed_delay() {
        let detail = "HTTP/2 403\nretry-after: 45\nx-ratelimit-reset: 2000";
        assert_eq!(
            delay_at(Some(detail), 3, INTERVAL, 1000),
            Duration::from_secs(45)
        );
    }

    #[test]
    fn rate_limit_reset_is_relative_to_now() {
        let detail = "X-RateLimit-Reset: 1090";
        assert_eq!(
            delay_at(Some(detail), 1, INTERVAL, 1000),
            Duration::from_secs(90)
        );
        // A reset already in the past, or `Retry-After: 0`, still waits one
        // poll interval so a persistent throttle cannot spin.
        assert_eq!(delay_at(Some(detail), 1, INTERVAL, 2000), INTERVAL);
        assert_eq!(delay_at(Some("Retry-After: 0"), 1, INTERVAL, 0), INTERVAL);
    }

    #[test]
    fn missing_or_unparseable_hints_fall_back_to_capped_doubling() {
        assert_eq!(delay_at(None, 1, INTERVAL, 0), Duration::from_secs(20));
        assert_eq!(
            delay_at(Some("Retry-After: soon"), 2, INTERVAL, 0),
            Duration::from_secs(40)
        );
        assert_eq!(delay_at(None, 30, INTERVAL, 0), MAX_BACKOFF);
        // The cap never shortens a longer configured interval.
        let long = Duration::from_secs(600);
        assert_eq!(delay_at(None, 1, long, 0), long);
    }
}

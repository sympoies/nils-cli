//! Claude drops input typed while it compacts its context. A structured prompt
//! waits for the pane to stop showing compaction instead of being pasted into it.
use super::*;

pub(crate) const IN_PROGRESS_CODE: &str = "claude-compaction-in-progress";

/// Longest a structured prompt waits for compaction to end. Past it the
/// prompt was never pasted, so the receipt is a retryable refusal.
const QUEUE_WAIT: Duration = Duration::from_secs(60);
pub(crate) const POLL_INTERVAL: Duration = Duration::from_millis(250);
/// The compaction status sits just above the composer; older transcript text
/// that quotes the phrase must not count.
const STATUS_REGION_LINES: usize = 12;
const STATUS_TEXT: &str = "Compacting conversation";
/// Transcript row markers. A spinner glyph precedes the live status instead.
const TRANSCRIPT_MARKERS: [char; 8] = ['●', '⏺', '❯', '>', '⎿', '│', '•', '-'];

#[cfg(test)]
thread_local! {
    static TEST_QUEUE_WAIT: std::cell::Cell<Duration> = const { std::cell::Cell::new(QUEUE_WAIT) };
}

pub(crate) fn queue_wait() -> Duration {
    #[cfg(test)]
    return TEST_QUEUE_WAIT.get();
    #[cfg(not(test))]
    QUEUE_WAIT
}

#[cfg(test)]
pub(crate) fn set_queue_wait_for_test(wait: Duration) {
    TEST_QUEUE_WAIT.set(wait);
}

pub(crate) fn pane_is_compacting(pane: &str) -> bool {
    let lines: Vec<&str> = pane.lines().collect();
    let start = lines.len().saturating_sub(STATUS_REGION_LINES);
    lines[start..].iter().any(|line| {
        let line = line.trim();
        let mut chars = line.chars();
        let text = match chars.next() {
            Some(glyph) if !glyph.is_alphanumeric() && !TRANSCRIPT_MARKERS.contains(&glyph) => {
                chars.as_str().trim_start()
            }
            _ => line,
        };
        text.starts_with(STATUS_TEXT)
    })
}

/// Raised before anything is pasted, under the same lock that fences the paste.
pub(crate) fn in_progress(id: &str) -> CliError {
    CliError::runtime(
        IN_PROGRESS_CODE,
        "the Claude session is compacting its context and cannot accept input yet; retry the prompt",
        Some(
            json!({"id": id, "guard": "compaction", "stage": "admission", "atomic": false,
            "pasted": false, "submitted": false, "safe_to_retry": true}),
        ),
    )
}

pub(crate) fn is_in_progress(error: &CliError) -> bool {
    error.code() == IN_PROGRESS_CODE
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPOSER: &str = "────────\n❯\u{a0}\n────────\n  ⏵⏵ bypass permissions on\n";

    #[test]
    fn spinner_status_above_the_composer_is_compaction() {
        for glyph in ["✻", "✶", "✳", "✢", "✽", "·", "*"] {
            let pane =
                format!("● Earlier answer.\n{glyph} Compacting conversation… (4s)\n{COMPOSER}");
            assert!(pane_is_compacting(&pane), "{glyph}");
        }
    }

    #[test]
    fn transcript_text_or_a_finished_compaction_is_not_compaction() {
        for pane in [
            format!("● Compacting conversation… was the previous step.\n{COMPOSER}"),
            format!("> Compacting conversation next\n{COMPOSER}"),
            format!("✻ Conversation compacted (ctrl+o for history)\n{COMPOSER}"),
            format!(
                "✻ Compacting conversation…\n{}{COMPOSER}",
                "line\n".repeat(20)
            ),
            COMPOSER.to_string(),
        ] {
            assert!(!pane_is_compacting(&pane), "{pane}");
        }
    }
}

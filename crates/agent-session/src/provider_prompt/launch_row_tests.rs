use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::io::Write;

const NOTICE: &str =
    "<!-- agent-notice:v1 kind=session.handover source=synthetic -->\n\nSynthetic task\n";

fn append(path: &Path, row: Value) {
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{row}").unwrap();
}

fn wrapped() -> String {
    wrap(NOTICE)
}

fn wrap(notice: &str) -> String {
    format!("\n\n<pasted_content id=\"abcd\">\n{notice}</pasted_content id=\"abcd\">\n")
}

/// A Claude transcript whose first user row is the receipt-bound launch row,
/// followed by an assistant reply, plus the binding the launch receipt yields.
fn launched(path: &Path) -> crate::notice::launch::BoundRow {
    launched_notice(path, NOTICE)
}

fn launched_notice(path: &Path, notice: &str) -> crate::notice::launch::BoundRow {
    let launch = json!({"type":"user", "sessionId":"synthetic", "isSidechain":false,
        "uuid":"launch", "message":{"role":"user", "content":wrap(notice)}});
    fs::write(path, "").unwrap();
    append(
        path,
        json!({"type":"mode", "sessionId":"synthetic", "isSidechain":false}),
    );
    let offset = fs::metadata(path).unwrap().len();
    append(path, launch.clone());
    append(
        path,
        json!({"type":"assistant", "sessionId":"synthetic", "isSidechain":false,
        "message":{"role":"assistant", "content":[{"type":"text", "text":"ok"}]}}),
    );
    let line = format!("{launch}\n");
    crate::notice::launch::BoundRow {
        offset,
        text: notice.to_string(),
        row_sha256: crate::send::claude_notice::sha256(native_notice::payload(line.as_bytes())),
        paired_event: None,
        paired_pending: false,
    }
}

fn open(path: &Path, binding: &crate::notice::launch::BoundRow) -> ProviderLastPromptTracker {
    let source = ProviderPromptSource {
        provider: ProviderKind::Claude,
        session_id: "synthetic".to_string(),
        path: path.to_path_buf(),
    };
    let mut tracker = ProviderLastPromptTracker::open_source_with_validation(
        source,
        false,
        Some(binding),
        None,
        false,
        None,
        None,
    )
    .unwrap();
    tracker.tail.claude_fallback_delay = Duration::ZERO;
    tracker
}

fn current(tracker: &mut ProviderLastPromptTracker) -> Option<String> {
    let ProviderLastPromptRefresh::Current(prompt) = tracker.refresh() else {
        panic!("current preview")
    };
    prompt.map(|prompt| prompt.text)
}

#[test]
fn launch_row_echoes_do_not_become_the_last_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("synthetic.jsonl");
    let binding = launched(&path);
    let echoes = [
        json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":wrapped()}),
        json!({"type":"queue-operation", "operation":"enqueue", "sessionId":"synthetic",
        "content":wrapped()}),
    ];
    for echo in echoes {
        // Cold recovery over an echo already on disk.
        append(&path, echo.clone());
        let mut cold = open(&path, &binding);
        assert_eq!(current(&mut cold), None, "cold: {echo}");
        // Live tail over an echo appended after the tracker opened.
        let mut live = open(&path, &binding);
        append(&path, echo.clone());
        assert_eq!(current(&mut live), None, "live: {echo}");
    }
}

#[test]
fn real_prompt_after_launch_row_wins_over_launch_row_echoes() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("synthetic.jsonl");
    let binding = launched(&path);
    append(
        &path,
        json!({"type":"user", "sessionId":"synthetic", "isSidechain":false, "promptSource":"typed",
        "uuid":"real", "message":{"role":"user", "content":"real prompt"}}),
    );
    append(
        &path,
        json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":wrapped()}),
    );
    let mut cold = open(&path, &binding);
    assert_eq!(current(&mut cold), Some("real prompt".to_string()));
    let mut live = open(&path, &binding);
    append(
        &path,
        json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":wrapped()}),
    );
    assert_eq!(current(&mut live), Some("real prompt".to_string()));
}

#[test]
fn pasted_header_under_a_wrong_hash_binding_still_shows() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("synthetic.jsonl");
    let mut binding = launched(&path);
    // A receipt for a different row: the same text elsewhere is a user paste.
    binding.row_sha256 = "0".repeat(64);
    append(
        &path,
        json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":wrapped()}),
    );
    let mut cold = open(&path, &binding);
    assert_eq!(current(&mut cold), Some(wrapped()));
}

#[test]
fn pasted_header_without_a_binding_still_shows() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("synthetic.jsonl");
    launched(&path);
    let truncated = long_notice_echo();
    for echo in [wrapped(), truncated, short_notice_echo()] {
        append(
            &path,
            json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":echo}),
        );
        let source = ProviderPromptSource {
            provider: ProviderKind::Claude,
            session_id: "synthetic".to_string(),
            path: path.clone(),
        };
        let mut tracker = ProviderLastPromptTracker::open_source_with_validation(
            source, false, None, None, false, None, None,
        )
        .unwrap();
        tracker.tail.claude_fallback_delay = Duration::ZERO;
        assert_eq!(current(&mut tracker), Some(echo));
    }
}

const LONG_BODY: &str = "Synthetic task with a body that is deliberately longer than the provider's two hundred character echo limit so the echoed text is cut short. It keeps going with more filler words to stay well past the limit.\n";

fn long_notice() -> String {
    format!("<!-- agent-notice:v1 kind=session.handover source=synthetic -->\n\n{LONG_BODY}")
}

/// Claude echoes the unwrapped notice with newlines flattened to spaces, cut
/// to 200 characters plus an ellipsis.
fn long_notice_echo() -> String {
    let flat = long_notice().replace('\n', " ");
    assert!(flat.chars().count() > 200);
    let cut: String = flat.chars().take(200).collect();
    format!("{cut}…")
}

#[test]
fn truncated_launch_row_echoes_do_not_become_the_last_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("synthetic.jsonl");
    let binding = launched_notice(&path, &long_notice());
    let cut = long_notice_echo();
    // Trailing whitespace before the cut can be trimmed, leaving 199 characters.
    let trimmed: String = cut.chars().take(198).collect::<String>() + "…";
    let echoes = [
        json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":cut}),
        json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":trimmed}),
        json!({"type":"queue-operation", "operation":"enqueue", "sessionId":"synthetic",
        "content":cut}),
    ];
    for echo in echoes {
        append(&path, echo.clone());
        let mut cold = open(&path, &binding);
        assert_eq!(current(&mut cold), None, "cold: {echo}");
        let mut live = open(&path, &binding);
        append(&path, echo.clone());
        assert_eq!(current(&mut live), None, "live: {echo}");
    }
}

#[test]
fn truncated_text_that_is_not_a_notice_prefix_stays_visible_under_a_binding() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("synthetic.jsonl");
    let binding = launched_notice(&path, &long_notice());
    let other = long_notice_echo().replace("Synthetic task", "Different task");
    append(
        &path,
        json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":other}),
    );
    let mut cold = open(&path, &binding);
    assert_eq!(current(&mut cold), Some(other));
}

/// A notice shorter than the echo limit is echoed whole, newlines flattened
/// to spaces and no ellipsis.
fn short_notice_echo() -> String {
    NOTICE.replace('\n', " ")
}

#[test]
fn short_flattened_launch_row_echoes_do_not_become_the_last_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("synthetic.jsonl");
    let binding = launched(&path);
    let flat = short_notice_echo();
    assert!(flat.chars().count() < 200);
    let echoes = [
        json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":flat}),
        json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":flat.trim()}),
        json!({"type":"queue-operation", "operation":"enqueue", "sessionId":"synthetic",
        "content":flat}),
    ];
    for echo in echoes {
        append(&path, echo.clone());
        let mut cold = open(&path, &binding);
        assert_eq!(current(&mut cold), None, "cold: {echo}");
        let mut live = open(&path, &binding);
        append(&path, echo.clone());
        assert_eq!(current(&mut live), None, "live: {echo}");
    }
}

#[test]
fn flattened_text_that_differs_from_the_notice_stays_visible_under_a_binding() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("synthetic.jsonl");
    let binding = launched(&path);
    let other = short_notice_echo().replace("Synthetic task", "Different task");
    append(
        &path,
        json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":other}),
    );
    let mut cold = open(&path, &binding);
    assert_eq!(current(&mut cold), Some(other));
}

#[test]
fn flattened_notice_with_trailing_words_stays_visible_under_a_binding() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("synthetic.jsonl");
    let other = format!("{} additional task", short_notice_echo().trim_end());
    for echo in [
        json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":other}),
        json!({"type":"queue-operation", "operation":"enqueue", "sessionId":"synthetic",
        "content":other}),
    ] {
        let binding = launched(&path);
        let mut live = open(&path, &binding);
        append(&path, echo.clone());
        assert_eq!(current(&mut live), Some(other.clone()), "live: {echo}");
        let mut cold = open(&path, &binding);
        assert_eq!(current(&mut cold), Some(other.clone()), "cold: {echo}");
    }
}

#[test]
fn short_notice_prefix_without_ellipsis_stays_visible_under_a_binding() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("synthetic.jsonl");
    // Keep the complete header and only the first body word, below the echo limit.
    let flat = short_notice_echo();
    let prefix = flat.strip_suffix(" task ").unwrap();
    for echo in [
        json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":prefix}),
        json!({"type":"queue-operation", "operation":"enqueue", "sessionId":"synthetic",
        "content":prefix}),
    ] {
        let binding = launched(&path);
        let mut live = open(&path, &binding);
        append(&path, echo.clone());
        assert_eq!(current(&mut live), Some(prefix.to_string()), "live: {echo}");
        let mut cold = open(&path, &binding);
        assert_eq!(current(&mut cold), Some(prefix.to_string()), "cold: {echo}");
    }
}

/// Each guard of the truncated-prefix predicate, alone, keeps a non-echo
/// visible under a binding.
#[test]
fn truncated_prefix_guards_each_keep_a_non_echo_visible_under_a_binding() {
    let notice = long_notice();
    let flat = notice.replace('\n', " ");
    let cut = |skip: usize, take: usize| flat.chars().skip(skip).take(take).collect::<String>();
    let cases = [
        // Ellipsis required: the same prefix without `…` is not an echo.
        ("no ellipsis", cut(0, 200)),
        // Header check: a prefix that stops before the header closes.
        ("short of the header", format!("{}…", cut(0, 20))),
        // Prefix anchoring: a header-bearing slice from the middle of the text.
        ("not anchored", format!("{}…", cut(1, 200))),
    ];
    for (name, echo) in cases {
        assert!(flat.contains(echo.trim_end_matches('…')), "{name}");
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("synthetic.jsonl");
        let binding = launched_notice(&path, &notice);
        append(
            &path,
            json!({"type":"last-prompt", "sessionId":"synthetic", "lastPrompt":echo}),
        );
        let mut cold = open(&path, &binding);
        assert_eq!(current(&mut cold), Some(echo), "{name}");
    }
}

//! Live Claude layout: crowded title border, written renderer padding, and the
//! cleanup of text a guarded send pasted before it refused.
use std::fs;

use pretty_assertions::assert_eq;
use serde_json::Value;

use super::Fixture;

fn live(fixture: &Fixture, markers: &[&str]) {
    fs::write(fixture.root().join("live-layout"), "").unwrap();
    if markers.contains(&"inject-draft") {
        fs::write(fixture.root().join("draft-after-exact"), "").unwrap();
    }
    for marker in markers {
        fs::write(fixture.root().join(marker), "").unwrap();
    }
}

fn guarded(fixture: &Fixture) -> super::CmdOutput {
    fixture.send(&[
        "--require-idle",
        "--require-empty-composer",
        "--idempotency-key",
        "live",
    ])
}

pub(crate) fn submissions(fixture: &Fixture) -> Vec<String> {
    fs::read_to_string(fixture.root().join("submissions"))
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

pub(crate) fn composer(fixture: &Fixture) -> String {
    fs::read_to_string(fixture.root().join("composer")).unwrap()
}

fn deletions(fixture: &Fixture) -> usize {
    fixture
        .calls()
        .iter()
        .filter(|call| {
            call[0] == "send-keys" && matches!(call[call.len() - 1].as_str(), "BSpace" | "DC")
        })
        .map(|call| {
            call.iter()
                .position(|arg| arg == "-N")
                .map_or(1, |i| call[i + 1].parse::<usize>().unwrap())
        })
        .sum()
}

pub(crate) fn details(output: &super::CmdOutput, code: &str) -> Value {
    assert_eq!(output.code, 1, "{}", output.stderr_text());
    let value = output.stdout_json();
    assert_eq!(value["error"]["code"], code, "{value}");
    value["error"]["details"].clone()
}

fn details_any(output: &super::CmdOutput, codes: &[&str]) -> Value {
    assert_eq!(output.code, 1, "{}", output.stderr_text());
    let value = output.stdout_json();
    assert!(
        codes.contains(&value["error"]["code"].as_str().unwrap_or_default()),
        "{value}"
    );
    value["error"]["details"].clone()
}

#[test]
fn padded_empty_composer_admits_and_submits() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer"]);
    let output = guarded(&fixture);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(submissions(&fixture), ["\"continue-fixture\""]);
}

#[test]
fn padded_suggestion_composer_admits_and_submits() {
    for markers in [
        &["suggestion-words"][..],
        &["suggestion-words", "long-title"],
    ] {
        let fixture = Fixture::new("claude");
        live(&fixture, markers);
        fs::write(
            fixture.root().join("suggestion"),
            "Read your mailbox and proceed",
        )
        .unwrap();
        let output = guarded(&fixture);
        assert_eq!(output.code, 0, "{markers:?}: {}", output.stdout_text());
        assert_eq!(
            submissions(&fixture),
            ["\"continue-fixture\""],
            "{markers:?}"
        );
    }
}

#[test]
fn long_title_border_does_not_hide_the_composer_or_a_draft() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["long-title", "bare-composer"]);
    let output = guarded(&fixture);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    let drafted = Fixture::new("claude");
    live(&drafted, &["long-title"]);
    fs::write(drafted.root().join("composer"), "user draft").unwrap();
    let output = guarded(&drafted);
    details(&output, "send-composer-not-empty");
    drafted.no_delivery();
    assert_eq!(composer(&drafted), "user draft");
}

#[test]
fn refusal_after_paste_removes_exactly_the_pasted_text() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer", "start-after-paste"]);
    let output = guarded(&fixture);
    let details = details(&output, "send-session-not-idle");
    assert_eq!(details["stage"], "submit");
    assert_eq!(details["pasted"], true);
    assert_eq!(details["submitted"], false);
    assert_eq!(details["cleared"], true, "{details}");
    assert_eq!(composer(&fixture), "");
    assert_eq!(deletions(&fixture), "continue-fixture".len());
    assert!(submissions(&fixture).is_empty());
    let message = output.stdout_json()["error"]["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(message.contains("no longer holds"), "{message}");
}

#[test]
fn refusal_after_paste_removes_its_prefix_and_preserves_the_draft() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer", "inject-draft"]);
    let output = guarded(&fixture);
    let details = details(&output, "send-composer-mismatch");
    assert_eq!(details["pasted"], true);
    assert_eq!(details["cleared"], true);
    assert_eq!(details["remaining_input"], "different_text");
    assert_eq!(details["pasted_text_present"], false);
    assert_eq!(details["draft_status"], "preserved");
    assert_eq!(details["remaining_characters"], " user addition".len());
    assert_eq!(deletions(&fixture), "continue-fixture".len());
    assert_eq!(composer(&fixture), " user addition");
    let message = output.stdout_json()["error"]["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        message.contains("remaining input matches the observed suffix"),
        "{message}"
    );
}

#[test]
fn refusal_after_paste_reports_text_that_could_not_be_removed() {
    let fixture = Fixture::new("claude");
    live(
        &fixture,
        &["bare-composer", "start-after-paste", "backspace-ignored"],
    );
    let output = guarded(&fixture);
    let details = details(&output, "send-session-not-idle");
    assert_eq!(details["pasted"], true);
    assert_eq!(details["cleared"], false);
    assert_eq!(composer(&fixture), "continue-fixture");
    assert_eq!(details["remaining_input"], "pasted_text");
    assert_eq!(details["pasted_text_present"], true);
    let message = output.stdout_json()["error"]["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(message.contains("still holds"), "{message}");
    assert!(submissions(&fixture).is_empty());
}

#[test]
fn refusal_after_paste_leaves_an_unobservable_composer_alone() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer", "fail-capture-after-paste"]);
    let output = guarded(&fixture);
    let details = details_any(
        &output,
        &[
            "send-composer-unobservable",
            "send-guard-observation-timeout",
        ],
    );
    assert_eq!(details["pasted"], true);
    assert_eq!(details["cleared"], false);
    assert_eq!(details["remaining_input"], "unobservable");
    assert!(details.get("remaining_characters").is_none());
    assert_eq!(deletions(&fixture), 0);
}

#[test]
fn refusal_after_paste_waits_out_a_slow_renderer_before_declaring_the_input_empty() {
    let fixture = Fixture::new("claude");
    live(
        &fixture,
        &["bare-composer", "start-after-paste", "late-render"],
    );
    let output = guarded(&fixture);
    let details = details(&output, "send-session-not-idle");
    assert_eq!(details["pasted"], true);
    assert_eq!(details["cleared"], true, "{details}");
    assert_eq!(composer(&fixture), "");
    assert_eq!(deletions(&fixture), "continue-fixture".len());
}

pub(crate) fn guarded_text(fixture: &Fixture, text: &str) -> super::CmdOutput {
    fixture.send_text(
        Some(text),
        &[
            "--require-idle",
            "--require-empty-composer",
            "--idempotency-key",
            "live-text",
        ],
    )
}

#[test]
fn trailing_newline_is_not_pasted_so_the_single_row_composer_verifies() {
    for suffix in ["\n", "\r\n", "\n\n"] {
        let fixture = Fixture::new("claude");
        live(&fixture, &["bare-composer"]);
        let output = guarded_text(&fixture, &format!("continue-fixture{suffix}"));
        assert_eq!(output.code, 0, "{suffix:?}: {}", output.stdout_text());
        assert_eq!(
            submissions(&fixture),
            ["\"continue-fixture\""],
            "{suffix:?}"
        );
    }
}

#[test]
fn text_with_an_inner_newline_is_refused_before_anything_is_pasted() {
    for provider in ["claude", "codex"] {
        let fixture = Fixture::new(provider);
        let output = guarded_text(&fixture, "first line\nsecond line\n");
        let details = details(&output, "send-text-multiline");
        assert_eq!(details["stage"], "admission", "{provider}");
        assert_eq!(details["pasted"], false);
        assert_eq!(details["submitted"], false);
        fixture.no_delivery();
        assert_eq!(composer(&fixture), "");
        // The refusal consumed nothing: the same key still delivers one line.
        let again = guarded_text(&fixture, "single line");
        assert_eq!(again.code, 0, "{provider}: {}", again.stdout_text());
    }
}

#[test]
fn text_made_only_of_line_breaks_is_refused_before_anything_is_pasted() {
    for text in ["\n\n", "\r\n\r\n", "\r\r"] {
        let fixture = Fixture::new("claude");
        live(&fixture, &["bare-composer"]);
        let output = guarded_text(&fixture, text);
        let details = details(&output, "send-text-multiline");
        assert_eq!(details["pasted"], false, "{text:?}");
        fixture.no_delivery();
        assert_eq!(composer(&fixture), "");
    }
}

#[test]
fn codex_wrapped_proof_refuses_cursor_positions_outside_the_active_composer() {
    let text = "x".repeat(190);
    for claude_transcript in [false, true] {
        let fixture = Fixture::new("codex");
        live(&fixture, &["bare-composer", "wrap-80"]);
        if claude_transcript {
            // A Claude-shaped transcript above the active Codex composer must not
            // authorize a cursor proof for the active Codex composer.
            let rows = format!(
                "{}\n  {}\n  {}",
                "x".repeat(78),
                "x".repeat(78),
                "x".repeat(34)
            );
            let border = "─".repeat(80);
            fs::write(
                fixture.root().join("captured-layout"),
                serde_json::to_vec(&serde_json::json!({
                    "input": text,
                    "pane": format!("{border}\n❯ {rows}\n{border}\n› {rows}\n\n  status"),
                    "start": [2, 1], "before_end": [35, 3], "prefix_end": [36, 3]
                }))
                .unwrap(),
            )
            .unwrap();
        }
        // The default model puts the Codex glyph on row 0 but reports home
        // on row 1. The transcript variant reports home on Claude's row.
        // Neither cursor position proves the active Codex logical start.
        let output = guarded_text(&fixture, &text);
        let details = details_any(
            &output,
            &[
                "send-composer-unobservable",
                "send-guard-observation-timeout",
            ],
        );
        assert_eq!(details["stage"], "submit");
        assert_eq!(details["pasted"], true);
        assert_eq!(details["submitted"], false);
        // The new proof moves home before refusing. Backspace-only Codex
        // cleanup cannot prove removal from there and must report retention.
        assert_eq!(details["cleared"], false, "{details}");
        assert_eq!(composer(&fixture), text);
        assert_eq!(deletions(&fixture), text.len());
        assert!(submissions(&fixture).is_empty());
    }
}

#[test]
fn wrapped_single_line_refusal_clears_only_the_pasted_text() {
    let text = "x".repeat(190);
    for provider in ["claude", "codex"] {
        let fixture = Fixture::new(provider);
        live(&fixture, &["bare-composer", "wrap-80", "start-after-paste"]);
        let output = guarded_text(&fixture, &text);
        let details = details(&output, "send-session-not-idle");
        assert_eq!(details["stage"], "submit");
        assert_eq!(details["pasted"], true);
        assert_eq!(details["submitted"], false);
        assert_eq!(details["cleared"], true, "{provider}: {details}");
        assert_eq!(composer(&fixture), "");
        assert!(submissions(&fixture).is_empty());
    }
}

#[test]
fn wrapped_refusal_preserves_and_classifies_a_mixed_draft() {
    let text = "x".repeat(190);
    for provider in ["claude", "codex"] {
        let fixture = Fixture::new(provider);
        live(&fixture, &["bare-composer", "wrap-80", "inject-draft"]);
        let output = guarded_text(&fixture, &text);
        let details = details_any(
            &output,
            &[
                "send-composer-mismatch",
                "send-composer-unobservable",
                "send-guard-observation-timeout",
            ],
        );
        // Claude's readable wrapped mismatch proves enough ownership to remove
        // the paste. Codex lacks that proof and must leave both inputs intact.
        let restored = provider == "claude";
        assert_eq!(details["cleared"], restored);
        assert_eq!(details["pasted_text_present"], !restored);
        assert_eq!(details["remaining_input"], "different_text");
        assert_eq!(
            composer(&fixture),
            if restored {
                " user addition".to_string()
            } else {
                format!("{text} user addition")
            }
        );
        assert_eq!(deletions(&fixture), if restored { text.len() } else { 0 });
        assert!(submissions(&fixture).is_empty());
    }
}

#[test]
fn stalled_backspace_requires_a_fresh_observation() {
    let fixture = Fixture::new("claude");
    live(
        &fixture,
        &["bare-composer", "start-after-paste", "backspace-stalls"],
    );
    let output = guarded(&fixture);
    let details = details(&output, "send-session-not-idle");
    assert_eq!(details["cleared"], false);
    assert_eq!(details["remaining_input"], "unobservable");
    assert!(details.get("remaining_characters").is_none());
    assert!(details.get("pasted_text_present").is_none());
    assert_eq!(composer(&fixture), "continue-fixture");
    assert!(submissions(&fixture).is_empty());
}

#[test]
fn known_paste_disambiguates_claude_wrap_boundary_spaces() {
    let text = format!("{} {}", "x".repeat(77), "y".repeat(100));
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer", "wrap-80", "start-after-paste"]);
    let output = guarded_text(&fixture, &text);
    let details = details(&output, "send-session-not-idle");
    assert_eq!(details["cleared"], true);
    assert_eq!(details["remaining_input"], "empty");
    assert_eq!(details["pasted_text_present"], false);
    assert_eq!(composer(&fixture), "");
    assert_eq!(deletions(&fixture), text.len());
    assert!(submissions(&fixture).is_empty());
}

#[path = "rollback.rs"]
mod rollback;
#[path = "wrapped_submit.rs"]
pub(crate) mod wrapped_submit;

#[path = "codex_wrapped.rs"]
mod codex_wrapped;

#[path = "multiline_submit.rs"]
mod multiline_submit;

#[path = "wrapped_after_empty.rs"]
mod wrapped_after_empty;

//! Guarded Claude sends through a slow tmux. Each modeled tmux call sleeps, so
//! these tests sit under `terminal_wrap::`, which CI runs with no other test in
//! flight: contention on top of the injected latency could otherwise push one
//! call past the production per-call timeout.
use crate::Fixture;
use crate::live_composer::wrapped_submit::{
    REAL_FOOTER, wide_wrapped_fixture_with, wrapped_fixture_with,
};
use crate::live_composer::{composer, details, guarded_text, submissions};
use pretty_assertions::assert_eq;

fn assert_refused_before_pasting(fixture: &Fixture, text: &str, latency_ms: u32) {
    std::fs::write(
        fixture.root().join("tmux-latency-ms"),
        latency_ms.to_string(),
    )
    .unwrap();
    let output = guarded_text(fixture, text);
    assert_eq!(output.code, 1, "{latency_ms} ms: {}", output.stdout_text());
    let details = details(&output, "send-guard-observation-timeout");
    assert_eq!(details["pasted"], false, "{latency_ms} ms");
    assert_eq!(details["safe_to_retry"], true, "{latency_ms} ms");
    assert_eq!(composer(fixture), "", "{latency_ms} ms");
    assert!(submissions(fixture).is_empty());
    assert!(fixture.calls().iter().all(|call| call[0] != "paste-buffer"));
}

/// The proof needs dozens of round trips, so the gate must refuse well before
/// the latency at which the proof alone barely fits.
#[test]
fn slow_tmux_refuses_a_long_prompt_before_pasting() {
    for latency_ms in [200, 500] {
        let words: Vec<String> = (0..99).map(|i| format!("word{i}")).collect();
        let text = format!("Generic prompt {}", words.join(" "));
        let (fixture, text) = wrapped_fixture_with(80, "", text, REAL_FOOTER);
        assert_refused_before_pasting(&fixture, &text, latency_ms);
    }
}

/// Forty wide characters are eighty cells: two rows that need the full proof.
#[test]
fn slow_tmux_refuses_a_short_wide_character_prompt_before_pasting() {
    let text = "寬".repeat(40);
    let (fixture, text) = wide_wrapped_fixture_with(text, "", 2);
    assert_refused_before_pasting(&fixture, &text, 400);
}

/// A one-row prompt of `cells` display cells in an 80-column pane.
fn one_row_prompt(cells: usize) -> String {
    format!("Generic {}", "x".repeat(cells - "Generic ".len()))
}

/// A prompt that fits the first row of the pane needs no wrapped-paste proof,
/// so a slow tmux must not refuse it before pasting. 74 cells is the widest
/// prompt the gate treats as one row of an 80-column pane.
#[test]
fn slow_tmux_still_submits_a_prompt_that_fits_one_row() {
    for text in ["inspect the workspace".to_string(), one_row_prompt(74)] {
        let (fixture, text) = wrapped_fixture_with(80, "", text, REAL_FOOTER);
        std::fs::write(fixture.root().join("tmux-latency-ms"), "200").unwrap();
        let output = guarded_text(&fixture, &text);
        assert_eq!(output.code, 0, "{text}: {}", output.stdout_text());
        assert_eq!(
            submissions(&fixture),
            [serde_json::to_string(&text).unwrap()]
        );
        assert_eq!(composer(&fixture), "");
    }
}

/// One cell over the row limit, the gate prices the prompt as wrapped.
#[test]
fn slow_tmux_refuses_a_prompt_one_cell_over_the_row_before_pasting() {
    let (fixture, text) = wrapped_fixture_with(80, "", one_row_prompt(75), REAL_FOOTER);
    assert_refused_before_pasting(&fixture, &text, 200);
}

/// Without a readable pane width the gate cannot tell a one-row prompt from a
/// wrapped one, so it keeps pricing the prompt.
#[test]
fn slow_tmux_refuses_a_prompt_when_the_pane_width_is_unreadable() {
    let text = "inspect the workspace".to_string();
    let (fixture, text) = wrapped_fixture_with(80, "", text, REAL_FOOTER);
    std::fs::remove_file(fixture.root().join("pane-width")).unwrap();
    assert_refused_before_pasting(&fixture, &text, 200);
}

/// Admission measures one round trip, but a loaded host can slow down after
/// the paste. The proof then runs out of budget; the cleanup that follows must
/// still remove the paste instead of leaving a draft that blocks later sends.
/// At 600 ms the budget now lasts until Enter, but not until its confirmation.
#[test]
fn latency_rise_after_admission_leaves_no_draft() {
    let words: Vec<String> = (0..99).map(|i| format!("word{i}")).collect();
    let text = format!("Generic prompt {}", words.join(" "));
    let (fixture, text) = wrapped_fixture_with(80, "", text, REAL_FOOTER);
    std::fs::write(fixture.root().join("tmux-latency-ms"), "40").unwrap();
    std::fs::write(fixture.root().join("tmux-latency-after-paste-ms"), "700").unwrap();
    let output = guarded_text(&fixture, &text);
    let stdout = output.stdout_text();
    assert_eq!(composer(&fixture), "", "{stdout}");
    if output.code == 0 {
        assert_eq!(
            submissions(&fixture),
            [serde_json::to_string(&text).unwrap()]
        );
        return;
    }
    assert!(submissions(&fixture).is_empty(), "{stdout}");
    let details = &output.stdout_json()["error"]["details"];
    assert!(
        details["pasted"] == false || details["cleared"] == true,
        "{stdout}"
    );
}

/// Claude collapses a long paste into a placeholder, and its cleanup proves
/// the cursor around that placeholder. A slowdown after the paste must not
/// leave the placeholder in the composer either.
#[test]
fn latency_rise_after_a_collapsed_paste_leaves_no_draft() {
    let fixture = Fixture::new("claude");
    for (marker, value) in [
        ("collapse-paste", ""),
        ("unverified-after-enter", ""),
        ("tmux-latency-ms", "0"),
        ("tmux-latency-after-paste-ms", "500"),
    ] {
        std::fs::write(fixture.root().join(marker), value).unwrap();
    }
    let output = fixture.send_text(Some(&"x".repeat(801)), &["--require-empty-composer"]);
    let stdout = output.stdout_text();
    assert_eq!(output.code, 1, "{stdout}");
    assert_eq!(composer(&fixture), "", "{stdout}");
    assert!(submissions(&fixture).is_empty(), "{stdout}");
    // On a loaded host the gate can measure a slow round trip and refuse
    // before pasting; that leaves no draft either.
    let details = &output.stdout_json()["error"]["details"];
    assert!(
        details["pasted"] == false || details["cleared"] == true,
        "{stdout}"
    );
}

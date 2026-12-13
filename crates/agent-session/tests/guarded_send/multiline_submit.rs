//! A multi-row Claude composer holding the pasted text always gets its Enter.
use super::{Fixture, composer, live, submissions};
use pretty_assertions::assert_eq;

/// Render `rows` as an already-pasted multi-row composer: the first row after
/// the prompt glyph, every continuation after the two-space layout prefix.
fn multiline_layout(fixture: &Fixture, rows: &[&str]) {
    let input = rows.join("\n");
    let border = "─".repeat(80);
    let mut pane = format!("{border}\n❯ {}\n", rows[0]);
    for row in &rows[1..] {
        pane.push_str(&format!("  {row}\n"));
    }
    pane.push_str(&format!("{border}\n  status"));
    let last = rows.last().unwrap();
    std::fs::write(
        fixture.root().join("captured-layout"),
        serde_json::to_vec(&serde_json::json!({
            "input": input, "pane": pane, "start": [2, 1],
            "before_end": [1 + last.chars().count(), rows.len()],
            "prefix_end": [2 + last.chars().count(), rows.len()]
        }))
        .unwrap(),
    )
    .unwrap();
}

fn enter_presses(fixture: &Fixture) -> usize {
    fixture
        .calls()
        .iter()
        .filter(|call| call[0] == "send-keys" && call.last().is_some_and(|key| key == "Enter"))
        .count()
}

fn assert_submitted_once(fixture: &Fixture, rows: &[&str], text: &str) {
    multiline_layout(fixture, rows);
    let output = fixture.send_text(Some(text), &[]);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["submission"]["outcome"],
        "submitted"
    );
    assert_eq!(submissions(fixture), [serde_json::to_string(text).unwrap()]);
    assert_eq!(composer(fixture), "");
    assert_eq!(enter_presses(fixture), 1);
}

#[test]
fn multiline_paragraph_prompt_submits_once() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer"]);
    assert_submitted_once(
        &fixture,
        &["first paragraph", "", "second paragraph"],
        "first paragraph\n\nsecond paragraph",
    );
}

#[test]
fn prompt_ending_in_a_newline_submits_once() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer"]);
    assert_submitted_once(&fixture, &["alpha", "beta", ""], "alpha\nbeta\n");
}

#[test]
fn prompt_ending_in_a_space_submits_once() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer"]);
    assert_submitted_once(&fixture, &["alpha", "beta  "], "alpha\nbeta  ");
}

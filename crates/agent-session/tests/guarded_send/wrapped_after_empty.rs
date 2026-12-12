//! An empty-admitted send proves a wrapped composer before Enter.
use super::{Fixture, composer, live, submissions};
use pretty_assertions::assert_eq;

/// Long enough that a narrow pane must wrap it over several composer rows.
const TEXT: &str = "A generic fixture message that a narrow pane must wrap over more than one composer row before the send may press Enter.";

/// Render `input` as an already-pasted composer wrapped at `width`, and make
/// every later capture show exactly that pane. The break consumes one space,
/// so the rows joined by one space are the logical input.
fn wrapped_layout(fixture: &Fixture, width: usize, input: &str) {
    let mut rows = vec![String::new()];
    for word in input.split(' ') {
        let row = rows.last_mut().unwrap();
        if !row.is_empty() && row.len() + 1 + word.len() > width - 2 {
            rows.push(word.to_string());
        } else {
            if !row.is_empty() {
                row.push(' ');
            }
            row.push_str(word);
        }
    }
    assert!(
        rows.len() >= 2,
        "{input:?} must wrap over several rows at width {width}"
    );
    let border = "─".repeat(width);
    let mut pane = format!("{border}\n");
    for (index, row) in rows.iter().enumerate() {
        pane.push_str(if index == 0 { "❯ " } else { "  " });
        pane.push_str(&format!("{row:<cells$}\n", cells = width - 2));
    }
    pane.push_str(&format!("{border}\n  status"));
    std::fs::write(
        fixture.root().join("captured-layout"),
        serde_json::to_vec(&serde_json::json!({
            "input": input, "pane": pane, "start": [2, 1],
            "before_end": [1 + rows.last().unwrap().len(), rows.len()],
            "prefix_end": [2 + rows.last().unwrap().len(), rows.len()]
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

#[test]
fn wrapped_composer_holding_the_pasted_text_submits_once() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer"]);
    wrapped_layout(&fixture, 80, TEXT);
    let output = fixture.send_text(Some(TEXT), &[]);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["submission"]["outcome"],
        "submitted"
    );
    assert_eq!(
        submissions(&fixture),
        [serde_json::to_string(TEXT).unwrap()]
    );
    assert_eq!(composer(&fixture), "");
    assert_eq!(enter_presses(&fixture), 1);
}

#[test]
fn wrapped_composer_holding_different_input_never_submits() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer"]);
    // The owner's draft joins the paste during the paste itself, so the first
    // post-paste capture already shows different input over wrapped rows.
    std::fs::write(fixture.root().join("inject-draft"), "").unwrap();
    wrapped_layout(&fixture, 80, &format!("{TEXT} user addition"));
    let output = fixture.send_text(Some(TEXT), &[]);
    let value = fixture.refused(&output, "send-composer-mismatch");
    assert_eq!(value["error"]["details"]["pasted"], true);
    assert!(submissions(&fixture).is_empty());
    assert_eq!(enter_presses(&fixture), 0);
}

#[test]
fn unreadable_wrapped_composer_is_refused_without_enter() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer"]);
    wrapped_layout(&fixture, 80, TEXT);
    // A blank row inside the region makes the wrapped logical text unreadable.
    let path = fixture.root().join("captured-layout");
    let mut snapshot: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let pane = snapshot["pane"].as_str().unwrap().to_string();
    snapshot["pane"] = pane.replacen("\n  ", "\n  \n  ", 1).into();
    std::fs::write(path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
    let output = fixture.send_text(Some(TEXT), &[]);
    let value = fixture.refused(&output, "send-composer-unobservable");
    assert_eq!(value["error"]["details"]["pasted"], true);
    assert!(submissions(&fixture).is_empty());
    assert_eq!(enter_presses(&fixture), 0);
}

/// A paste with no break space hard wraps: the terminal splits the logical
/// line across rows consuming no space, and each continuation carries the
/// two-space layout prefix. The rows concatenated verbatim (layout prefix
/// stripped) are the pasted text, so the identical paste must submit once.
#[test]
fn hard_wrapped_composer_holding_the_pasted_text_submits_once() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer", "wrap-80"]);
    let text = format!("{}y", "x".repeat(78));
    let output = fixture.send_text(Some(&text), &[]);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["submission"]["outcome"],
        "submitted"
    );
    assert_eq!(
        submissions(&fixture),
        [serde_json::to_string(&text).unwrap()]
    );
    assert_eq!(composer(&fixture), "");
    assert_eq!(enter_presses(&fixture), 1);
}

/// The same hard-wrapped region must not accept a paste that differs by the
/// one space a word wrap would have consumed: a non-final row filled to the
/// content width is the evidence of a hard break, so the space-joined read
/// is not a read of that break. The composer is held at P+y while the send
/// pastes P + one space + y: different input, zero Enter.
#[test]
fn hard_wrapped_composer_refuses_a_paste_differing_by_a_wrap_space() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer", "wrap-80"]);
    // Hold the composer at P+y (78 x's then y) while the paste is P + " " + y.
    std::fs::write(
        fixture.root().join("paste-replacement"),
        format!("{}y", "x".repeat(78)),
    )
    .unwrap();
    let text = format!("{} y", "x".repeat(78));
    let output = fixture.send_text(Some(&text), &[]);
    let value = fixture.refused(&output, "send-composer-mismatch");
    assert_eq!(value["error"]["details"]["pasted"], true);
    assert!(submissions(&fixture).is_empty());
    assert_eq!(enter_presses(&fixture), 0);
}

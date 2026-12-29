//! Exact synthetic rows and cursor positions from the resident composer's captures.
use super::{Fixture, composer, details_any, guarded_text, submissions};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::fs;

fn captured(case_name: &str) -> (Fixture, String, Value) {
    let captures: Value =
        serde_json::from_str(include_str!("wrapped-provider-captures.json")).unwrap();
    let case = captures["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["case"] == case_name)
        .unwrap();
    let fixture = Fixture::new(case["provider"].as_str().unwrap());
    let text = case["text"].as_str().unwrap().to_string();
    assert_eq!(text.chars().count(), 190);
    let rows = case["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    // Only composer rows were captured. Supply generic surrounding chrome;
    // preserve each row's ANSI styling and trailing spaces verbatim.
    let pane = if case["provider"] == "claude" {
        format!("────────────────────\n{rows}\n────────────────────\n  status")
    } else {
        format!("header\n{rows}\n\n  status")
    };
    let position = |name: &str| json!([case[name][0], case[name][1].as_u64().unwrap() + 1]);
    let snapshot = json!({
        "input": text, "pane": pane, "start": position("home"),
        "before_end": position("before_end"), "prefix_end": position("end")
    });
    assert_eq!(position("after_paste"), snapshot["prefix_end"]);
    save(&fixture, &snapshot);
    (fixture, text, snapshot)
}

fn save(fixture: &Fixture, snapshot: &Value) {
    fs::write(
        fixture.root().join("captured-layout"),
        serde_json::to_vec(snapshot).unwrap(),
    )
    .unwrap();
}

fn submits_once(case: &str) {
    let (fixture, text, _) = captured(case);
    let output = guarded_text(&fixture, &text);
    assert_eq!(output.code, 0, "{case}: {}", output.stdout_text());
    let submitted: Vec<String> = submissions(&fixture)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(submitted, [text]);
    assert_eq!(composer(&fixture), "");
    let calls = fixture.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|call| call[0] == "paste-buffer")
            .count(),
        1
    );
    let keys: Vec<_> = calls
        .iter()
        .filter(|call| call[0] == "send-keys")
        .map(|call| call.last().unwrap().as_str())
        .collect();
    assert_eq!(keys, ["C-a", "Right", "Right", "Left", "Right", "Enter"]);
    assert!(
        calls
            .iter()
            .any(|call| call.ends_with(&["Right".to_string(), "Left".to_string()]))
    );
}

#[test]
fn codex_captured_ascii_word_wrap_with_hidden_trailing_space_submits_once() {
    submits_once("codex ascii");
}

#[test]
fn codex_captured_ascii_wrap_preserves_an_invisible_appended_space() {
    let (fixture, text, mut snapshot) = captured("codex ascii");
    let actual = format!("{text} ");
    assert_eq!(actual.chars().count(), 191);
    // The captured rows omit trailing logical blanks. Preserve the paste's
    // N-1/N prefix coordinates while placing the actual end one cell later.
    snapshot["input"] = actual.clone().into();
    snapshot["before_end"] = json!([43, 3]);
    snapshot["prefix_end"] = json!([44, 3]);
    snapshot["cursor_positions"] = json!({
        "189": [42, 3], "190": [43, 3], "191": [44, 3]
    });
    save(&fixture, &snapshot);
    fs::write(fixture.root().join("inject-draft"), "").unwrap();
    fs::write(fixture.root().join("draft-text"), " ").unwrap();

    let output = guarded_text(&fixture, &text);
    let receipt = details_any(
        &output,
        &[
            "send-composer-unobservable",
            "send-guard-observation-timeout",
        ],
    );
    assert_eq!(receipt["submitted"], false);
    assert_eq!(composer(&fixture), actual);
    assert!(submissions(&fixture).is_empty());
    let calls = fixture.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|call| call[0] == "paste-buffer")
            .count(),
        1
    );
    assert!(
        calls
            .iter()
            .all(|call| call.last().is_none_or(|key| key != "Enter"))
    );
}

#[test]
fn codex_captured_cjk_wrap_submits_once() {
    submits_once("codex cjk");
}

#[test]
fn claude_captured_cjk_wrap_preserves_asymmetric_padding() {
    submits_once("claude cjk");
}

#[test]
fn codex_captured_wrap_requires_empty_admission_and_rejects_an_appended_draft() {
    for draft in [false, true] {
        let (fixture, text, mut snapshot) = captured("codex cjk");
        let output = if draft {
            snapshot["input"] = format!("{text} owner draft").into();
            snapshot["pane"] = snapshot["pane"]
                .as_str()
                .unwrap()
                .replace("\n\n  status", " owner draft\n\n  status")
                .into();
            save(&fixture, &snapshot);
            fs::write(fixture.root().join("inject-draft"), "").unwrap();
            fs::write(fixture.root().join("draft-text"), " owner draft").unwrap();
            guarded_text(&fixture, &text)
        } else {
            fixture.send_text(Some(&text), &["--require-idle"])
        };
        let receipt = details_any(
            &output,
            &[
                "send-composer-mismatch",
                "send-composer-unobservable",
                "send-guard-observation-timeout",
            ],
        );
        assert_eq!(receipt["submitted"], false);
        assert!(submissions(&fixture).is_empty());
        assert!(
            fixture
                .calls()
                .iter()
                .all(|call| call.last().is_none_or(|key| key != "Enter"))
        );
        if draft {
            assert_eq!(composer(&fixture), format!("{text} owner draft"));
        }
    }
}

#[test]
fn codex_captured_wrap_requires_matching_layout_and_logical_cursor_path() {
    crate::cases::for_each_case(
        &[
            "indent",
            "dim",
            "dialog",
            "blank",
            "home",
            "missing-space",
            "extra-space",
        ],
        |&variant| {
            let (fixture, text, mut snapshot) = captured("codex ascii");
            let pane = snapshot["pane"].as_str().unwrap();
            snapshot["pane"] = match variant {
                "indent" => pane.replacen("\n  beta", "\n beta", 1),
                "dim" => pane.replace("alpha", "\x1b[2malpha\x1b[22m"),
                "dialog" => format!("{pane}\n  enter to confirm"),
                "blank" => pane.replacen("\n  beta", "\n\n  beta", 1),
                _ => pane.to_string(),
            }
            .into();
            if variant == "home" {
                snapshot["start"] = json!([2, 2]);
            }
            if matches!(variant, "missing-space" | "extra-space") {
                // Identical visible rows can hide a different logical separator.
                let boundary = snapshot["pane"].as_str().unwrap().lines().nth(1).unwrap();
                let boundary = boundary.split("\x1b[0m ").nth(1).unwrap().len();
                assert_eq!(&text[boundary..boundary + 1], " ");
                let actual = if variant == "missing-space" {
                    format!("{}{}", &text[..boundary], &text[boundary + 1..])
                } else {
                    format!("{} {}", &text[..boundary], &text[boundary..])
                };
                fs::write(fixture.root().join("paste-replacement"), &actual).unwrap();
                snapshot["input"] = actual.into();
            }
            save(&fixture, &snapshot);
            let output = guarded_text(&fixture, &text);
            let receipt = details_any(
                &output,
                &[
                    "send-composer-unobservable",
                    "send-guard-observation-timeout",
                ],
            );
            assert_eq!(receipt["submitted"], false, "{variant}");
            assert!(submissions(&fixture).is_empty(), "{variant}");
            assert!(
                fixture
                    .calls()
                    .iter()
                    .all(|call| call.last().is_none_or(|key| key != "Enter")),
                "{variant}"
            );
        },
    );
}

#[path = "claude_trailing.rs"]
mod claude_trailing;

// Synthetic Codex 0.180.0 rows and final cursor from #5421. The model
// supplies the home and penultimate positions for the existing cursor proof.
fn codex_0180() -> Value {
    serde_json::from_str(include_str!("codex-0180.json")).unwrap()
}

fn submit_0180(snapshot: &Value, guards: &[&str]) {
    let fixture = Fixture::new("codex");
    save(&fixture, snapshot);
    fs::write(
        fixture.root().join("pane-width"),
        snapshot["width"].to_string(),
    )
    .unwrap();
    let text = snapshot["input"].as_str().unwrap();
    let output = fixture.send_text(Some(text), guards);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["submission"]["enter_presses"],
        1
    );
    assert_eq!(
        submissions(&fixture),
        [serde_json::to_string(text).unwrap()]
    );
    assert_eq!(composer(&fixture), "");
}

#[test]
fn codex_0180_ruled_wrap_with_explicit_empty_admission() {
    submit_0180(
        &codex_0180(),
        &["--require-idle", "--require-empty-composer"],
    );
}

#[test]
fn codex_0180_idle_wrap_submits_once() {
    submit_0180(&codex_0180(), &["--require-idle"]);
}

#[test]
fn codex_idle_wrap_at_different_widths_and_lengths() {
    for (width, length) in [(80, 90), (80, 600), (200, 301)] {
        let rule = "─".repeat(width);
        let mut rows = vec!["a".repeat(width - 4); length / (width - 3)];
        let tail = length % (width - 3);
        rows.push("b".repeat(tail));
        let pane = format!("{rule}\n› {}\n{rule}\n  status", rows.join("\n  "));
        let snapshot = json!({
            "width": width, "input": rows.join(" "), "pane": pane, "start": [2, 1],
            "before_end": [1 + tail, rows.len()], "prefix_end": [2 + tail, rows.len()]
        });
        submit_0180(&snapshot, &["--require-idle"]);
    }
}

#[test]
fn codex_idle_wrap_preserves_human_draft_before_paste() {
    let fixture = Fixture::new("codex");
    fs::write(fixture.root().join("composer"), "owner draft").unwrap();
    let output = fixture.send_text(codex_0180()["input"].as_str(), &["--require-idle"]);
    fixture.refused(&output, "send-composer-not-empty");
    fixture.no_delivery();
    assert_eq!(composer(&fixture), "owner draft");
}

#[test]
fn codex_idle_wrap_sends_no_key_for_edited_or_unreadable_rows() {
    for edited in [true, false] {
        let fixture = Fixture::new("codex");
        let mut snapshot = codex_0180();
        let text = snapshot["input"].as_str().unwrap().to_owned();
        let pane = snapshot["pane"].as_str().unwrap();
        let actual = if edited {
            snapshot["pane"] = pane.replace("purpose", "purpose edited").into();
            format!("{text} edited")
        } else {
            snapshot["pane"] = pane.replace("\n  this", "\n this").into();
            text.clone()
        };
        snapshot["input"] = json!(actual);
        save(&fixture, &snapshot);
        fs::write(fixture.root().join("paste-replacement"), &actual).unwrap();
        let output = fixture.send_text(Some(&text), &["--require-idle"]);
        let codes: &[&str] = if edited {
            &["send-composer-mismatch", "send-composer-unobservable"]
        } else {
            &[
                "send-composer-mismatch",
                "send-composer-unobservable",
                "send-guard-observation-timeout",
            ]
        };
        let receipt = details_any(&output, codes);
        assert_eq!(receipt["stage"], "submit");
        assert_eq!(receipt["pasted"], true);
        assert_eq!(receipt["submitted"], false);
        assert_eq!(receipt["cleared"], false);
        assert_eq!(receipt["paste_removed"], false);
        assert_eq!(composer(&fixture), actual);
        assert!(fixture.calls().iter().all(|call| call[0] != "send-keys"));
    }
}

#[test]
fn codex_idle_wrap_without_opening_rule_does_not_authorize_cleanup_keys() {
    let fixture = Fixture::new("codex");
    let mut snapshot = codex_0180();
    // Joining these rows would reproduce the paste exactly, but there
    // is no proof that the visible block is the active composer.
    snapshot["pane"] = snapshot["pane"]
        .as_str()
        .unwrap()
        .replacen(&"─".repeat(80), "", 1)
        .replace("\n  this", "\n   this")
        .into();
    save(&fixture, &snapshot);
    let text = snapshot["input"].as_str().unwrap();
    let output = fixture.send_text(Some(text), &["--require-idle"]);
    let receipt = details_any(
        &output,
        &[
            "send-composer-unobservable",
            "send-guard-observation-timeout",
        ],
    );
    assert_eq!(receipt["stage"], "submit");
    assert_eq!(receipt["pasted"], true);
    assert_eq!(receipt["submitted"], false);
    assert_eq!(receipt["cleared"], false);
    assert_eq!(receipt["paste_removed"], false);
    assert_eq!(composer(&fixture), text);
    assert!(fixture.calls().iter().all(|call| call[0] != "send-keys"));
}

//! A known paste may wrap visually without changing its logical input.
use super::{Fixture, composer, deletions, details, details_any, guarded_text, live, submissions};
use pretty_assertions::assert_eq;

fn wrapped_fixture(width: usize, draft: &str) -> (Fixture, String) {
    let text = "A generic fixture message verifies that narrow panes accept the complete owned paste while preserving any user draft.".to_string();
    wrapped_fixture_with(width, draft, text, "  status")
}

/// Claude draws a multi-line footer and a status line under the input box.
pub(crate) const REAL_FOOTER: &str = "  [Opus 5.5] │ tmp\n  Context ░░░░░░░░░░ 0%\n  ⏵⏵ bypass permissions on (shift+tab to cycle)\n                                                                      0 tokens\n  You've used 99% of your weekly limit · resets soon · /…";

pub(crate) fn wrapped_fixture_with(
    width: usize,
    draft: &str,
    text: String,
    footer: &str,
) -> (Fixture, String) {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer"]);
    let input = format!("{text}{draft}");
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
    std::fs::write(fixture.root().join("pane-width"), width.to_string()).unwrap();
    let border = "─".repeat(width);
    let mut pane = format!("{border}\n");
    for (index, row) in rows.iter().enumerate() {
        pane.push_str(if index == 0 { "❯ " } else { "  " });
        pane.push_str(&format!("{row:<cells$}\n", cells = width - 2));
    }
    pane.push_str(&format!("{border}\n{footer}"));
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
    if !draft.is_empty() {
        std::fs::write(fixture.root().join("draft-text"), draft).unwrap();
        std::fs::write(fixture.root().join("inject-draft"), "").unwrap();
    }
    (fixture, text)
}

#[test]
fn owned_word_wrapped_paste_submits_once_at_narrow_widths() {
    for width in [32, 44, 70, 80] {
        let (fixture, text) = wrapped_fixture(width, "");
        let output = guarded_text(&fixture, &text);
        assert_eq!(output.code, 0, "width {width}: {}", output.stdout_text());
        assert_eq!(
            submissions(&fixture),
            [serde_json::to_string(&text).unwrap()]
        );
        assert_eq!(composer(&fixture), "");
        assert_eq!(
            fixture
                .calls()
                .iter()
                .filter(|call| call[0] == "send-keys" && call.last().unwrap() == "Enter")
                .count(),
            1
        );
    }
}

#[test]
fn wrapped_draft_collision_never_submits_at_narrow_widths() {
    for width in [32, 44, 70, 80] {
        let (fixture, text) = wrapped_fixture(width, " user draft");
        let output = guarded_text(&fixture, &text);
        assert_eq!(output.code, 1, "width {width}: {}", output.stdout_text());
        assert_eq!(
            details_any(
                &output,
                &[
                    "send-composer-mismatch",
                    "send-composer-unobservable",
                    "send-guard-observation-timeout",
                ],
            )["submitted"],
            false
        );
        assert!(submissions(&fixture).is_empty());
        assert!(composer(&fixture).ends_with(" user draft"));
        assert!(
            fixture
                .calls()
                .iter()
                .all(|call| call.last().is_none_or(|key| key != "Enter"))
        );
    }
}

#[test]
fn wrapped_paste_with_unproven_logical_start_never_submits() {
    let (fixture, text) = wrapped_fixture(44, "");
    let path = fixture.root().join("captured-layout");
    let mut snapshot: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    // C-a lands on the continuation row instead of the logical start.
    snapshot["start"] = serde_json::json!([2, 2]);
    std::fs::write(path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
    let output = guarded_text(&fixture, &text);
    let details = details(&output, "send-composer-unobservable");
    assert_eq!(details["submitted"], false);
    // Cleanup also needs a proven start; retain the paste if C-a is unreliable.
    assert_eq!(details["cleared"], false);
    assert_eq!(composer(&fixture), text);
    assert!(submissions(&fixture).is_empty());
    assert!(
        fixture
            .calls()
            .iter()
            .all(|call| call.last().is_none_or(|key| key != "Enter"))
    );
}

#[test]
fn transient_capture_retry_leaves_time_for_wrapped_composer_proof() {
    let (fixture, text) = wrapped_fixture(44, "");
    std::fs::write(fixture.root().join("fail-post-paste-capture-once"), "3").unwrap();

    let output = guarded_text(&fixture, &text);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert!(
        std::fs::read_to_string(fixture.root().join("post-paste-capture-count"))
            .unwrap()
            .parse::<usize>()
            .unwrap()
            > 3
    );
    assert_eq!(
        output.stdout_json()["data"]["submission"]["enter_presses"],
        1
    );
    assert_eq!(
        submissions(&fixture),
        [serde_json::to_string(&text).unwrap()]
    );
    assert_eq!(composer(&fixture), "");
    let retry = fixture.send(&["--idempotency-key", "live-text"]);
    details(&retry, "send-idempotency-key-used");
    assert_eq!(
        submissions(&fixture),
        [serde_json::to_string(&text).unwrap()]
    );
}

#[test]
fn readable_draft_mismatch_never_retries_into_submit() {
    let (fixture, text) = wrapped_fixture(80, "");
    let (drafted, _) = wrapped_fixture(80, " user draft");
    let mismatch: serde_json::Value =
        serde_json::from_slice(&std::fs::read(drafted.root().join("captured-layout")).unwrap())
            .unwrap();
    let exact: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture.root().join("captured-layout")).unwrap())
            .unwrap();
    std::fs::write(
        fixture.root().join("mismatch-layout"),
        serde_json::to_vec(&mismatch).unwrap(),
    )
    .unwrap();
    std::fs::write(
        fixture.root().join("exact-layout"),
        serde_json::to_vec(&exact).unwrap(),
    )
    .unwrap();
    std::fs::write(
        fixture
            .root()
            .join("composer-mismatch-disappears-before-retry"),
        "",
    )
    .unwrap();

    let output = guarded_text(&fixture, &text);
    let receipt = details(&output, "send-composer-mismatch");
    assert_eq!(receipt["submitted"], false);
    assert_eq!(receipt["cleared"], true);
    assert_eq!(composer(&fixture), "");
    assert!(submissions(&fixture).is_empty());
    assert!(
        fixture
            .calls()
            .iter()
            .all(|call| call.last().is_none_or(|key| key != "Enter"))
    );

    let retry = fixture.send(&["--idempotency-key", "live-text"]);
    details(&retry, "send-idempotency-key-used");
    assert!(submissions(&fixture).is_empty());
}

#[test]
fn draft_appearing_during_cursor_proof_never_submits() {
    let (fixture, text) = wrapped_fixture(80, "");
    let (drafted, _) = wrapped_fixture(80, " user draft");
    let original: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture.root().join("captured-layout")).unwrap())
            .unwrap();
    let mut changed: serde_json::Value =
        serde_json::from_slice(&std::fs::read(drafted.root().join("captured-layout")).unwrap())
            .unwrap();
    let exact = original.clone();
    // Appending a draft keeps the paste's existing cursor positions valid.
    // The fresh input observation must catch the collision on the first Right.
    changed["cursor_positions"] = serde_json::json!({});
    changed["cursor_positions"][(text.len() - 1).to_string()] = original["before_end"].clone();
    changed["cursor_positions"][text.len().to_string()] = original["prefix_end"].clone();
    let mismatch = changed.clone();
    std::fs::write(
        fixture.root().join("right-layout"),
        serde_json::to_vec(&changed).unwrap(),
    )
    .unwrap();
    std::fs::write(
        fixture.root().join("mismatch-layout"),
        serde_json::to_vec(&mismatch).unwrap(),
    )
    .unwrap();
    std::fs::write(
        fixture.root().join("exact-layout"),
        serde_json::to_vec(&exact).unwrap(),
    )
    .unwrap();
    std::fs::write(fixture.root().join("draft-text"), " user draft").unwrap();
    std::fs::write(
        fixture
            .root()
            .join("composer-mismatch-disappears-before-retry"),
        "",
    )
    .unwrap();
    // Start the bounded retry before cursor proof. The next proof read sees
    // the draft after Right; its following retry capture restores an exact
    // composer, exposing any retry of that readable mismatch.
    std::fs::write(fixture.root().join("fail-post-paste-capture-once"), "2").unwrap();
    std::fs::write(fixture.root().join("mismatch-on-capture"), "5").unwrap();
    live(&fixture, &["draft-on-right"]);
    let output = guarded_text(&fixture, &text);
    let receipt = details(&output, "send-composer-mismatch");
    assert_eq!(receipt["submitted"], false);
    assert_eq!(receipt["cleared"], true);
    // The fixture removes the draft before retry; cleanup removes only the
    // owned paste and leaves the now-empty composer intact.
    assert_eq!(composer(&fixture), "");
    assert!(submissions(&fixture).is_empty());
    assert!(
        fixture
            .calls()
            .iter()
            .all(|call| call.last().is_none_or(|key| key != "Enter"))
    );
    let retry = fixture.send(&["--idempotency-key", "live-text"]);
    details(&retry, "send-idempotency-key-used");
    assert!(submissions(&fixture).is_empty());
}

#[test]
fn runtime_replacement_stops_cursor_proof_before_more_keys() {
    for completed_right_steps in [0, 1, 2] {
        let (fixture, text) = wrapped_fixture(44, "");
        if completed_right_steps == 0 {
            live(&fixture, &["replace-on-home"]);
        } else {
            std::fs::write(
                fixture.root().join("replace-after-right"),
                completed_right_steps.to_string(),
            )
            .unwrap();
        }
        let output = guarded_text(&fixture, &text);
        // A transient observation retry must stop with the more specific
        // identity refusal once the runtime replacement is visible.
        let details = details(&output, "send-identity-mismatch");
        assert_eq!(details["submitted"], false);
        assert_eq!(details["cleared"], false);
        assert_eq!(composer(&fixture), text);
        assert!(submissions(&fixture).is_empty());
        let keys: Vec<_> = fixture
            .calls()
            .iter()
            .filter(|call| call[0] == "send-keys")
            .map(|call| call.last().unwrap().clone())
            .collect();
        assert_eq!(
            keys,
            ["C-a", "Right", "Right"][..1 + completed_right_steps],
            "replacement after {completed_right_steps} Right steps"
        );
    }
}

#[test]
fn idle_guard_implicitly_admits_an_empty_wrapped_composer() {
    let (fixture, text) = wrapped_fixture(44, "");
    let output = fixture.send_text(Some(&text), &["--require-idle"]);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(
        submissions(&fixture),
        [serde_json::to_string(&text).unwrap()]
    );
    assert_eq!(composer(&fixture), "");
    assert_eq!(
        fixture
            .calls()
            .iter()
            .filter(|call| call[0] == "send-keys" && call.last().unwrap() == "Enter")
            .count(),
        1
    );
}

#[test]
fn uncertain_wrapped_rendering_never_submits() {
    crate::cases::for_each_case(
        &["dim", "dialog", "blank-row", "extra-space", "missing-space"],
        |&variant| {
            let (fixture, text) =
                wrapped_fixture(44, if variant == "extra-space" { " " } else { "" });
            let path = fixture.root().join("captured-layout");
            let mut snapshot: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            if variant == "missing-space" {
                // Remove the omitted separator at the first visual wrap. The
                // visible rows still match; cursor movement must detect the loss.
                let first_row = snapshot["pane"].as_str().unwrap().lines().nth(1).unwrap();
                let boundary = first_row.strip_prefix("❯ ").unwrap().trim_end().len();
                assert_eq!(&text[boundary..boundary + 1], " ");
                let actual = format!("{}{}", &text[..boundary], &text[boundary + 1..]);
                std::fs::write(fixture.root().join("paste-replacement"), &actual).unwrap();
                snapshot["input"] = actual.into();
            }
            let pane = snapshot["pane"].as_str().unwrap();
            snapshot["pane"] = match variant {
                "dim" => pane
                    .replace("❯ ", "❯ \x1b[2m")
                    .replace("\n  status", "\x1b[22m\n  status"),
                "dialog" => format!("{pane}\n  enter to confirm"),
                "blank-row" => pane.replacen("\n  ", "\n  \n  ", 1),
                _ => pane.to_string(),
            }
            .into();
            std::fs::write(path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
            let output = guarded_text(&fixture, &text);
            details_any(
                &output,
                &[
                    "send-composer-unobservable",
                    "send-guard-observation-timeout",
                ],
            );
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

#[test]
fn owned_character_wrapped_paste_submits_once() {
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer", "wrap-80"]);
    let text = "x".repeat(190);
    let output = guarded_text(&fixture, &text);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(
        submissions(&fixture),
        [serde_json::to_string(&text).unwrap()]
    );
}

fn wide_wrapped_fixture(draft: &str) -> (Fixture, String) {
    let phrase = "這是一段用來驗證寬字元換行的通用測試文字，內容不含任何環境資訊。";
    let text = format!("/compact {}", phrase.repeat(5));
    assert!(text.chars().count() > 120);
    wide_wrapped_fixture_with(text, draft, 4)
}

pub(crate) fn wide_wrapped_fixture_with(
    text: String,
    draft: &str,
    min_rows: usize,
) -> (Fixture, String) {
    use unicode_width::UnicodeWidthChar;
    let fixture = Fixture::new("claude");
    live(&fixture, &["bare-composer"]);
    let input = format!("{text}{draft}");
    // A wide character that does not fit wraps whole; the row is then padded.
    let mut rows = vec![String::new()];
    let mut cells = 0;
    for ch in input.chars() {
        let width = ch.width().unwrap();
        if cells + width > 78 {
            rows.push(String::new());
            cells = 0;
        }
        rows.last_mut().unwrap().push(ch);
        cells += width;
    }
    assert!(rows.len() >= min_rows, "{rows:?}");
    let last = rows.last().unwrap();
    let last_cells: usize = last.chars().map(|ch| ch.width().unwrap()).sum();
    let last_char = last.chars().next_back().unwrap().width().unwrap();
    let border = "─".repeat(80);
    let mut pane = format!("{border}\n");
    for (index, row) in rows.iter().enumerate() {
        let used: usize = row.chars().map(|ch| ch.width().unwrap()).sum();
        pane.push_str(if index == 0 { "❯ " } else { "  " });
        pane.push_str(&format!("{row}{}\n", " ".repeat(78 - used)));
    }
    pane.push_str(&format!("{border}\n  status"));
    std::fs::write(
        fixture.root().join("captured-layout"),
        serde_json::to_vec(&serde_json::json!({
            "input": input, "pane": pane, "start": [2, 1],
            "before_end": [2 + last_cells - last_char, rows.len()],
            "prefix_end": [2 + last_cells, rows.len()]
        }))
        .unwrap(),
    )
    .unwrap();
    if !draft.is_empty() {
        std::fs::write(fixture.root().join("draft-text"), draft).unwrap();
        std::fs::write(fixture.root().join("inject-draft"), "").unwrap();
    }
    (fixture, text)
}

#[test]
fn owned_wide_character_wrapped_paste_submits_once() {
    let (fixture, text) = wide_wrapped_fixture("");
    let output = guarded_text(&fixture, &text);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    // The model escapes non-ASCII text; compare the decoded submissions.
    let submitted: Vec<String> = submissions(&fixture)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(submitted, [text]);
    assert_eq!(composer(&fixture), "");
    assert_eq!(
        fixture
            .calls()
            .iter()
            .filter(|call| call[0] == "send-keys" && call.last().unwrap() == "Enter")
            .count(),
        1
    );
    assert_eq!(
        fixture
            .calls()
            .iter()
            .filter(|call| call[0] == "paste-buffer")
            .count(),
        1
    );
}

#[test]
fn wide_character_wrapped_draft_collision_never_submits() {
    let (fixture, text) = wide_wrapped_fixture("使用者草稿");
    let output = guarded_text(&fixture, &text);
    let details = details_any(
        &output,
        &[
            "send-composer-mismatch",
            "send-composer-unobservable",
            "send-guard-observation-timeout",
        ],
    );
    assert_eq!(details["submitted"], false);
    assert!(submissions(&fixture).is_empty());
    assert!(composer(&fixture).ends_with("使用者草稿"));
    assert!(
        fixture
            .calls()
            .iter()
            .all(|call| call.last().is_none_or(|key| key != "Enter"))
    );
}

#[test]
fn wide_character_wrapped_refusal_clears_only_the_pasted_text() {
    let (fixture, text) = wide_wrapped_fixture("");
    std::fs::write(fixture.root().join("start-after-paste"), "").unwrap();
    let output = guarded_text(&fixture, &text);
    let details = details(&output, "send-session-not-idle");
    assert_eq!(details["submitted"], false);
    assert_eq!(details["cleared"], true, "{details}");
    assert_eq!(composer(&fixture), "");
    // Backspace counts characters, not bytes or terminal cells.
    assert_eq!(deletions(&fixture), text.chars().count());
    assert!(submissions(&fixture).is_empty());
}

#[test]
fn long_wrapped_prompt_with_real_footer_submits_once() {
    for rows in [3usize, 6, 9, 15] {
        let words: Vec<String> = (0..rows * 11).map(|i| format!("word{i}")).collect();
        let text = format!("Generic prompt {}", words.join(" "));
        let (fixture, text) = wrapped_fixture_with(80, "", text, REAL_FOOTER);
        let output = guarded_text(&fixture, &text);
        assert_eq!(output.code, 0, "{rows} rows: {}", output.stdout_text());
        assert_eq!(
            submissions(&fixture),
            [serde_json::to_string(&text).unwrap()],
            "{rows} rows"
        );
        assert_eq!(composer(&fixture), "", "{rows} rows");
        // The proof repeats the identity check at every step. Each unbatched
        // value read is another tmux process a loaded host pays for.
        let calls = fixture.calls();
        let proof = calls
            .iter()
            .skip_while(|call| call[0] != "send-keys")
            .filter(|call| call[0] == "show-environment")
            .collect::<Vec<_>>();
        assert!(!proof.is_empty(), "{rows} rows");
        assert!(
            proof.iter().all(|call| call.contains(&";".to_string())),
            "{rows} rows: {proof:?}"
        );
    }
}

#[test]
fn claude_compact_submits_once_across_cjk_wrap_boundaries() {
    use crate::long_paste::enter_count;
    use std::fs;
    use unicode_width::UnicodeWidthStr;

    let focus = "請整理測試結果並列出尚未完成的工作與下一步需要確認的項目";
    // Including the prompt, the long command uses 80 cells. At 79 the
    // final two-cell character must move whole, leaving one padding cell.
    for (width, topic, continuation) in [
        (79, "tests", ""),
        (64, focus, "項目 請用中文回答"),
        (77, focus, "回答"),
        (78, focus, "答"),
        (79, focus, "答"),
        (80, focus, ""),
        (81, focus, ""),
    ] {
        let text = format!("/compact {topic} 請用中文回答");
        let fixture = Fixture::new("claude");
        live(&fixture, &["bare-composer"]);
        fs::write(fixture.root().join("pane-width"), width.to_string()).unwrap();
        let border = "─".repeat(width);
        let first = text.strip_suffix(continuation).unwrap();
        let padding = " ".repeat(width - 2 - first.width());
        let mut pane = format!("{border}\n❯ {first}{padding}\n");
        let (end, row) = if continuation.is_empty() {
            (2 + first.width(), 1)
        } else {
            assert!(padding.len() < 2);
            let end = 2 + continuation.width();
            pane.push_str(&format!("  {continuation}{}\n", " ".repeat(width - end)));
            (end, 2)
        };
        pane.push_str(&format!("{border}\n  status"));
        let layout = serde_json::json!({
            "input": text, "pane": pane, "start": [2, 1],
            "before_end": [end - 2, row], "prefix_end": [end, row]
        });
        fs::write(fixture.root().join("captured-layout"), layout.to_string()).unwrap();
        let output = fixture.send_text(
            Some(&text),
            &[
                "--require-idle",
                "--require-empty-composer",
                "--expect-runtime",
                "runtime-one",
                "--expect-provider-session",
                "provider-one",
                "--idempotency-key",
                "compact",
            ],
        );
        assert_eq!(output.code, 0, "width {width}: {}", output.stdout_text());
        assert_eq!(enter_count(&fixture), 1, "width {width}");
        let sent = submissions(&fixture);
        assert_eq!(sent.len(), 1);
        assert_eq!(serde_json::from_str::<String>(&sent[0]).unwrap(), text);
        assert_eq!(composer(&fixture), "");
    }
}

#[test]
fn claude_compact_preserves_a_same_width_edit_on_the_wrapped_row() {
    use crate::long_paste::enter_count;

    let text = format!("/compact {} 請用中文回答", "測試結果".repeat(8));
    // The edit changes the content without moving either cursor endpoint.
    let changed = text.replace("中文", "英文");
    let (fixture, draft) = wide_wrapped_fixture_with(changed, "", 2);
    std::fs::write(fixture.root().join("paste-replacement"), &draft).unwrap();
    let output = guarded_text(&fixture, &text);
    let receipt = details(&output, "send-composer-unobservable");
    assert_eq!(receipt["stage"], "submit");
    assert_eq!(receipt["observation"], "region-not-single-row");
    assert_eq!(receipt["pasted"], true);
    assert_eq!(receipt["submitted"], false);
    assert_eq!(receipt["cleared"], false);
    assert_eq!(receipt["remaining_input"], "unobservable");
    assert_eq!(enter_count(&fixture), 0);
    assert!(submissions(&fixture).is_empty());
    assert_eq!(composer(&fixture), draft);
}

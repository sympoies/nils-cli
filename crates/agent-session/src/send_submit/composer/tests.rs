//! Qualified generic captures and separately labeled synthetic OSC-8 variants.
use super::{
    direct_composer_input, exact_composer_input, exact_composer_observation, known_multiline_input,
};
use pretty_assertions::assert_eq;

fn claude(input: &str, rows: &str, footer: &str) -> String {
    format!("────────────────────\n❯\u{a0}{input}\n{rows}────────────────────\n  {footer}")
}

#[test]
fn claude_native_failure_hint_recognizes_only_the_reverse_cursor_rendering() {
    let hint = "\x1b[7mO\x1b[0;2mnce fixed, send a message";
    let pane = claude(hint, "", "status");
    let native = pane.replace('❯', "\x1b[39m❯");
    assert_eq!(exact_composer_input("claude", &native).as_deref(), Some(""));
    assert_eq!(exact_composer_input("claude", &pane).as_deref(), Some(""));
    assert_eq!(direct_composer_input("claude", &pane).as_deref(), Some(""));
    let bold = pane.replace('❯', "\x1b[1m❯");
    assert_eq!(
        exact_composer_input("claude", &bold).as_deref(),
        Some("Once fixed, send a message")
    );
    let padded = claude(&format!("\x1b[39m{hint}\x1b[0m   "), "", "status");
    assert_eq!(exact_composer_input("claude", &padded).as_deref(), Some(""));
    assert_eq!(
        exact_composer_input("codex", &codex(hint, "", "status")).as_deref(),
        Some("Once fixed, send a message")
    );
}

#[test]
fn claude_native_failure_hint_requires_more_than_a_reverse_first_character() {
    for input in [
        "Once fixed, send a message",
        "\x1b[7mO\x1b[0mnce fixed, send a message",
        "\x1b[7mO\x1b[0m",
        "\x1b[1m\x1b[7mO\x1b[0;2mnce fixed, send a message",
        "\x1b[7mO\x1b[0;2mther completion",
        "O\x1b[0;2mnce fixed, send a message",
        "\x1b[7mX\x1b[0;2mnce fixed, send a message",
        "\x1b[2mO\x1b[0;7mn\x1b[0;2mce fixed, send a message",
        "\x1b[7mO\x1b[0;2mnce fixed, send a messag\x1b[0me",
        "\x1b[7mO\x1b[0;2mnce fixed, send a message\x1b[0m!",
    ] {
        let pane = claude(input, "", "status");
        for observed in [
            exact_composer_input("claude", &pane),
            direct_composer_input("claude", &pane),
        ] {
            assert!(observed.is_some_and(|text| !text.is_empty()));
        }
    }
}

#[test]
fn known_multiline_notice_rows_are_verified_exactly() {
    let expected = "<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nBody";
    let claude = "────────────────────\n❯\u{a0}<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nBody\n────────────────────\n  status";
    let codex = "› <!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nBody\n\n  status";
    assert_eq!(
        known_multiline_input("claude", claude, expected).as_deref(),
        Some(expected)
    );
    assert_eq!(
        known_multiline_input("codex", codex, expected).as_deref(),
        Some(expected)
    );
    let claude_with_extra = claude.replace("\nBody\n", "\nBody\nextra\n");
    let codex_with_extra = codex.replace("\nBody\n", "\nBody\nextra\n");
    let claude_extra = known_multiline_input("claude", &claude_with_extra, expected).unwrap();
    let codex_extra = known_multiline_input("codex", &codex_with_extra, expected).unwrap();
    assert!(!super::composer_holds("claude", &claude_extra, expected));
    assert!(!super::composer_holds("codex", &codex_extra, expected));
    let probe = crate::send_submit::notice_probe(expected).unwrap();
    assert_eq!(
        crate::send_submit::classify("claude", claude, &probe),
        crate::send_submit::Composer::Pending
    );
    assert_eq!(
        crate::send_submit::classify("codex", codex, &probe),
        crate::send_submit::Composer::Pending
    );
}

#[test]
fn known_multiline_notices_refuse_dialog_footers() {
    let expected = "<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nBody";
    let claude = "────────────────────\n❯\u{a0}<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nBody\n────────────────────\n  Enter to confirm";
    let codex =
        "› <!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nBody\n\n  enter to confirm";
    assert_eq!(known_multiline_input("claude", claude, expected), None);
    assert_eq!(known_multiline_input("codex", codex, expected), None);
}

#[test]
fn known_multiline_notices_match_joined_wrapped_rows_and_crlf_bodies() {
    let expected = "<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nA longer body line";
    let claude = "────────────────────\n❯\u{a0}<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nA longer body line\n────────────────────\n  status";
    let codex = "› <!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nA longer body line\n\n  status";
    assert_eq!(
        known_multiline_input("claude", claude, expected).as_deref(),
        Some(expected)
    );
    assert_eq!(
        known_multiline_input("codex", codex, expected).as_deref(),
        Some(expected)
    );

    let crlf = "<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nA longer body\r\nline";
    let claude_crlf = "────────────────────\n❯\u{a0}<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nA longer body\nline\n────────────────────\n  status";
    let codex_crlf = "› <!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nA longer body\nline\n\n  status";
    assert_eq!(
        known_multiline_input("claude", claude_crlf, crlf).as_deref(),
        Some(crlf)
    );
    assert_eq!(
        known_multiline_input("codex", codex_crlf, crlf).as_deref(),
        Some(crlf)
    );

    let leading_spaces = "<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\n  Body";
    let claude_spaces = "────────────────────\n❯\u{a0}<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\n    Body\n────────────────────\n  status";
    let codex_spaces =
        "› <!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\n    Body\n\n  status";
    assert_eq!(
        known_multiline_input("claude", claude_spaces, leading_spaces).as_deref(),
        Some(leading_spaces)
    );
    assert_eq!(
        known_multiline_input("codex", codex_spaces, leading_spaces).as_deref(),
        Some(leading_spaces)
    );
}

#[test]
fn known_multiline_notices_reject_hard_newlines_that_look_like_wraps() {
    let expected = "<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nA B";
    let claude = "────────────────────\n❯\u{a0}<!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nA\n  B\n────────────────────\n  status";
    let codex = "› <!-- agent-notice:v1 kind=mailbox source=scheduler -->\n\nA\n  B\n\n  status";
    let claude_input = known_multiline_input("claude", claude, expected).unwrap();
    let codex_input = known_multiline_input("codex", codex, expected).unwrap();
    assert!(!super::composer_holds("claude", &claude_input, expected));
    assert!(!super::composer_holds("codex", &codex_input, expected));
}

fn codex(input: &str, rows: &str, footer: &str) -> String {
    format!("› {input}\n{rows}\n  {footer}")
}

#[test]
fn extra_composer_rows_remain_unobservable() {
    for rows in ["\n", "\n\n"] {
        assert_eq!(
            exact_composer_input("claude", &claude("", rows, "status")),
            None
        );
        assert_eq!(
            exact_composer_input("codex", &codex("", rows, "status")),
            None
        );
    }
}

#[test]
fn osc8_hyperlinks_in_a_footer_preserve_exact_input_and_hint_style() {
    for terminator in ["\u{7}", "\u{1b}\\"] {
        let footer = format!(
            "status \u{1b}]8;id=fixture;https://example.invalid/{terminator}link\u{1b}]8;;{terminator}"
        );
        assert_eq!(
            exact_composer_input(
                "claude",
                &claude("\u{1b}[2mTry \"edit a file\"\u{1b}[22m", "", &footer)
            ),
            Some(String::new())
        );
        assert_eq!(
            exact_composer_input(
                "codex",
                &codex("\u{1b}[2mAsk Codex to do anything\u{1b}[22m", "", &footer)
            ),
            Some(String::new())
        );
        assert_eq!(
            exact_composer_input("codex", &codex("  café  ", "", &footer)).as_deref(),
            Some("  café  ")
        );
        // Claude's trailing spaces are indistinguishable from its padding.
        assert_eq!(
            exact_composer_input("claude", &claude("  café  ", "", &footer)).as_deref(),
            Some("  café")
        );
    }
}

#[test]
fn whitespace_and_multiline_drafts_remain_protected() {
    for input in [" ", "user draft "] {
        // Claude's trailing spaces are indistinguishable from its padding.
        assert_eq!(
            exact_composer_input("claude", &claude(input, "", "status")).as_deref(),
            Some(input.trim_end_matches(' '))
        );
        assert_eq!(
            exact_composer_input("codex", &codex(input, "", "status")).as_deref(),
            Some(input)
        );
    }
    for rows in ["  second line\n", " \n", "\n  second line\n"] {
        assert_eq!(
            exact_composer_input("claude", &claude("first", rows, "status")),
            None
        );
        assert_eq!(
            exact_composer_input("codex", &codex("first", rows, "status")),
            None
        );
    }
}

#[test]
fn hyperlinks_never_hide_composer_text_or_replace_dim_proof() {
    let linked = "\u{1b}]8;;https://example.invalid/\u{1b}\\user draft\u{1b}]8;;\u{1b}\\";
    assert_eq!(
        exact_composer_input("codex", &codex(linked, "", "status")).as_deref(),
        Some("user draft")
    );
    assert_eq!(
        exact_composer_input("claude", &claude(linked, "", "status")).as_deref(),
        Some("user draft")
    );
    let unstyled =
        "\u{1b}]8;;https://example.invalid/\u{1b}\\Ask Codex to do anything\u{1b}]8;;\u{1b}\\";
    assert_eq!(
        exact_composer_input("codex", &codex(unstyled, "", "status")),
        None
    );
    let partial = "\u{1b}[2mAsk Codex\u{1b}[22m to do anything";
    assert_eq!(
        exact_composer_input("codex", &codex(partial, "\n", "status")),
        None
    );
}

#[test]
fn malformed_or_screen_mutating_escapes_remain_unobservable() {
    for footer in [
        "\u{1b}]8;;unterminated",
        "\u{1b}]8;;bad\nurl\u{7}",
        "\u{1b}]52;;clipboard\u{7}",
        "\u{1b}[2J",
        "\u{1b}[4:m",
        "\u{1b}[4:6m",
        "\u{1b}[4:3:2m",
        "\u{1b}[2:3m",
        "\u{1b}[38;5;4:3m",
        "\u{1b}[38;2;1;4:3;3m",
        "\u{1b}]8;;url\u{1b}X",
        "\u{1b}]8;missing-delimiter\u{7}",
    ] {
        assert_eq!(exact_composer_input("codex", &codex("", "", footer)), None);
        assert_eq!(
            exact_composer_input("claude", &claude("", "", footer)),
            None
        );
    }
}

#[test]
fn qualified_codex_empty_capture_retains_dim_hint_authority() {
    let data: serde_json::Value =
        serde_json::from_str(include_str!("codex-native-captures.json")).unwrap();
    for case in data["fixtures"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["expected_empty"] == true)
    {
        let capture = case["capture"].as_str().unwrap();
        assert_eq!(
            exact_composer_input("codex", capture).as_deref(),
            Some(""),
            "case {}",
            case["case"]
        );
    }
}

#[test]
fn qualified_codex_drafts_never_classify_as_empty() {
    let data: serde_json::Value =
        serde_json::from_str(include_str!("codex-native-captures.json")).unwrap();
    for case in data["fixtures"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["expected_empty"] == false)
    {
        let input = exact_composer_input("codex", case["capture"].as_str().unwrap());
        assert!(
            input.is_none_or(|input| !input.is_empty()),
            "case {}",
            case["case"]
        );
    }
}

#[test]
fn qualified_codex_capture_with_synthetic_footer_hyperlink_is_observable() {
    let data: serde_json::Value =
        serde_json::from_str(include_str!("codex-native-captures.json")).unwrap();
    for case in data["fixtures"].as_array().unwrap() {
        let capture = case["capture"].as_str().unwrap();
        // The qualified corpus has SGR only. This separate overlay exercises
        // the reported hyperlink metadata without relabeling it native evidence.
        let start = capture.rfind("\n  \u{1b}[38;2").unwrap() + 1;
        let end = start + capture[start..].find('\n').unwrap();
        for terminator in ["\u{7}", "\u{1b}\\"] {
            let pane = format!(
                "{}\u{1b}]8;;https://example.invalid/{terminator}{}\u{1b}]8;;{terminator}{}",
                &capture[..start],
                &capture[start..end],
                &capture[end..]
            );
            assert_eq!(
                exact_composer_input("codex", &pane),
                exact_composer_input("codex", capture),
                "case {}",
                case["case"]
            );
        }
    }
}

#[test]
fn hyperlink_metadata_has_a_bounded_payload() {
    let boundary = format!("\u{1b}]8;;{}\u{7}status\u{1b}]8;;\u{7}", "x".repeat(4093));
    assert_eq!(
        exact_composer_input("codex", &codex("", "", &boundary)).as_deref(),
        Some("")
    );
    assert_eq!(
        exact_composer_input("claude", &claude("", "", &boundary)).as_deref(),
        Some("")
    );
    let oversized = format!("\u{1b}]8;;{}\u{7}", "x".repeat(4094));
    assert_eq!(
        exact_composer_input("codex", &codex("", "", &oversized)),
        None
    );
    assert_eq!(
        exact_composer_input("claude", &claude("", "", &oversized)),
        None
    );
}

#[test]
fn synthetic_dim_suggestions_are_empty_for_both_harnesses_but_typed_twins_are_drafts() {
    for (provider, render) in [
        ("claude", claude as fn(&str, &str, &str) -> String),
        ("codex", codex),
    ] {
        let suggestion = "Continue reviewing the pending changes";
        let dim = format!("\u{1b}[2m{suggestion}\u{1b}[22m");
        assert_eq!(
            exact_composer_input(provider, &render(&dim, "", "status")).as_deref(),
            Some("")
        );
        assert_eq!(
            exact_composer_input(provider, &render(suggestion, "", "status")).as_deref(),
            Some(suggestion)
        );
        let partial = "\u{1b}[2mContinue\u{1b}[22m reviewing the pending changes";
        assert!(
            exact_composer_input(provider, &render(partial, "", "status"))
                .is_none_or(|input| !input.is_empty())
        );
        let whitespace = "\u{1b}[2m \u{1b}[22m";
        assert_eq!(
            exact_composer_input(provider, &render(whitespace, "", "status")).as_deref(),
            Some(" ")
        );
    }
}

#[test]
fn codex_dim_empty_hint_allows_unstyled_trailing_layout_spaces() {
    let pane = codex(
        "\u{1b}[2mAsk Codex to do anything\u{1b}[22m   ",
        "",
        "status",
    );
    assert_eq!(exact_composer_input("codex", &pane).as_deref(), Some(""));
    assert_eq!(direct_composer_input("codex", &pane).as_deref(), Some(""));

    let draft = codex("user draft   ", "", "status");
    assert_eq!(
        direct_composer_input("codex", &draft).as_deref(),
        Some("user draft   ")
    );

    let wrapped = codex("user draft", "  second line\n", "status");
    assert_eq!(direct_composer_input("codex", &wrapped), None);

    let dialog = codex("", "", "enter to confirm · esc to cancel");
    assert_eq!(direct_composer_input("codex", &dialog), None);

    let unobservable = codex("\u{1b}[?25h", "", "status");
    assert_eq!(direct_composer_input("codex", &unobservable), None);
}

#[test]
fn codex_dim_styled_trailing_spaces_remain_nonempty() {
    let pane = codex(
        "\u{1b}[2mAsk Codex to do anything   \u{1b}[22m",
        "",
        "status",
    );
    assert_eq!(
        direct_composer_input("codex", &pane).as_deref(),
        Some("Ask Codex to do anything   ")
    );
}

#[test]
fn claude_extended_underline_transcript_preserves_exact_composer_input() {
    let frame = |input: &str| {
        format!(
            "\u{1b}[4:3msynthetic transcript\u{1b}[0m\n\
             ──────────\n❯\u{a0}{input}\n──────────\n  synthetic status\n"
        )
    };
    assert_eq!(
        exact_composer_observation("claude", &frame("")),
        Ok(String::new())
    );
    assert_eq!(
        exact_composer_observation("claude", &frame("synthetic draft")),
        Ok("synthetic draft".to_owned())
    );
}

#[test]
fn extended_underline_preserves_dim_state() {
    for style in 0..=5 {
        for (input, expected) in [
            (
                format!("\u{1b}[4:{style}msynthetic draft"),
                "synthetic draft",
            ),
            (format!("\u{1b}[2;4:{style}msynthetic suggestion"), ""),
            (
                format!("\u{1b}[2m\u{1b}[4:{style}msynthetic suggestion"),
                "",
            ),
            (
                format!("\u{1b}[2m\u{1b}[4:{style};22msynthetic draft"),
                "synthetic draft",
            ),
        ] {
            assert_eq!(
                exact_composer_observation("claude", &claude(&input, "", "status")),
                Ok(expected.to_owned()),
                "{input:?}"
            );
        }
    }
}

#[test]
fn claude_nbsp_separator_preserves_empty_suggestion_and_draft_states() {
    for (input, expected) in [
        ("", ""),
        (
            "\u{1b}[2mContinue reviewing the pending changes\u{1b}[22m",
            "",
        ),
        (
            "Continue reviewing the pending changes",
            "Continue reviewing the pending changes",
        ),
    ] {
        assert_eq!(
            exact_composer_input(
                "claude",
                &claude(input, "", "Update installed; restart to apply")
            )
            .as_deref(),
            Some(expected),
            "input {input:?}"
        );
    }
}

#[test]
fn claude_nonbreaking_separators_preserve_empty_suggestion_and_draft_states() {
    for separator in ['\u{2007}', '\u{202f}'] {
        for (input, expected) in [
            ("", ""),
            (
                "\u{1b}[2mContinue reviewing the pending changes\u{1b}[22m",
                "",
            ),
            (
                "Continue reviewing the pending changes",
                "Continue reviewing the pending changes",
            ),
        ] {
            let pane = claude(input, "", "status").replacen('\u{a0}', &separator.to_string(), 1);
            assert_eq!(
                exact_composer_input("claude", &pane).as_deref(),
                Some(expected),
                "separator {separator:?}, input {input:?}"
            );
        }
    }
}

#[test]
fn nonbreaking_separators_never_hide_choices_or_additional_draft_characters() {
    for separator in [' ', '\u{a0}', '\u{2007}', '\u{202f}'] {
        let choice = claude("\u{1b}[2m1. Confirm\u{1b}[22m", "", "status").replacen(
            '\u{a0}',
            &separator.to_string(),
            1,
        );
        assert_eq!(exact_composer_input("claude", &choice), None);
        for draft in [
            "\u{a0}", "\u{2007}", "\u{202f}", "\u{200b}", "\u{feff}", " café",
        ] {
            let pane = claude(draft, "", "status").replacen('\u{a0}', &separator.to_string(), 1);
            assert_eq!(
                exact_composer_input("claude", &pane).as_deref(),
                Some(draft)
            );
        }
    }
}

fn claude_fullpane_fixture() -> (String, String, usize) {
    let data: serde_json::Value =
        serde_json::from_str(include_str!("claude-native-capture.json")).unwrap();
    (
        data["capture"].as_str().unwrap().to_string(),
        data["suggestion"].as_str().unwrap().to_string(),
        data["padding_spaces"].as_u64().unwrap() as usize,
    )
}

#[test]
fn claude_fullpane_nbsp_dim_suggestion_is_empty() {
    let (pane, _, _) = claude_fullpane_fixture();
    assert_eq!(exact_composer_input("claude", &pane).as_deref(), Some(""));
}

#[test]
fn claude_fullpane_nbsp_plain_text_remains_a_draft_without_padding() {
    let (pane, suggestion, padding) = claude_fullpane_fixture();
    // Synthetic plain twin: preserve the layout, caption and occupied spaces.
    let pane = pane.replace(&format!("\u{1b}[2m{suggestion}\u{1b}[0m"), &suggestion);
    assert!(padding > 0);
    assert_eq!(
        exact_composer_input("claude", &pane).as_deref(),
        Some(suggestion.as_str())
    );
}

#[test]
fn claude_fullpane_bare_nbsp_is_empty() {
    let (pane, suggestion, padding) = claude_fullpane_fixture();
    // Synthetic bare overlay: remove the suggestion and its renderer padding.
    let pane = pane.replace(
        &format!("\u{1b}[2m{suggestion}\u{1b}[0m{}", " ".repeat(padding)),
        "",
    );
    assert_eq!(exact_composer_input("claude", &pane).as_deref(), Some(""));
}

#[test]
fn dim_suggestion_padding_does_not_hide_real_text_or_whitespace_drafts() {
    let padded = "\u{1b}[2mContinue the fixture check\u{1b}[0m    ";
    assert_eq!(
        exact_composer_input("claude", &claude(padded, "", "status")).as_deref(),
        Some("")
    );
    for input in [
        "\u{1b}[2mContinue\u{1b}[0m the fixture check    ",
        "\u{1b}[2mContinue the fixture check\u{1b}[0m user draft ",
        "\u{1b}[2mContinue the fixture check\u{1b}[0m\u{a0}",
        "\u{1b}[2mContinue the fixture check\u{1b}[0m\u{200b}",
        "\u{1b}[2m \u{1b}[0m    ",
    ] {
        assert!(
            exact_composer_input("claude", &claude(input, "", "status"))
                .is_none_or(|draft| !draft.is_empty()),
            "input {input:?}"
        );
    }
}

/// Claude draws a suggestion as one dim run per word; the spaces between the
/// words carry no style. This is the layout of a live idle pane.
fn dim_words(suggestion: &str) -> String {
    suggestion
        .split(' ')
        .map(|word| format!("\u{1b}[2m{word}\u{1b}[0m"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn per_word_dim_suggestion_is_empty_but_typed_twins_stay_drafts() {
    let suggestion = "Read your mailbox and proceed";
    let padding = " ".repeat(20);
    for provider in ["claude", "codex"] {
        let render = if provider == "claude" { claude } else { codex };
        let styled = dim_words(suggestion);
        assert_eq!(
            exact_composer_input(provider, &render(&styled, "", "status")).as_deref(),
            Some(""),
            "{provider}"
        );
        // Typed text is never dim, whatever its words.
        assert_eq!(
            exact_composer_input(provider, &render(suggestion, "", "status")).as_deref(),
            Some(suggestion),
            "{provider}"
        );
    }
    assert_eq!(
        exact_composer_input(
            "claude",
            &claude(&format!("{}{padding}", dim_words(suggestion)), "", "status")
        )
        .as_deref(),
        Some("")
    );
}

#[test]
fn per_word_dim_suggestion_never_hides_a_partly_typed_or_padded_draft() {
    let words = dim_words("Read your mailbox and proceed");
    for input in [
        // One typed word among dim words.
        format!("{} typed", words),
        format!("typed {words}"),
        words.replacen("\u{1b}[2mmailbox\u{1b}[0m", "mailbox", 1),
        // Unstyled whitespace around or instead of the suggestion.
        format!(" {words}"),
        format!("{words}\u{a0}"),
        "\u{1b}[2mRead\u{1b}[0m\u{a0}\u{1b}[2mmailbox\u{1b}[0m".to_string(),
        "\u{a0}".to_string(),
        "\u{1b}[2m \u{1b}[0m \u{1b}[2m \u{1b}[0m".to_string(),
    ] {
        for provider in ["claude", "codex"] {
            let render = if provider == "claude" { claude } else { codex };
            assert!(
                exact_composer_input(provider, &render(&input, "", "status"))
                    .is_none_or(|draft| !draft.is_empty()),
                "{provider} {input:?}"
            );
        }
    }
}

#[test]
fn claude_titled_top_border_still_locates_the_composer() {
    // A long session title leaves only a few border dashes on the top rule.
    let titled = "─── a long session title that fills the width of the pane ─";
    let rule = "────────────────────";
    for (input, expected) in [("", ""), ("user draft", "user draft")] {
        let pane = format!("{titled}\n❯\u{a0}{input}\n{rule}\n  status");
        assert_eq!(
            exact_composer_input("claude", &pane).as_deref(),
            Some(expected)
        );
    }
    let pane = format!(
        "{titled}\n❯\u{a0}{}\n{rule}\n  status",
        dim_words("Try it now")
    );
    assert_eq!(exact_composer_input("claude", &pane).as_deref(), Some(""));
    // Prose that merely starts with dashes is not a composer border.
    for line in ["─── not a border", "── a ──", "─── x ─ y"] {
        let pane = format!("{line}\n❯\u{a0}\n{rule}\n  status");
        assert_eq!(exact_composer_input("claude", &pane), None, "{line}");
    }
}

/// Claude draws the title into the top border and gives it every dash that is
/// left; a long title leaves none, so the line starts with the title itself.
#[test]
fn claude_title_without_border_dashes_still_locates_the_composer() {
    let rule = "────────────────────";
    for titled in [
        " a long session title that fills the pane and is cut off… ─",
        " title ─",
        "── title ─",
    ] {
        for (input, expected) in [("", ""), ("user draft", "user draft")] {
            let pane = format!("{titled}\n❯\u{a0}{input}\n{rule}\n  status");
            assert_eq!(
                exact_composer_input("claude", &pane).as_deref(),
                Some(expected),
                "{titled}"
            );
        }
    }
    // Indented prose is a border only directly above the input row.
    let pane = format!(" prose that ends in a dash ─\nnot input\n{rule}\n  status");
    assert_eq!(exact_composer_input("claude", &pane), None);
    let pane = format!(" prose that ends in a dash\n❯\u{a0}\n{rule}\n  status");
    assert_eq!(exact_composer_input("claude", &pane), None);
}

/// Claude writes spaces after the input up to the pane width, so the capture
/// of an empty or short input carries them whatever the capture flags say.
#[test]
fn claude_renderer_padding_is_not_input() {
    let padding = " ".repeat(60);
    for (input, expected) in [
        ("", Some("")),
        ("draft one two", Some("draft one two")),
        ("\u{1b}[2mContinue\u{1b}[0m", Some("")),
    ] {
        assert_eq!(
            exact_composer_input(
                "claude",
                &claude(&format!("{input}{padding}"), "", "status")
            )
            .as_deref(),
            expected,
            "{input:?}"
        );
    }
    // Only unstyled ASCII spaces are padding: other blanks stay input.
    for input in [
        format!("\u{a0}{padding}"),
        format!("\u{200b}{padding}"),
        format!("\u{1b}[2m \u{1b}[0m{padding}"),
        format!("\u{3000}{padding}"),
    ] {
        assert!(
            exact_composer_input("claude", &claude(&input, "", "status"))
                .is_none_or(|draft| !draft.is_empty()),
            "{input:?}"
        );
    }
    // Codex pads nothing, so its occupied spaces stay exact.
    assert_eq!(
        exact_composer_input("codex", &codex("draft  ", "", "status")).as_deref(),
        Some("draft  ")
    );
}

#[test]
fn composer_holds_pasted_text_modulo_claude_padding() {
    use super::composer_holds;
    assert!(composer_holds("claude", "reply now", "reply now"));
    assert!(composer_holds("claude", "reply now", "reply now  "));
    assert!(!composer_holds("claude", "reply now and more", "reply now"));
    assert!(!composer_holds("claude", "", "reply now"));
    assert!(!composer_holds("claude", "reply now", ""));
    assert!(composer_holds("codex", "reply now", "reply now"));
    assert!(!composer_holds("codex", "reply now", "reply now  "));
}

/// A draft row that merely ends like a title border must not open the box.
#[test]
fn claude_draft_rows_never_open_the_box_as_a_titled_border() {
    let rule = "────────────────────";
    // A full rule already opens the box: the two-row draft stays unobservable.
    let pane = format!("{rule}\n❯\u{a0}draft ─\n❯\n{rule}\n  status");
    assert_eq!(exact_composer_input("claude", &pane), None);
    // No full rule above: a continuation row or a prompt-glyph row is not a border.
    for row in ["  more of the draft ─", "❯ another draft ─"] {
        let pane = format!("{row}\n❯\u{a0}\n{rule}\n  status");
        assert_eq!(exact_composer_input("claude", &pane), None, "{row}");
    }
}

#[test]
fn direct_native_queued_hint_is_empty_without_relaxing_guarded_input() {
    let hint = "\x1b[2mPress up to edit queued messages\x1b[22m";
    let pane = claude(hint, "", "status");
    assert_eq!(direct_composer_input("claude", &pane), Some(String::new()));
    assert_eq!(exact_composer_input("claude", &pane), None);
    for (shown, expected) in [
        (
            "Press up to edit queued messages".to_string(),
            "Press up to edit queued messages",
        ),
        (
            format!("owner draft {hint}"),
            "owner draft Press up to edit queued messages",
        ),
    ] {
        assert_eq!(
            direct_composer_input("claude", &claude(&shown, "", "status")),
            Some(expected.to_string())
        );
    }
}

#[test]
fn claude_suggestion_that_starts_like_a_version_is_an_empty_composer() {
    use super::Unobserved;
    let pane =
        |row: &str| format!("────────────────────\n❯\u{a0}{row}\n────────────────────\n  status");
    let dim = |text: &str| format!("\u{1b}[2m{text}\u{1b}[0m");
    // Claude styles each suggestion word separately, so the space between is unstyled.
    let suggestion = format!("{} {}", dim("1.30.5"), dim("notes"));
    assert_eq!(
        super::direct_composer_observation("claude", &pane(&suggestion)),
        Ok(String::new())
    );
    // A selection list puts whitespace after the number, dim or not.
    for row in [
        format!("{} {}", dim("1."), dim("notes")),
        dim("1. notes"),
        "12.\u{a0}notes".to_string(),
        "2.".to_string(),
    ] {
        assert_eq!(
            super::direct_composer_observation("claude", &pane(&row)),
            Err(Unobserved::ComposerNotLocated),
            "{row:?}"
        );
    }
    // Plain text that starts like a version is an owner draft, not a choice.
    assert_eq!(
        super::direct_composer_observation("claude", &pane("1.30.5 notes")),
        Ok("1.30.5 notes".to_string())
    );
}

use super::*;
use pretty_assertions::assert_eq;

#[test]
fn image_rewrite_requires_a_single_existing_image_path() {
    let tmp = tempfile::TempDir::new().unwrap();
    fs::write(tmp.path().join("test image.PNG"), b"fixture").unwrap();
    fs::write(tmp.path().join("document.txt"), b"fixture").unwrap();
    let cwd = tmp.path().to_str().unwrap();
    for path in ["test image.PNG", "\"test image.PNG\"", "'test image.PNG'"] {
        assert!(image_path_prompt(path, cwd), "{path}");
    }
    for text in [
        "missing.png",
        "document.txt",
        "[Image #2]",
        "\"test image.PNG\" explain",
        "test image.PNG\nexplain",
    ] {
        assert!(!image_path_prompt(text, cwd), "{text}");
    }
}

#[test]
fn image_rewrite_requires_an_exact_observed_composer_label() {
    let pane = |input: &str| format!("────────────────────\n❯ {input}\n────────────────────\n");
    assert_eq!(
        composer_image_label(&pane("[Image #2]"), 1, ""),
        Some("[Image #2]".into())
    );
    for input in [
        "[Image #0]",
        "[Image #]",
        "[Image #x]",
        "[Image #4294967296]",
        "[Image #2] explain",
        "[Image #2] [Image #3]",
    ] {
        assert_eq!(composer_image_label(&pane(input), 1, ""), None, "{input}");
    }
    assert_eq!(composer_image_label("unrecognized pane", 1, ""), None);
    assert_eq!(
        composer_image_label(&pane("\u{1b}[2m[Image #2]\u{1b}[22m"), 1, ""),
        None
    );
}

#[test]
fn image_labels_may_be_followed_only_by_the_prompts_remaining_text() {
    let tmp = tempfile::TempDir::new().unwrap();
    for name in ["test image.PNG", "other.png"] {
        fs::write(tmp.path().join(name), b"fixture").unwrap();
    }
    let cwd = tmp.path().to_str().unwrap();
    for (prompt, count, rest) in [
        ("\"test image.PNG\"\n> explain", 1, "> explain"),
        ("'test image.PNG' explain", 1, "explain"),
        ("test image.PNG\n\nexplain\nmore", 1, "explain\nmore"),
        ("test image.PNG", 1, ""),
        ("'test image.PNG'\n'other.png'\n> explain", 2, "> explain"),
        ("test image.PNG\n'other.png'", 2, ""),
        ("'test image.PNG'\n'missing.png'", 1, "'missing.png'"),
        ("'test image.PNG'\n'quoted remark'", 1, "'quoted remark'"),
    ] {
        assert_eq!(
            image_prompt(prompt, cwd),
            Some((count, rest.to_owned())),
            "{prompt:?}"
        );
    }
    for prompt in [
        "explain \"test image.PNG\"",
        "missing.png\nexplain",
        "explain",
        "'other.png\nexplain",
        "'missing.png'\n'other.png'",
    ] {
        assert_eq!(image_prompt(prompt, cwd), None, "{prompt:?}");
    }
    let pane = |input: &str| format!("────────────────────\n❯ {input}\n────────────────────\n");
    for (shown, count) in [
        ("[Image #2] explain it", 1),
        ("[Image #2]explain  it", 1),
        ("[Image #2][Image #3] explain it", 2),
        ("[Image #4] [Image #5]explain it", 2),
    ] {
        assert_eq!(
            composer_image_label(&pane(shown), count, "explain it"),
            Some(shown.into()),
            "{shown}"
        );
    }
    for (shown, count) in [
        ("[Image #2] explain", 1),
        ("[Image #2]", 1),
        ("[Image #2] explain it [Image #3]", 1),
        ("[Image #2][Image #3] explain it", 1),
        ("[Image #2] explain it", 2),
        ("[Image #2][Image #4] explain it", 2),
        ("[Image #3][Image #2] explain it", 2),
        ("[Image #2][Image #3][Image #4] explain it", 2),
    ] {
        assert_eq!(
            composer_image_label(&pane(shown), count, "explain it"),
            None,
            "{shown}"
        );
    }
}

#[test]
fn image_labels_may_be_followed_by_the_placeholder_of_a_collapsed_rest() {
    let pane = |input: &str| format!("────────────────────\n❯ {input}\n────────────────────\n");
    let rest = "first\nsecond\nthird\nfourth";
    for (shown, count) in [
        ("[Image #1][Image #2] [Pasted text #3 +3 lines]", 2),
        ("[Image #1] [Image #2][Pasted text #3 +3 lines]", 2),
        ("[Image #4] [Pasted text #5 +3 lines]", 1),
        // Claude may count fewer extra lines than the remainder has line
        // breaks, so any count from one up to that number is its placeholder.
        ("[Image #1][Image #2] [Pasted text #3 +2 lines]", 2),
        ("[Image #1][Image #2] [Pasted text #3 +1 lines]", 2),
    ] {
        assert_eq!(
            composer_image_label(&pane(shown), count, rest),
            Some(shown.into()),
            "{shown}"
        );
    }
    for (shown, count, rest) in [
        // The count never exceeds the line breaks of the rest, and is never zero.
        ("[Image #1][Image #2] [Pasted text #3 +4 lines]", 2, rest),
        ("[Image #1][Image #2] [Pasted text #3 +0 lines]", 2, rest),
        (
            "[Image #1][Image #2] [Pasted text #3 +3 lines]",
            2,
            "first\nsecond",
        ),
        ("[Image #1][Image #2] [Pasted text #3]", 2, rest),
        ("[Image #1][Image #2] [Pasted text #0 +3 lines]", 2, rest),
        ("[Image #1][Image #2] [Pasted text #3 +3 line]", 2, rest),
        // Wrong image count, or numbers that are not contiguous.
        ("[Image #1][Image #2] [Pasted text #3 +3 lines]", 1, rest),
        ("[Image #1] [Pasted text #3 +3 lines]", 2, rest),
        ("[Image #1][Image #3] [Pasted text #4 +3 lines]", 2, rest),
        ("[Image #2][Image #1] [Pasted text #3 +3 lines]", 2, rest),
        // Anything besides the one placeholder fails closed.
        (
            "[Image #1][Image #2] [Pasted text #3 +3 lines] more",
            2,
            rest,
        ),
        (
            "[Image #1][Image #2] more [Pasted text #3 +3 lines]",
            2,
            rest,
        ),
        (
            "[Image #1][Image #2] [Pasted text #3 +3 lines][Image #4]",
            2,
            rest,
        ),
        (
            "[Image #1][Image #2] [Pasted text #3 +3 lines] [Pasted text #4 +3 lines]",
            2,
            rest,
        ),
        ("[Image #1][Image #2] [Pasted text #3 +3 lines", 2, rest),
        ("[Image #1][Image #2]", 2, rest),
    ] {
        assert_eq!(
            composer_image_label(&pane(shown), count, rest),
            None,
            "{shown} / {count} / {rest:?}"
        );
    }
}

#[test]
fn three_images_accept_a_placeholder_that_counts_fewer_lines_than_the_rest_breaks() {
    let pane = |input: &str| format!("────────────────────\n❯ {input}\n────────────────────\n");
    let rest = "one\n\ntwo\n\nthree";
    let stuck = "[Image #1] [Image #2] [Image #3][Pasted text #4 +2 lines]";
    assert_eq!(
        composer_image_label(&pane(stuck), 3, rest),
        Some(stuck.into())
    );
    for shown in [
        "[Image #1] [Image #2] [Image #3][Pasted text #4 +5 lines]",
        "[Image #1] [Image #2] [Image #3][Pasted text #4 +0 lines]",
    ] {
        assert_eq!(composer_image_label(&pane(shown), 3, rest), None, "{shown}");
    }
}

#[test]
fn a_composer_wrapped_inside_a_label_is_read_as_one_logical_input() {
    // A 45-column pane breaks the row at the space inside the third label, so
    // the continuation row is indented and the label is split across rows.
    let wrapped = |first: &str, second: &str| {
        format!("────────────────────\n❯\u{a0}{first}\n  {second}\n────────────────────\n")
    };
    let rest = "one\n\ntwo\n\nthree";
    let joined = "[Image #13] [Image #14] [Image #15][Pasted text #16 +2 lines]";
    assert_eq!(
        composer_image_label(
            &wrapped(
                "[Image #13] [Image #14] [Image",
                "#15][Pasted text #16 +2 lines]"
            ),
            3,
            rest
        ),
        Some(joined.into())
    );
    // The break may also fall inside the placeholder itself.
    assert_eq!(
        composer_image_label(
            &wrapped(
                "[Image #13] [Image #14] [Image #15][Pasted",
                "text #16 +2 lines]"
            ),
            3,
            rest
        ),
        Some(joined.into())
    );
    for (first, second) in [
        // Text beyond the one placeholder, or a count the rest cannot have.
        (
            "[Image #13] [Image #14] [Image",
            "#15][Pasted text #16 +2 lines] more",
        ),
        (
            "[Image #13] [Image #14] [Image",
            "#15][Pasted text #16 +9 lines]",
        ),
        // The labels are not contiguous once joined.
        (
            "[Image #13] [Image #15] [Image",
            "#16][Pasted text #17 +2 lines]",
        ),
    ] {
        assert_eq!(
            composer_image_label(&wrapped(first, second), 3, rest),
            None,
            "{first} / {second}"
        );
    }
    // A continuation row must carry the composer's indent and hold text.
    for pane in [
        "────────────────────\n❯\u{a0}[Image #13] [Image #14] [Image\n#15][Pasted text #16 +2 lines]\n────────────────────\n",
        "────────────────────\n❯\u{a0}[Image #13] [Image #14] [Image\n  \n  #15][Pasted text #16 +2 lines]\n────────────────────\n",
    ] {
        assert_eq!(composer_image_label(pane, 3, rest), None, "{pane:?}");
    }
}

mod paste_bytes;
mod settled;
mod startup;

#[test]
fn a_pending_event_is_retried_only_when_nothing_was_pasted() {
    let pending = || CliError::runtime("send-provider-event-pending", "pending", None);
    let before = mark_not_sent_before_paste(pending(), false);
    assert!(provider_event::is_pending_before_paste(&before));
    let after = mark_not_sent_before_paste(pending(), true);
    assert!(!provider_event::is_pending_before_paste(&after));
    assert_eq!(after.details(), None);
}

#[test]
fn not_sent_is_marked_only_before_the_paste() {
    let post_paste = CliError::runtime(
        "send-submit-unconfirmed",
        "unconfirmed",
        Some(json!({"cleared": true, "remaining_input": "empty"})),
    );
    let kept = mark_not_sent_before_paste(post_paste, true);
    assert_eq!(kept.details().unwrap().get("not_sent"), None);
    let early =
        mark_not_sent_before_paste(CliError::runtime("session-not-running", "x", None), false);
    assert_eq!(early.details().unwrap()["not_sent"], true);
    let scalar = CliError::runtime("x", "x", Some(json!("text")));
    assert_eq!(
        mark_not_sent_before_paste(scalar, false).details().unwrap()["not_sent"],
        true
    );
}

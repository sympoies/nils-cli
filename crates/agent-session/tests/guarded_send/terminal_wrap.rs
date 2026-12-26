//! Guarded Claude input wrapped by the terminal itself.
use super::{
    CmdOutput, Fixture, Value, fs,
    long_paste::{KEY, attempt, enter_count},
};
use pretty_assertions::{assert_eq, assert_ne};

fn setup(markers: &[&str]) -> Fixture {
    let f = Fixture::new("claude");
    for marker in ["bare-composer", "wrap-80", "raw-wrap"]
        .iter()
        .chain(markers)
    {
        fs::write(f.root().join(marker), "").unwrap();
    }
    f
}

fn send(f: &Fixture, text: &str, key: &str) -> CmdOutput {
    f.send_text(
        Some(text),
        &[
            "--require-idle",
            "--require-empty-composer",
            "--expect-runtime",
            "runtime-one",
            "--idempotency-key",
            key,
        ],
    )
}

#[test]
fn stale_draft_cannot_authorize_paste() {
    for marker in ["capture-fails", "capture-fails-on-load"] {
        let f = setup(&[]);
        let path = f.root().join("composer");
        fs::write(&path, "draft").unwrap();
        f.refused(&send(&f, "hello", KEY), "send-composer-not-empty");
        let observation = f
            .root()
            .join("state/sessions/guarded/drafts/observation.json");
        let mut record: Value = serde_json::from_slice(&fs::read(&observation).unwrap()).unwrap();
        record["unchanged_since"] = 1.into();
        fs::write(observation, serde_json::to_vec(&record).unwrap()).unwrap();
        if marker == "capture-fails-on-load" {
            fs::write(&path, "").unwrap();
        }
        let before = fs::read(&path).unwrap();
        fs::write(f.root().join(marker), "").unwrap();
        let result = f.refused(&send(&f, "hello", KEY), "send-composer-unobservable");
        let details = &result["error"]["details"];
        assert_eq!(details["stage"], "admission");
        assert_eq!(details["pasted"], false);
        assert_eq!(details["submitted"], false);
        f.no_delivery();
        assert_eq!(fs::read(&path).unwrap(), before);
        for flag in ["capture-fails", "capture-fails-on-load"] {
            if f.root().join(flag).exists() {
                fs::remove_file(f.root().join(flag)).unwrap();
            }
        }
        fs::write(&path, "").unwrap();
        let retry = send(&f, "hello", KEY);
        assert_eq!(retry.code, 0, "{}", retry.stdout_text());
    }
}

#[test]
fn terminal_wrap_submits_once_with_exact_boundary_spaces() {
    for text in ["x".repeat(90), format!("{}  tail", "x".repeat(77))] {
        let f = setup(&[]);
        let out = send(&f, &text, KEY);
        assert_eq!(out.code, 0, "{}", out.stdout_text());
        assert_eq!(enter_count(&f), 1);
    }
}

#[test]
fn terminal_row_boundaries_submit_once() {
    for (length, markers) in [
        (157, &[][..]),
        (158, &[]),
        (159, &[]),
        (237, &[]),
        (238, &[]),
        (239, &[]),
        (158, &["wrap-pending"]),
    ] {
        let f = setup(markers);
        let out = send(&f, &"x".repeat(length), KEY);
        assert_eq!(out.code, 0, "length {length}: {}", out.stdout_text());
        assert_eq!(enter_count(&f), 1);
    }
}

#[test]
fn withheld_enter_clears_and_allows_next_guarded_send() {
    for length in [90, 158] {
        check_cleanup(length);
    }
}

/// A loaded host can push one tmux call past its own timeout while the cleanup
/// still has budget. That call must not decide that the paste stays: the
/// round-trip measurement, each read of the first proof and a cursor key.
#[test]
fn one_timed_out_cleanup_call_leaves_no_draft() {
    let mut drafts = Vec::new();
    // Call 0 never comes. It is the control for call 1, which matters only
    // when the cleanup needs more than its unmeasured minimum budget.
    for call in 0..=7 {
        let f = setup(&["lose-submit"]);
        for (marker, value) in [
            ("slow-cleanup-calls", call),
            (
                "tmux-latency-after-paste-ms",
                if call < 2 { 150 } else { 0 },
            ),
        ] {
            fs::write(f.root().join(marker), value.to_string()).unwrap();
        }
        let out = send(&f, &"x".repeat(90), KEY);
        let error = &out.stdout_json()["error"];
        let details = &error["details"];
        assert_eq!(details["pasted"], true, "call {call}: {error}");
        assert_eq!(enter_count(&f), 0, "call {call}");
        let composer = fs::read_to_string(f.root().join("composer")).unwrap();
        assert_eq!(details["cleared"], composer.is_empty(), "call {call}");
        if !composer.is_empty() {
            drafts.push(format!("call {call}: {}", error["code"]));
            continue;
        }
        let deletions = f.calls().into_iter().filter(|sent| {
            sent[0] == "send-keys" && sent.last().is_some_and(|key| key == "BSpace")
        });
        assert_eq!(deletions.count(), 1, "call {call}");
    }
    assert_eq!(drafts, Vec::<String>::new());
}

/// The first slow call makes the cleanup walk the cursor of a one-row prompt,
/// the second ends that attempt with the cursor at the start of the line. The
/// next attempt must not send its only delete key from there.
#[test]
fn a_retried_cleanup_proves_the_cursor_that_an_earlier_attempt_moved() {
    let f = setup(&["lose-submit"]);
    fs::write(f.root().join("slow-cleanup-calls"), "4 6").unwrap();
    let out = send(&f, "hello world", KEY);
    let details = &out.stdout_json()["error"]["details"];
    let keys: Vec<_> = f
        .calls()
        .into_iter()
        .filter(|call| call[0] == "send-keys")
        .map(|call| call.last().unwrap().clone())
        .collect();
    assert_eq!(keys, ["C-a", "C-a", "Right", "BSpace"], "{details}");
    assert_eq!(details["cleared"], true, "{details}");
    assert_eq!(fs::read_to_string(f.root().join("composer")).unwrap(), "");
}

fn check_cleanup(length: usize) {
    let f = setup(&["lose-submit"]);
    let out = send(&f, &"x".repeat(length), KEY);
    let result = out.stdout_json();
    assert!(
        matches!(
            result["error"]["code"].as_str(),
            Some("send-composer-unobservable" | "send-guard-observation-timeout")
        ),
        "{result}"
    );
    let details = &result["error"]["details"];
    assert_eq!(details["stage"], "submit");
    assert_eq!(details["pasted"], true);
    assert_eq!(details["submitted"], false);
    assert_eq!(enter_count(&f), 0);
    let remaining = fs::read_to_string(f.root().join("composer")).unwrap();
    let next = send(&f, "next", "next-key");
    assert_eq!(details["cleared"], true, "{details} {}", next.stdout_text());
    assert_eq!(remaining, "");
    assert_eq!(next.code, 0);
    assert_eq!(enter_count(&f), 1);
}

#[test]
fn retained_wrap_recovers_once_without_repaste() {
    for length in [90, 238] {
        check_recovery(length);
    }
}

fn check_recovery(length: usize) {
    let f = setup(&["start-after-paste", "backspace-ignored"]);
    let text = "x".repeat(length);
    f.refused(&send(&f, &text, KEY), "send-session-not-idle");
    f.idle();
    let before = f.calls().len();
    let status = attempt(&f, "status", &text).stdout_json();
    assert_eq!(status["data"]["outcome"], "not_submitted");
    assert_eq!(status["data"]["composer"], "wrapped_match");
    assert!(
        f.calls()[before..]
            .iter()
            .all(|call| call[0] != "send-keys")
    );
    assert_eq!(enter_count(&f), 0);
    let recovery = attempt(&f, "recover", &text);
    assert_eq!(recovery.code, 0, "{}", recovery.stdout_text());
    assert_ne!(attempt(&f, "recover", &text).code, 0);
    assert_eq!(enter_count(&f), 1);
    assert_eq!(
        f.calls()
            .iter()
            .filter(|call| call[0] == "paste-buffer")
            .count(),
        1
    );
}

#[test]
fn terminal_wrap_rejects_trailing_whitespace_and_mid_proof_edits() {
    for (marker, text, expected) in [
        (
            "bare-composer",
            format!("{} ", "x".repeat(90)),
            format!("{} ", "x".repeat(90)),
        ),
        (
            "draft-on-home",
            "x".repeat(90),
            "replacement draft".to_owned(),
        ),
    ] {
        let f = setup(&[marker]);
        assert_ne!(send(&f, &text, KEY).code, 0);
        assert_eq!(enter_count(&f), 0);
        assert_eq!(
            fs::read_to_string(f.root().join("composer")).unwrap(),
            expected
        );
    }
}

#[test]
fn unproven_terminal_wrap_preserves_composer() {
    let text = "x".repeat(90);
    for (marker, input) in [
        ("cursor-not-at-start", text.clone()),
        ("false-wrap", text.clone()),
        ("fail-capture-after-paste", text.clone()),
        ("replace-on-home", text.clone()),
        ("changed", format!("{text} draft")),
        ("hidden", format!("{text} ")),
        ("newline", format!("{}\n{}", &text[..78], &text[78..])),
        ("spaces", format!("{}  {}", &text[..78], &text[78..])),
    ] {
        let f = setup(&[marker]);
        fs::write(f.root().join("paste-replacement"), &input).unwrap();
        let out = send(&f, &text, KEY);
        assert_ne!(out.code, 0, "{marker}");
        assert_eq!(enter_count(&f), 0, "{marker}");
        assert_eq!(
            fs::read_to_string(f.root().join("composer")).unwrap(),
            input,
            "{marker}"
        );
        assert!(
            f.calls()
                .iter()
                .all(|call| call.last().unwrap() != "BSpace"),
            "{marker}"
        );
    }
}

#[path = "wrapped_latency.rs"]
mod wrapped_latency;

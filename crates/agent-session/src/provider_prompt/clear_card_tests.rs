//! The receipt-bound first prompt of `clear --initial-prompt-file` is a notice on the
//! live session card: never the last prompt, shown as the last message with the notice
//! row class. The same text without a receipt, or typed again later, stays a prompt.
use super::*;
use crate::conversation::clear_card::Receipt;
use pretty_assertions::assert_eq;
use row_classes::RowClass;
use serde_json::json;
use std::io::Write;

const CARD: &str = "Synthetic reset card\n\nSecond paragraph of the card.\n";
const LATER: &str = "later human request";

fn receipt(text: &str) -> Receipt {
    let digest = crate::send::claude_notice::sha256(text.as_bytes());
    serde_json::from_value(json!({"schema_version":"agent-session.clear-card.v1",
        "clear_id":"clear","provider":"synthetic","provider_session_id":"synthetic",
        "bytes":text.len(),"sha256":digest}))
    .unwrap()
}

fn append(path: &Path, row: Value) {
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{row}").unwrap();
}

fn wrapped(text: &str) -> String {
    format!("\n\n<pasted_content id=\"abcd\">\n{text}</pasted_content id=\"abcd\">\n")
}

fn claude_user(text: &str, uuid: &str) -> Value {
    json!({"type":"user","sessionId":"synthetic","isSidechain":false,"uuid":uuid,
        "promptSource":"typed","message":{"role":"user","content":text}})
}

fn claude_echoes(text: &str) -> Vec<Value> {
    let flat = text.replace('\n', " ");
    vec![
        json!({"type":"last-prompt","sessionId":"synthetic","lastPrompt":wrapped(text)}),
        json!({"type":"last-prompt","sessionId":"synthetic","lastPrompt":flat.trim()}),
        json!({"type":"queue-operation","operation":"enqueue","sessionId":"synthetic",
            "content":wrapped(text)}),
    ]
}

fn codex_rows(text: &str, turn: &str) -> Vec<Value> {
    vec![
        json!({"type":"response_item","payload":{"type":"message","role":"user",
            "content":[{"type":"input_text","text":text}],
            "internal_chat_message_metadata_passthrough":{"turn_id":turn,
                "content_item_kinds":["user.text"]}}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":text,
            "images":[],"local_images":[]}}),
    ]
}

fn assistant(provider: ProviderKind) -> Value {
    match provider {
        ProviderKind::Claude => json!({"type":"assistant","sessionId":"synthetic",
            "isSidechain":false,
            "message":{"role":"assistant","content":[{"type":"text","text":"ack"}]}}),
        ProviderKind::Codex => json!({"type":"event_msg",
            "payload":{"type":"agent_message","message":"ack"}}),
    }
}

fn open(provider: ProviderKind, path: &Path, card: Option<Receipt>) -> ProviderLastPromptTracker {
    let source = ProviderPromptSource {
        provider,
        session_id: "synthetic".to_string(),
        path: path.to_path_buf(),
    };
    let mut tracker = ProviderLastPromptTracker::open_source_with_validation(
        source, false, None, card, false, None, None,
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

fn card_rows(provider: ProviderKind, text: &str) -> Vec<Value> {
    match provider {
        ProviderKind::Claude => vec![claude_user(text, "card")],
        ProviderKind::Codex => codex_rows(text, "card-turn"),
    }
}

fn start(provider: ProviderKind, path: &Path, card_text: &str, with_card: bool) {
    fs::write(path, "").unwrap();
    if with_card {
        for row in card_rows(provider, card_text) {
            append(path, row);
        }
        append(path, assistant(provider));
    }
}

fn notice(tracker: &ProviderLastPromptTracker) -> Option<(String, Option<RowClass>)> {
    tracker
        .last_message()
        .filter(|message| message.role == "notice")
        .map(|message| (message.text, message.row_class))
}

#[test]
fn card_is_a_notice_not_the_last_prompt_cold_and_live() {
    for provider in [ProviderKind::Claude, ProviderKind::Codex] {
        for text in [CARD.to_string(), wrapped(CARD)] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("synthetic.jsonl");
            // Cold: the card and its echoes are already on disk.
            start(provider, &path, &text, true);
            if provider == ProviderKind::Claude {
                for echo in claude_echoes(CARD) {
                    append(&path, echo);
                }
            }
            let mut cold = open(provider, &path, Some(receipt(CARD)));
            assert_eq!(current(&mut cold), None, "{provider:?} cold prompt");
            // The assistant reply follows the card, so the notice is no longer last.
            assert_eq!(cold.last_message().unwrap().role, "assistant");

            // Live: the card and its echoes arrive after the tracker opened.
            start(provider, &path, &text, false);
            let mut live = open(provider, &path, Some(receipt(CARD)));
            for row in card_rows(provider, &text) {
                append(&path, row);
            }
            assert_eq!(current(&mut live), None, "{provider:?} live card");
            assert_eq!(
                notice(&live),
                Some((CARD.to_string(), Some(RowClass::Notice))),
                "{provider:?} live last message"
            );
            if provider == ProviderKind::Claude {
                for echo in claude_echoes(CARD) {
                    append(&path, echo);
                    assert_eq!(current(&mut live), None, "live echo");
                }
            }
        }
    }
}

#[test]
fn typed_copy_of_the_card_after_it_stays_a_prompt() {
    for provider in [ProviderKind::Claude, ProviderKind::Codex] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("synthetic.jsonl");
        start(provider, &path, CARD, true);
        let mut live = open(provider, &path, Some(receipt(CARD)));
        assert_eq!(current(&mut live), None);
        let typed = match provider {
            ProviderKind::Claude => vec![claude_user(CARD, "typed")],
            ProviderKind::Codex => codex_rows(CARD, "typed-turn"),
        };
        for row in typed {
            append(&path, row);
        }
        assert_eq!(
            current(&mut live),
            Some(CARD.to_string()),
            "{provider:?} live"
        );
        assert_eq!(live.last_message().unwrap().role, "user");
        let mut cold = open(provider, &path, Some(receipt(CARD)));
        assert_eq!(
            current(&mut cold),
            Some(CARD.to_string()),
            "{provider:?} cold"
        );
    }
}

#[test]
fn later_human_prompt_wins_over_the_card() {
    for provider in [ProviderKind::Claude, ProviderKind::Codex] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("synthetic.jsonl");
        start(provider, &path, CARD, true);
        match provider {
            ProviderKind::Claude => append(&path, claude_user(LATER, "later")),
            ProviderKind::Codex => codex_rows(LATER, "later-turn")
                .into_iter()
                .for_each(|row| append(&path, row)),
        }
        let mut cold = open(provider, &path, Some(receipt(CARD)));
        assert_eq!(current(&mut cold), Some(LATER.to_string()), "{provider:?}");
    }
}

#[test]
fn identical_text_without_a_matching_receipt_is_a_prompt() {
    for provider in [ProviderKind::Claude, ProviderKind::Codex] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("synthetic.jsonl");
        start(provider, &path, CARD, true);
        for card in [None, Some(receipt("Other card text"))] {
            let mut tracker = open(provider, &path, card);
            assert_eq!(
                current(&mut tracker),
                Some(CARD.to_string()),
                "{provider:?}"
            );
            assert_eq!(notice(&tracker), None);
        }
    }
}

/// The card is the conversation's first prompt; the same text after another prompt is a
/// person's message even though a receipt exists.
#[test]
fn card_text_after_an_earlier_prompt_stays_a_prompt() {
    for provider in [ProviderKind::Claude, ProviderKind::Codex] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("synthetic.jsonl");
        fs::write(&path, "").unwrap();
        match provider {
            ProviderKind::Claude => append(&path, claude_user("Earlier request", "earlier")),
            ProviderKind::Codex => codex_rows("Earlier request", "earlier-turn")
                .into_iter()
                .for_each(|row| append(&path, row)),
        }
        for row in card_rows(provider, CARD) {
            append(&path, row);
        }
        let mut cold = open(provider, &path, Some(receipt(CARD)));
        assert_eq!(
            current(&mut cold),
            Some(CARD.to_string()),
            "{provider:?} cold"
        );
        assert_eq!(notice(&cold), None);

        fs::write(&path, "").unwrap();
        let mut live = open(provider, &path, Some(receipt(CARD)));
        match provider {
            ProviderKind::Claude => append(&path, claude_user("Earlier request", "earlier")),
            ProviderKind::Codex => codex_rows("Earlier request", "earlier-turn")
                .into_iter()
                .for_each(|row| append(&path, row)),
        }
        for row in card_rows(provider, CARD) {
            append(&path, row);
        }
        assert_eq!(
            current(&mut live),
            Some(CARD.to_string()),
            "{provider:?} live"
        );
        assert_eq!(notice(&live), None);
    }
}

/// Claude Code 2.1.330 writes the command caveat, the `/clear` command row and its
/// local-command record ahead of the card in the conversation the clear opens.
fn claude_clear_command_rows() -> Vec<Value> {
    vec![
        json!({"type":"user","sessionId":"synthetic","isSidechain":false,"isMeta":true,
            "uuid":"caveat","promptId":"p-clear","message":{"role":"user","content":
            "<local-command-caveat>Caveat: the command below was run directly in Claude Code.</local-command-caveat>"}}),
        json!({"type":"user","sessionId":"synthetic","isSidechain":false,"uuid":"clear",
            "promptId":"p-clear","message":{"role":"user","content":
            "<command-name>/clear</command-name>\n            <command-message>clear</command-message>\n            <command-args></command-args>"}}),
        json!({"type":"system","subtype":"local_command","sessionId":"synthetic",
            "isSidechain":false,"isMeta":false,"uuid":"stdout",
            "content":"<local-command-stdout></local-command-stdout>"}),
    ]
}

/// #4560 live failure: the `/clear` command row ahead of the card must not close the gate.
#[test]
fn card_after_the_clear_command_rows_is_a_notice_cold_and_live() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("synthetic.jsonl");
    fs::write(&path, "").unwrap();
    for row in claude_clear_command_rows() {
        append(&path, row);
    }
    let mut live = open(ProviderKind::Claude, &path, Some(receipt(CARD)));
    append(&path, claude_user(CARD, "card"));
    assert_eq!(current(&mut live), None, "live card");
    assert_eq!(
        notice(&live),
        Some((CARD.to_string(), Some(RowClass::Notice))),
        "live last message"
    );
    let mut cold = open(ProviderKind::Claude, &path, Some(receipt(CARD)));
    assert_eq!(current(&mut cold), None, "cold card");
    assert_eq!(
        notice(&cold),
        Some((CARD.to_string(), Some(RowClass::Notice))),
        "cold last message"
    );
}

/// Claude's paste wrapper adds a newline after text that has none, so the inner text is
/// one byte longer than the receipt; only that single newline is forgiven.
#[test]
fn claude_pasted_card_without_final_newline_is_a_notice() {
    let card = CARD.trim_end_matches('\n');
    let paste = |text: &str| {
        format!("\n\n<pasted_content id=\"abcd\">\n{text}\n</pasted_content id=\"abcd\">\n")
    };
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("synthetic.jsonl");

    // Matches: the card with no final newline, and the card that ends in one (unchanged).
    for (text, receipt_text) in [(paste(card), card), (wrapped(CARD), CARD)] {
        start(ProviderKind::Claude, &path, &text, true);
        let mut cold = open(ProviderKind::Claude, &path, Some(receipt(receipt_text)));
        assert_eq!(current(&mut cold), None, "{receipt_text:?}");
    }

    // Anything else differing from the receipt stays a prompt.
    for (text, receipt_text) in [
        (paste(&format!("{card}\n")), card),
        (paste(&format!("{card}x")), card),
        (paste(&format!("{card}\n")), CARD),
    ] {
        start(ProviderKind::Claude, &path, &text, true);
        let mut cold = open(ProviderKind::Claude, &path, Some(receipt(receipt_text)));
        assert!(current(&mut cold).is_some(), "{text:?}");
    }
}

fn check_stateful_previews(text: &str, card: bool, broken_ledger: bool) {
    for provider in [ProviderKind::Codex, ProviderKind::Claude] {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path();
        let path = state.join("source.jsonl");
        fs::write(&path, "").unwrap();
        if broken_ledger {
            fs::create_dir_all(state.join("history/claude-notices/ledger.jsonl")).unwrap();
        }
        if card {
            crate::conversation::clear_card::save(
                &crate::CliContext {
                    state_dir: state.into(),
                    host: None,
                },
                "managed",
                provider.as_str(),
                "clear",
                "synthetic",
                text,
            )
            .unwrap();
            for row in card_rows(provider, text) {
                append(&path, row);
            }
        }
        let tracker = || {
            ProviderLastPromptTracker::open_source_unvalidated(
                ProviderPromptSource::for_history(provider.as_str(), "synthetic", path.clone())
                    .unwrap(),
                crate::notice::launch::Lookup::Missing,
                card.then(|| receipt(text)),
                Some(state.into()),
                None,
            )
            .unwrap()
        };
        let mut warm = tracker();
        assert_eq!(current(&mut warm), None);
        match provider {
            ProviderKind::Codex => {
                for row in codex_rows(text, "typed") {
                    append(&path, row);
                }
            }
            ProviderKind::Claude => append(&path, claude_user(text, "typed")),
        }
        let observed = [current(&mut tracker()), current(&mut warm)];
        assert_eq!(
            observed,
            [Some(text.to_owned()), Some(text.to_owned())],
            "{provider:?} cold and live"
        );
    }
}

#[test]
fn recovery_f3_header_card_does_not_consume_typed_copy() {
    check_stateful_previews(
        "<!-- agent-notice:v1 kind=runtime.resume source=fixture -->\n\nCard\n",
        true,
        false,
    );
}

#[test]
fn recovery_f10_prose_survives_ledger_error() {
    check_stateful_previews("Please explain agent-notice:v1", false, true);
}

#[test]
fn recovery_f9_typed_mailbox_alert_and_wake_are_prompts() {
    for kind in ["mailbox.alert", "mailbox.wake"] {
        let text = crate::notice::NoticeEnvelope::new(kind, "agent-session", None)
            .unwrap()
            .encode("Mailbox: 1 report\nRead: inbox\nShow: message")
            .unwrap();
        check_stateful_previews(&text, false, false);
    }
}

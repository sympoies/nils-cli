//! The first prompt sent by `clear --initial-prompt-file` is a machine notice row,
//! bound by its receipt and digest; the same text without a receipt stays user input.
use super::*;
use crate::provider_prompt::row_classes::RowClass;
use sha2::{Digest, Sha256};

const CARD: &str = "Synthetic reset card\n\nSecond paragraph.\n";
const PROVIDER_ID: &str = "11111111-1111-4111-8111-111111111111";

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn claude_rows(card_content: &str) -> Vec<serde_json::Value> {
    let user = |uuid: &str, content: &str| {
        serde_json::json!({"type":"user","sessionId":PROVIDER_ID,"uuid":uuid,
            "cwd":"/work/example","isSidechain":false,"version":"2.1.317",
            "timestamp":"2026-12-01T00:00:00Z","message":{"role":"user","content":content}})
    };
    vec![
        user("22222222-2222-4222-8222-222222222222", card_content),
        serde_json::json!({"type":"assistant","sessionId":PROVIDER_ID,
            "message":{"role":"assistant","content":[{"type":"text","text":"ack"}]}}),
        user("33333333-3333-4333-8333-333333333333", CARD),
    ]
}

fn codex_rows() -> Vec<serde_json::Value> {
    let user = |text: &str| {
        serde_json::json!({"type":"response_item","timestamp":"2026-12-01T00:00:00Z",
        "payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}})
    };
    let event = serde_json::json!({"type":"event_msg","payload":{"type":"user_message",
        "message":CARD,"images":[],"local_images":[]}});
    vec![
        serde_json::json!({"type":"session_meta","timestamp":"2026-12-01T00:00:00Z",
            "payload":{"id":PROVIDER_ID,"cwd":"/work/example","source":"cli",
            "timestamp":"2026-12-01T00:00:00Z"}}),
        user(CARD),
        event,
        serde_json::json!({"type":"response_item","payload":{"type":"message","role":"assistant",
            "content":[{"type":"output_text","text":"ack"}]}}),
        user(CARD),
    ]
}

fn catalog(
    root: &Path,
    provider: &str,
    rows: &[serde_json::Value],
    receipt: bool,
) -> (HistoryCatalog, String) {
    let directory = root.join("provider/project");
    fs::create_dir_all(&directory).unwrap();
    let body: String = rows.iter().map(|row| format!("{row}\n")).collect();
    fs::write(directory.join(format!("{PROVIDER_ID}.jsonl")), body).unwrap();
    let state = root.join("state");
    fs::create_dir_all(state.join("sessions/managed")).unwrap();
    if receipt {
        let dir = state.join("sessions/managed/clear-cards");
        fs::create_dir_all(&dir).unwrap();
        crate::write_private_file(
            &dir.join(format!("{PROVIDER_ID}.json")),
            serde_json::json!({"schema_version":"agent-session.clear-card.v1",
                "clear_id":"44444444-4444-4444-8444-444444444444","provider":provider,
                "provider_session_id":PROVIDER_ID,"bytes":CARD.len(),
                "sha256":digest(CARD.as_bytes())})
            .to_string()
            .as_bytes(),
        )
        .unwrap();
    }
    let catalog = HistoryCatalog::new(
        vec![HistorySource {
            provider: provider.into(),
            agent_profile: None,
            root: root.join("provider"),
        }],
        archive_root(&state),
        star_root(&state),
    )
    .with_session_state_dir(state);
    (catalog, stable_history_id(provider, None, PROVIDER_ID))
}

fn roles(page: &HistoryMessagesPage) -> Vec<(&str, Option<RowClass>)> {
    page.messages
        .iter()
        .filter(|message| message.role != "assistant")
        .map(|message| (message.role.as_str(), message.row_class))
        .collect()
}

#[test]
fn receipt_bound_card_is_a_notice_row_in_every_direction_and_a_typed_copy_stays_user() {
    let wrapped =
        format!("\n\n<pasted_content id=\"abcd\">\n{CARD}</pasted_content id=\"abcd\">\n");
    for (provider, rows) in [
        ("claude", claude_rows(CARD)),
        ("claude", claude_rows(&wrapped)),
        ("codex", codex_rows()),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (catalog, history) = catalog(temp.path(), provider, &rows, true);
        let expected = vec![("notice", Some(RowClass::Notice)), ("user", None)];
        for direction in [
            HistoryMessageDirection::Forward,
            HistoryMessageDirection::Latest,
        ] {
            let page = catalog
                .messages_with_parts(&history, None, 10, direction, true)
                .unwrap();
            assert_eq!(roles(&page), expected, "{provider} {direction:?}");
            let card = &page.messages[0];
            assert_eq!(card.text, CARD, "{provider}: Copy keeps the full text");
            assert!(!card.human_prompt && card.prompt_request.is_none());
            assert!(card.parts.as_ref().unwrap().is_empty());
            let typed = page.messages.last().unwrap();
            assert_eq!(typed.text, CARD, "{provider}: typed text is unchanged");
        }
        let mut cursor = None;
        let mut seen = Vec::new();
        let mut direction = HistoryMessageDirection::Latest;
        loop {
            let page = catalog
                .messages_with_parts(&history, cursor.as_deref(), 1, direction, true)
                .unwrap();
            seen.extend(page.messages.iter().map(|m| (m.role.clone(), m.row_class)));
            match page.older_cursor {
                Some(next) => {
                    cursor = Some(next);
                    direction = HistoryMessageDirection::Older;
                }
                None => break,
            }
        }
        assert_eq!(
            seen.iter().filter(|(role, _)| role == "notice").count(),
            1,
            "{provider}: paging one row at a time keeps the card once: {seen:?}"
        );
    }
}

#[test]
fn identical_first_message_without_a_receipt_stays_user() {
    for (provider, rows) in [("claude", claude_rows(CARD)), ("codex", codex_rows())] {
        let temp = tempfile::tempdir().unwrap();
        let (catalog, history) = catalog(temp.path(), provider, &rows, false);
        let page = catalog
            .messages_with_parts(&history, None, 10, HistoryMessageDirection::Forward, true)
            .unwrap();
        assert_eq!(
            roles(&page),
            vec![("user", None), ("user", None)],
            "{provider}"
        );
    }
}

#[test]
fn receipt_with_a_different_digest_binds_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let (catalog, history) = catalog(temp.path(), "claude", &claude_rows("Other text"), true);
    let page = catalog
        .messages_with_parts(&history, None, 10, HistoryMessageDirection::Forward, true)
        .unwrap();
    assert_eq!(roles(&page).first(), Some(&("user", None)));
}

#[test]
fn session_previews_skip_the_bound_card_but_keep_later_human_prompts() {
    let human = |rows: &mut Vec<serde_json::Value>, provider: &str| {
        rows.pop();
        rows.push(if provider == "claude" {
            serde_json::json!({"type":"user","sessionId":PROVIDER_ID,"uuid":"55555555-5555-4555-8555-555555555555",
                "cwd":"/work/example","isSidechain":false,"version":"2.1.317",
                "timestamp":"2026-12-01T00:00:01Z","message":{"role":"user","content":"later human request"}})
        } else {
            serde_json::json!({"type":"response_item","timestamp":"2026-12-01T00:00:01Z",
                "payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"later human request"}]}})
        });
        if provider == "codex" {
            rows.push(
                serde_json::json!({"type":"event_msg","payload":{"type":"user_message",
                "message":"later human request","images":[],"local_images":[]}}),
            );
        }
    };
    for provider in ["claude", "codex"] {
        let mut rows = if provider == "claude" {
            claude_rows(CARD)
        } else {
            codex_rows()
        };
        let temp = tempfile::tempdir().unwrap();
        let (card_only, _) = {
            let mut only = rows.clone();
            only.pop();
            catalog(temp.path(), provider, &only, true)
        };
        let page = card_only.list(provider, None, None, None, 10).unwrap();
        let session = &page.sessions[0];
        assert_eq!(session.first_user_prompt_preview, None, "{provider} first");
        assert_eq!(session.last_user_prompt_preview, None, "{provider} last");

        human(&mut rows, provider);
        let temp = tempfile::tempdir().unwrap();
        let (with_human, _) = catalog(temp.path(), provider, &rows, true);
        let page = with_human.list(provider, None, None, None, 10).unwrap();
        let session = &page.sessions[0];
        assert_eq!(
            session.first_user_prompt_preview.as_deref(),
            Some("later human request"),
            "{provider} first"
        );
        assert_eq!(
            session.last_user_prompt_preview.as_deref(),
            Some("later human request"),
            "{provider} last"
        );
    }
}

fn earlier_request(provider: &str) -> Vec<serde_json::Value> {
    if provider == "claude" {
        vec![serde_json::json!({"type":"user","sessionId":PROVIDER_ID,
            "uuid":"66666666-6666-4666-8666-666666666666","cwd":"/work/example",
            "isSidechain":false,"version":"2.1.317","timestamp":"2026-12-01T00:00:00Z",
            "message":{"role":"user","content":"Earlier request"}})]
    } else {
        vec![
            serde_json::json!({"type":"response_item","timestamp":"2026-12-01T00:00:00Z",
                "payload":{"type":"message","role":"user",
                "content":[{"type":"input_text","text":"Earlier request"}]}}),
            serde_json::json!({"type":"event_msg","payload":{"type":"user_message",
                "message":"Earlier request","images":[],"local_images":[]}}),
        ]
    }
}

/// The card is the first user row of the conversation. The same text after another
/// human message is a person's message even though a receipt exists.
#[test]
fn receipt_binds_only_the_first_user_row() {
    for provider in ["claude", "codex"] {
        let mut rows = if provider == "claude" {
            claude_rows(CARD)
        } else {
            codex_rows()
        };
        let at = usize::from(provider == "codex");
        for (index, row) in earlier_request(provider).into_iter().enumerate() {
            rows.insert(at + index, row);
        }
        let temp = tempfile::tempdir().unwrap();
        let (catalog, history) = catalog(temp.path(), provider, &rows, true);
        let page = catalog
            .messages_with_parts(&history, None, 20, HistoryMessageDirection::Forward, true)
            .unwrap();
        assert!(
            roles(&page)
                .iter()
                .all(|(role, class)| *role == "user" && class.is_none()),
            "{provider}: {:?}",
            roles(&page)
        );
    }
}

/// Provider context injected ahead of the prompt is not a user row.
#[test]
fn injected_codex_context_before_the_card_does_not_unbind_it() {
    let mut rows = codex_rows();
    rows.insert(
        1,
        serde_json::json!({"type":"response_item","timestamp":"2026-12-01T00:00:00Z",
            "payload":{"type":"message","role":"user","content":[{"type":"input_text",
            "text":"<environment_context>\n  <cwd>/work/example</cwd>\n</environment_context>"}]}}),
    );
    let temp = tempfile::tempdir().unwrap();
    let (catalog, history) = catalog(temp.path(), "codex", &rows, true);
    let page = catalog
        .messages_with_parts(&history, None, 20, HistoryMessageDirection::Forward, true)
        .unwrap();
    assert_eq!(
        page.messages
            .iter()
            .filter(|m| m.role == "notice" && m.text == CARD)
            .count(),
        1,
        "the card binds behind the injected context: {:?}",
        roles(&page)
    );
    assert_eq!(page.messages.last().unwrap().role, "user");
}

/// A typed copy of the card directly after it is still a person's prompt in previews.
#[test]
fn typed_copy_right_after_the_card_stays_a_preview_prompt() {
    for provider in ["claude", "codex"] {
        let mut rows = if provider == "claude" {
            claude_rows(CARD)
        } else {
            codex_rows()
        };
        if provider == "codex" {
            rows.push(
                serde_json::json!({"type":"event_msg","payload":{"type":"user_message",
                "message":CARD,"images":[],"local_images":[]}}),
            );
        }
        let temp = tempfile::tempdir().unwrap();
        let (catalog, _) = catalog(temp.path(), provider, &rows, true);
        let page = catalog.list(provider, None, None, None, 10).unwrap();
        let session = &page.sessions[0];
        assert_eq!(
            session.first_user_prompt_preview.as_deref(),
            Some(CARD.trim()),
            "{provider}"
        );
        assert_eq!(
            session.last_user_prompt_preview.as_deref(),
            Some(CARD.trim()),
            "{provider}"
        );
    }
}

/// Claude Code 2.1.330 starts the conversation a `/clear` opens with the command's caveat,
/// the `/clear` command row and its local-command record; the card follows them.
fn claude_after_clear_rows() -> Vec<serde_json::Value> {
    let row = |extra: serde_json::Value| {
        let mut row = serde_json::json!({"sessionId":PROVIDER_ID,"cwd":"/work/example",
            "isSidechain":false,"version":"2.1.330","timestamp":"2026-12-01T00:00:00Z",
            "userType":"external","entrypoint":"cli"});
        row.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        row
    };
    let mut rows = vec![
        row(serde_json::json!({"type":"user","isMeta":true,
            "uuid":"77777777-7777-4777-8777-777777777771","promptId":"p-clear",
            "message":{"role":"user","content":"<local-command-caveat>Caveat: the command below was run directly in Claude Code.</local-command-caveat>"}})),
        row(
            serde_json::json!({"type":"user","uuid":"77777777-7777-4777-8777-777777777772",
            "promptId":"p-clear","message":{"role":"user","content":
            "<command-name>/clear</command-name>\n            <command-message>clear</command-message>\n            <command-args></command-args>"}}),
        ),
        row(
            serde_json::json!({"type":"system","subtype":"local_command","isMeta":false,
            "level":"info","uuid":"77777777-7777-4777-8777-777777777773",
            "content":"<local-command-stdout></local-command-stdout>"}),
        ),
    ];
    rows.extend(claude_rows(CARD));
    rows
}

/// #4560 live failure: the `/clear` command row ahead of the card is not a human row.
#[test]
fn card_after_the_clear_command_rows_is_a_notice_in_history_and_previews() {
    let temp = tempfile::tempdir().unwrap();
    let rows = claude_after_clear_rows();
    let (pages, history) = catalog(temp.path(), "claude", &rows, true);
    for direction in [
        HistoryMessageDirection::Forward,
        HistoryMessageDirection::Latest,
    ] {
        let page = pages
            .messages_with_parts(&history, None, 20, direction, true)
            .unwrap();
        let card = page
            .messages
            .iter()
            .find(|message| message.text == CARD)
            .unwrap();
        assert_eq!(
            (card.role.as_str(), card.row_class),
            ("notice", Some(RowClass::Notice)),
            "{direction:?}: {:?}",
            roles(&page)
        );
        assert_eq!(page.messages.last().unwrap().role, "user", "typed copy");
    }
    let mut cursor = None;
    let mut direction = HistoryMessageDirection::Latest;
    let mut notices = 0;
    loop {
        let page = pages
            .messages_with_parts(&history, cursor.as_deref(), 1, direction, true)
            .unwrap();
        notices += page.messages.iter().filter(|m| m.role == "notice").count();
        let Some(next) = page.older_cursor else { break };
        cursor = Some(next);
        direction = HistoryMessageDirection::Older;
    }
    assert_eq!(notices, 1, "older paging keeps the card once");

    let mut only_card = rows.clone();
    only_card.pop();
    let temp = tempfile::tempdir().unwrap();
    let (previews, _) = catalog(temp.path(), "claude", &only_card, true);
    let page = previews.list("claude", None, None, None, 10).unwrap();
    let session = &page.sessions[0];
    assert_eq!(session.first_user_prompt_preview, None, "first");
    assert_eq!(session.last_user_prompt_preview, None, "last");
}

/// A shell-escape pair between `/clear` and the card is not a human row, so it must not end
/// the scan for the card (the card stays bound as a notice).
#[test]
fn shell_escape_rows_before_the_card_do_not_unbind_it() {
    let temp = tempfile::tempdir().unwrap();
    let mut rows = claude_after_clear_rows();
    let shell = |uuid: &str, content: &str| {
        serde_json::json!({"type":"user","sessionId":PROVIDER_ID,"uuid":uuid,
            "cwd":"/work/example","isSidechain":false,"version":"2.1.330",
            "timestamp":"2026-12-01T00:00:00Z","message":{"role":"user","content":content}})
    };
    rows.splice(
        3..3,
        [
            shell(
                "77777777-7777-4777-8777-777777777774",
                "<bash-input>ls</bash-input>",
            ),
            shell(
                "77777777-7777-4777-8777-777777777775",
                "<bash-stdout>a</bash-stdout><bash-stderr></bash-stderr>",
            ),
        ],
    );
    let (pages, history) = catalog(temp.path(), "claude", &rows, true);
    let page = pages
        .messages_with_parts(&history, None, 20, HistoryMessageDirection::Forward, true)
        .unwrap();
    let card = page
        .messages
        .iter()
        .find(|message| message.text == CARD && message.row_class == Some(RowClass::Notice));
    assert!(card.is_some(), "{:?}", roles(&page));
}

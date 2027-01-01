use super::*;
use crate::agy::send::{Confirmation, SendRefusal};
use crate::agy::turn::FIRST_PROMPT_REQUEST;
use pretty_assertions::assert_eq;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

#[tokio::test]
async fn permission_without_a_reject_option_is_cancelled_and_fences_control() {
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let capture = Capture::new(&context, "fixture");
    for options in [
        json!([{"kind":"allow_once","optionId":"allow"}]),
        json!([{"kind":"reject_once","optionId":""}]),
        json!([
            {"kind":"reject_once","optionId":"shared"},
            {"kind":"allow_once","optionId":"shared"}
        ]),
    ] {
        let mut provider_input = Vec::new();
        let error = handle_provider_message(
            &mut provider_input,
            &json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "session/request_permission",
                "params": {"options": options},
            }),
            None,
            &capture,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "agy-acp-permission-unverified");
        assert_eq!(
            serde_json::from_slice::<Value>(&provider_input).unwrap(),
            json!({"jsonrpc":"2.0","id":21,"result":{"outcome":{"outcome":"cancelled"}}})
        );
    }
}

#[tokio::test]
async fn provider_cannot_use_client_terminal_capabilities() {
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let capture = Capture::new(&context, "fixture");
    let mut provider_input = Vec::new();
    handle_provider_message(
        &mut provider_input,
        &json!({"jsonrpc":"2.0","id":22,"method":"terminal/create"}),
        None,
        &capture,
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&provider_input).unwrap(),
        json!({"jsonrpc":"2.0","id":22,"error":{"code":-32601,"message":"Method not available"}})
    );
}

#[tokio::test]
async fn either_provider_mode_update_can_fence_a_ready_bridge() {
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let capture = Capture::new(&context, "fixture");
    for update in [
        json!({"sessionUpdate":"current_mode_update","currentModeId":"auto"}),
        json!({"sessionUpdate":"config_option_update","configOptions":[
            {"id":"mode","type":"select","currentValue":"auto"}
        ]}),
    ] {
        let payload = format!(
            "{}\n",
            json!({"jsonrpc":"2.0","method":"session/update","params":{
                "sessionId":"fixture-session","update":update
            }})
        );
        let mut frames =
            FrameReader::new(BufReader::new(std::io::Cursor::new(payload.into_bytes())));
        let mut provider_input = Vec::new();
        let view = std::sync::Arc::new(std::sync::Mutex::new(crate::agy::turn::View::Idle));
        let (_commands, receive) = mpsc::channel(1);
        let mut turns = Turns::new(
            crate::agy::turn::Tracker::new(Conversation::new("fixture-session"), view),
            receive,
            Box::new(|_| true),
        );
        let policy = Policy::deny_all();
        let error = drain(
            &context,
            &mut provider_input,
            &mut frames,
            &Conversation::new("fixture-session"),
            "/example/workspace",
            None,
            MODE,
            &mut turns,
            None,
            &policy,
            &capture,
            None,
            |_| unreachable!("no login recovery"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "agy-autonomous-mode-unverified", "{update}");
        assert!(provider_input.is_empty());
    }
}

#[tokio::test]
async fn permission_outside_a_turn_is_rejected_and_audited() {
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let text = crate::agy::wake_tests::permission_request("printf synthetic-command");
    let frame: Value = serde_json::from_str(&text).unwrap();
    let conversation = frame["params"]["sessionId"].as_str().unwrap();
    let policy = Policy::load(&context, "fixture", directory.path()).unwrap();
    let capture = Capture::new(&context, "fixture");
    let mut frames = FrameReader::new(BufReader::new(std::io::Cursor::new(
        format!("{text}\n").into_bytes(),
    )));
    let (_commands, receive) = mpsc::channel(1);
    let view = std::sync::Arc::new(std::sync::Mutex::new(crate::agy::turn::View::Idle));
    let tracker = crate::agy::turn::Tracker::new(Conversation::new(conversation), view);
    let mut turns = Turns::new(tracker, receive, Box::new(|_| true));
    let mut input = Vec::new();
    assert!(
        drain(
            &context,
            &mut input,
            &mut frames,
            &Conversation::new(conversation),
            "/example/workspace",
            None,
            "default",
            &mut turns,
            None,
            &policy,
            &capture,
            None,
            |_| unreachable!("no login recovery"),
        )
        .await
        .is_err()
    );
    let reply: Value = serde_json::from_slice(&input).unwrap();
    assert_eq!(reply["result"]["outcome"]["optionId"], "reject");
    let audit =
        std::fs::read_to_string(context.state_dir.join("agy-approvals/fixture.jsonl")).unwrap();
    let row: Value = serde_json::from_str(&audit).unwrap();
    assert_eq!(row["reason"], "outside-active-turn");
    assert!(!audit.contains("synthetic-command"));
}

#[tokio::test]
async fn idle_permission_queue_is_refused_queue_before_a_prompt() {
    for initial in [true, false] {
        let root = nils_test_support::tempdir::ScopedTempDir::new();
        let context = crate::CliContext {
            state_dir: root.path().join("state"),
            host: None,
        };
        let policy = Policy::load(&context, "fixture", root.path()).unwrap();
        let capture = Capture::new(&context, "fixture");
        let frame: Value =
            serde_json::from_str(&crate::agy::wake_tests::permission_request("pwd")).unwrap();
        let conversation = frame["params"]["sessionId"].as_str().unwrap();
        let payload = format!("{frame}\n");
        let mut frames =
            FrameReader::new(BufReader::new(std::io::Cursor::new(payload.into_bytes())));
        let (commands, receive) = mpsc::channel(1);
        let view = std::sync::Arc::new(std::sync::Mutex::new(crate::agy::turn::View::Idle));
        let tracker = crate::agy::turn::Tracker::new(Conversation::new(conversation), view);
        let mut turns = Turns::new(tracker, receive, Box::new(|_| true));
        let mut input = Vec::new();
        let (reply, _result) = oneshot::channel();
        if !initial {
            commands
                .try_send(crate::agy::turn::Command::Send {
                    text: "fixture".into(),
                    reply,
                    finished: oneshot::channel().1,
                    delivery: None,
                })
                .unwrap();
        }
        let _ = drain(
            &context,
            &mut input,
            &mut frames,
            &Conversation::new(conversation),
            "/example/workspace",
            None,
            "default",
            &mut turns,
            initial.then_some("fixture"),
            &policy,
            &capture,
            None,
            |_| unreachable!("no login recovery"),
        )
        .await;
        let response = input
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
            .find(|row| row["id"] == frame["id"])
            .unwrap();
        assert_eq!(response["result"]["outcome"]["optionId"], "reject");
    }
}

#[tokio::test]
async fn conflicting_mode_is_refused_before_setup_ack() {
    let payload = concat!(
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":{"sessionUpdate":"current_mode_update","currentModeId":"default"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":{"sessionUpdate":"config_option_update","configOptions":[{"id":"mode","type":"select","currentValue":"auto"}]}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":5,"result":{}}"#,
        "\n",
    );
    let mut output = BufReader::new(std::io::Cursor::new(payload.as_bytes()));
    let policy = Policy::deny_all();
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let capture = Capture::new(&context, "fixture");
    let result = select_mode(
        &mut Vec::new(),
        &mut output,
        &policy,
        "fixture",
        "default",
        None,
        &capture,
        &SETUP_EXCHANGE,
        None,
        "fixture",
    )
    .await;
    assert_eq!(
        result.as_ref().err().map(CliError::code),
        Some("agy-autonomous-mode-unverified"),
    );
}

#[tokio::test]
async fn frame_reader_retains_the_receipt_turn_of_a_partial_frame() {
    let (mut provider, output) = tokio::io::duplex(1024);
    let frame = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"session/request_permission\"}\n";
    let (first, rest) = frame.split_at(16);
    provider.write_all(first).await.unwrap();
    let mut reader = FrameReader::new(BufReader::new(output));
    assert!(futures_util::FutureExt::now_or_never(reader.receive(None)).is_none());
    provider.write_all(rest).await.unwrap();
    let received = reader.receive(Some(100)).await.unwrap();
    assert_eq!(received.turn, None);
    assert_eq!(received.message["id"], 1);
}

/// agy 1.6.0 without a usable login answers `session/new` with this JSON-RPC
/// error after a normal `initialize` result (captured from `agy acp` under an
/// empty HOME).
#[tokio::test]
async fn unauthenticated_session_new_is_a_not_logged_in_refusal() {
    let frames = concat!(
        r#"{"jsonrpc":"2.0","result":{"protocolVersion":1,"agentInfo":{"name":"Antigravity ACP Server","version":"1.6.0"},"authMethods":[{"id":"oauth-personal","name":"Continue with Google"}]},"id":1}"#,
        "\n",
        r#"{"jsonrpc":"2.0","error":{"code":-32000,"message":"Authentication required"},"id":2}"#,
        "\n",
    );
    let mut provider_input = Vec::new();
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let capture = Capture::new(&context, "fixture");
    let error = handshake(
        &mut provider_input,
        &mut BufReader::new(frames.as_bytes()),
        &Policy::deny_all(),
        "/example/workspace",
        None,
        &capture,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(error.code(), "agy-not-logged-in");
}

#[tokio::test]
async fn other_provider_errors_stay_invalid_frames() {
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let capture = Capture::new(&context, "fixture");
    for error in [
        r#"{"code":-32000,"message":"Something else"}"#,
        r#"{"code":-32603,"message":"Authentication required"}"#,
    ] {
        let frames = format!(
            "{{\"jsonrpc\":\"2.0\",\"result\":{{\"protocolVersion\":1}},\"id\":1}}\n{{\"jsonrpc\":\"2.0\",\"error\":{error},\"id\":2}}\n"
        );
        let mut provider_input = Vec::new();
        let result = handshake(
            &mut provider_input,
            &mut BufReader::new(frames.as_bytes()),
            &Policy::deny_all(),
            "/example/workspace",
            None,
            &capture,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(result.code(), "agy-acp-invalid-frame");
    }
}

/// agy 1.6.0 acknowledges a set to the mode the session already reports and
/// sends no `current_mode_update`, because nothing changed.
#[tokio::test]
async fn noop_set_mode_is_confirmed_by_ack_and_initial_state() {
    let session = json!({"modes": {
        "currentModeId": "default",
        "availableModes": [{"id": "default"}, {"id": "plan"}],
    }});
    let policy = Policy::deny_all();
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let capture = Capture::new(&context, "fixture");

    let ack = concat!(r#"{"jsonrpc":"2.0","id":5,"result":{}}"#, "\n");
    let mut output = BufReader::new(std::io::Cursor::new(ack.as_bytes()));
    let applied = apply_session_options(
        &mut Vec::new(),
        &mut output,
        &policy,
        &session,
        "fixture",
        None,
        &capture,
        &SETUP_EXCHANGE,
        None,
        "fixture",
    )
    .await;
    assert_eq!(applied.as_ref().err().map(CliError::code), None);
    assert_eq!(applied.unwrap().mode, "default");

    let conflicting = concat!(
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":{"sessionUpdate":"current_mode_update","currentModeId":"auto"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":5,"result":{}}"#,
        "\n",
    );
    let mut output = BufReader::new(std::io::Cursor::new(conflicting.as_bytes()));
    let refused = apply_session_options(
        &mut Vec::new(),
        &mut output,
        &policy,
        &session,
        "fixture",
        None,
        &capture,
        &SETUP_EXCHANGE,
        None,
        "fixture",
    )
    .await;
    assert_eq!(
        refused.as_ref().err().map(CliError::code),
        Some("agy-autonomous-mode-unverified"),
    );
}

fn tool_result(output: Value) -> String {
    let update = |kind: &str, status: &str, mut fields: Value| {
        fields["sessionUpdate"] = json!(kind);
        fields["toolCallId"] = json!("tool");
        fields["status"] = json!(status);
        json!({"jsonrpc":"2.0", "method":"session/update",
            "params":{"sessionId":"fixture", "update":fields}})
    };
    format!(
        "{}\n{}\n{}\n",
        update("tool_call", "in_progress", json!({})),
        update("tool_call_update", "completed", output),
        json!({"jsonrpc":"2.0","id":100,"result":{"stopReason":"end_turn"}})
    )
}

async fn finish_turn(result: Value) {
    let payload = tool_result(result);
    assert!(payload.lines().nth(1).unwrap().len() > 64 * 1024);
    let mut frames = FrameReader::new(BufReader::new(payload.as_bytes()));
    let (_commands, receive) = mpsc::channel(1);
    let view = std::sync::Arc::new(std::sync::Mutex::new(crate::agy::turn::View::Idle));
    let tracker = crate::agy::turn::Tracker::new(Conversation::new("fixture"), view);
    let mut turns = Turns::new(tracker, receive, Box::new(|_| true));
    let mut input = Vec::new();
    turns.prompt(&mut input, "fixture", "read").await.unwrap();
    for line in payload.split_inclusive('\n') {
        let frame = frames.receive(turns.approval_turn()).await;
        assert_eq!(frame.as_ref().err().map(CliError::code), None);
        let frame = frame.unwrap();
        assert_eq!(frame.size, line.len());
        if line.len() > FRAME_LIMIT {
            assert_eq!(frame.message["params"]["update"]["rawOutput"], Value::Null);
        }
        turns.observe(&frame.message);
    }
    assert!(turns.idle());
    turns.prompt(&mut input, "fixture", "next").await.unwrap();
}

#[tokio::test]
async fn large_tool_result_finishes_the_turn_and_allows_another_prompt() {
    let output = "x".repeat(35_000);
    finish_turn(json!({"rawOutput":output, "content":[{"type":"text","text":output}]})).await;
}

#[tokio::test]
async fn short_edit_with_whole_file_diff_finishes_the_turn() {
    let old = "value = 1\n".repeat(6600);
    let new = old.replacen("1", "2", 1);
    finish_turn(json!({"name":"edit_file","content":[
        {"type":"diff","path":"sample.py","oldText":old,"newText":new}
    ]}))
    .await;
}

#[tokio::test]
async fn oversized_tool_result_keeps_the_completion_and_next_frame() {
    let output = "x\\\"".repeat(FRAME_LIMIT / 4);
    finish_turn(json!({"rawOutput":output})).await;
}

#[tokio::test]
async fn invalid_provider_frames_report_only_reason_and_wire_size() {
    for (line, reason) in [
        ("synthetic-private\n", "invalid JSON"),
        ("synthetic-private", "invalid JSON"),
        (
            "{\"jsonrpc\":\"synthetic-private\"}\n",
            "wrong JSON-RPC version",
        ),
    ] {
        let error = provider_frame(&mut line.as_bytes()).await.err().unwrap();
        assert_eq!(error.code(), "agy-acp-invalid-frame");
        assert_eq!(
            error.message(),
            format!(
                "agy ACP {reason} ({} bytes, limit {FRAME_LIMIT} bytes)",
                line.len()
            )
        );
    }
}

#[tokio::test]
async fn an_oversized_permission_cannot_approve_an_otherwise_allowed_command() {
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let policy = Policy::load(&context, "fixture", directory.path()).unwrap();
    let mut request: Value =
        serde_json::from_str(&crate::agy::wake_tests::permission_request("pwd")).unwrap();
    request["params"]["padding"] = json!("x".repeat(FRAME_LIMIT));
    let conversation = request["params"]["sessionId"].as_str().unwrap();
    let payload = format!("{request}\n");
    let mut frames = FrameReader::new(BufReader::new(payload.as_bytes()));
    let (_commands, receive) = mpsc::channel(1);
    let view = std::sync::Arc::new(std::sync::Mutex::new(crate::agy::turn::View::Idle));
    let tracker = crate::agy::turn::Tracker::new(Conversation::new(conversation), view);
    let mut turns = Turns::new(tracker, receive, Box::new(|_| true));
    turns
        .prompt(&mut Vec::new(), conversation, "read")
        .await
        .unwrap();
    let mut input = Vec::new();
    let error = drain(
        &context,
        &mut input,
        &mut frames,
        &Conversation::new(conversation),
        "/example/workspace",
        None,
        MODE,
        &mut turns,
        None,
        &policy,
        &Capture::new(&context, "fixture"),
        None,
        |_| unreachable!("no login recovery"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code(), "agy-acp-permission-unverified");
    assert_eq!(
        serde_json::from_slice::<Value>(&input).unwrap(),
        json!({"jsonrpc":"2.0","id":900,"result":{"outcome":{"outcome":"cancelled"}}})
    );
}

#[tokio::test]
async fn oversized_unidentified_response_fails_closed_without_its_contents() {
    let line = format!(
        "{}\n",
        json!({"jsonrpc":"2.0","id":100,
        "result":{"text":"private".repeat(FRAME_LIMIT / 6)}})
    );
    let error = provider_frame(&mut line.as_bytes()).await.err().unwrap();
    let record = refusal_record(&error);
    assert!(!record.contains("private"));
    assert_eq!(
        frame_refusal(record.as_bytes()).unwrap().message(),
        error.message()
    );
    assert_eq!(
        error.message(),
        format!(
            "agy ACP oversized frame ({} bytes, limit {FRAME_LIMIT} bytes)",
            line.len()
        )
    );
}

#[tokio::test]
async fn wrong_acp_version_still_fails_identity_verification() {
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let line = concat!(
        r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":7}}"#,
        "\n"
    );
    let error = initialize(
        &mut Vec::new(),
        &mut line.as_bytes(),
        &Policy::deny_all(),
        &Capture::new(&context, "fixture"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code(), "agy-acp-identity-unverified");
    assert_eq!(
        error.message(),
        format!(
            "agy ACP wrong protocol version ({} bytes, limit {FRAME_LIMIT} bytes)",
            line.len()
        )
    );
}

#[tokio::test]
async fn unterminated_oversized_lines_fail_while_the_writer_stays_open() {
    for (prefix, count) in [("", 2 * FRAME_LIMIT), ("{\"content\":\"", 9 * FRAME_LIMIT)] {
        let line = format!("{prefix}{}", "x".repeat(count));
        let (_writer, held_open) = tokio::io::duplex(64);
        let mut reader = FrameReader::new(BufReader::new(line.as_bytes().chain(held_open)));
        let result = futures_util::FutureExt::now_or_never(reader.receive(None));
        assert!(
            result.is_some(),
            "oversized input still waiting for LF: {count} bytes"
        );
        let error = result.unwrap().err().unwrap();
        assert!(error.message().contains("oversized frame"));
    }
}

#[test]
fn startup_reports_the_frame_reason_and_size_without_provider_text() {
    let provider = crate::agy::wake_tests::PROVIDER.replace(
        r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#,
        "private-invalid",
    );
    let harness = crate::agy::turn_tests::harness_with(&provider);
    let error = harness.start_idle_outcome("agy-frame").unwrap_err();
    assert_eq!(error.code(), "agy-acp-invalid-frame");
    assert_eq!(
        error.message(),
        format!("agy ACP invalid JSON (16 bytes, limit {FRAME_LIMIT} bytes)")
    );
}

const ABANDONED: &str = "3e2f7a41-9c05-4d68-b2a1-8f04c6d92e13";

// A refused clear left session/new unanswered. The idle select consumed
// only the beginning of its reply before the next command arrived.
async fn split_late_answer() -> (
    ClearState,
    FrameReader<BufReader<tokio::io::DuplexStream>>,
    tokio::io::DuplexStream,
) {
    let mut state = ClearState::default();
    state.abandon(&[CLEAR_REQUEST], None);
    state.note_unanswered_session_new();
    let (mut provider, output) = tokio::io::duplex(1024);
    let mut frames = FrameReader::new(BufReader::new(output));
    let answer = json!({"jsonrpc":"2.0","id":CLEAR_REQUEST,"result":{"sessionId":ABANDONED}});
    let line = format!("{answer}\n");
    let (start, rest) = line.as_bytes().split_at(16);
    provider.write_all(start).await.unwrap();
    assert!(futures_util::FutureExt::now_or_never(frames.receive(None)).is_none());
    provider.write_all(rest).await.unwrap();
    (state, frames, provider)
}

fn idle_turns(conversation: &str) -> Turns<'static> {
    let view = std::sync::Arc::new(std::sync::Mutex::new(crate::agy::turn::View::Idle));
    let tracker = crate::agy::turn::Tracker::new(Conversation::new(conversation), view);
    let (_commands, receive) = mpsc::channel(1);
    Turns::new(tracker, receive, Box::new(|_| true))
}

#[tokio::test]
async fn clear_retry_records_a_split_late_answer_before_starting() {
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let (mut state, mut frames, mut provider) = split_late_answer().await;
    let retry = state.take_attempt().unwrap();
    let fresh = "1d1add9f-bb28-4eca-8400-77337751c5f1";
    write_frame(
        &mut provider,
        &json!({"jsonrpc":"2.0","id":retry[0],"result":{
            "sessionId":fresh, "modes":{"currentModeId":MODE,"availableModes":[{"id":MODE}]}
        }}),
    )
    .await
    .unwrap();
    write_frame(
        &mut provider,
        &json!({"jsonrpc":"2.0","id":retry[2],"result":{}}),
    )
    .await
    .unwrap();
    let cleared = new_conversation(
        &mut Vec::new(),
        &mut frames,
        "/example/workspace",
        None,
        &Policy::deny_all(),
        &Capture::new(&context, "fixture"),
        retry,
        "served",
        &mut state,
    )
    .await;
    assert_eq!(state.unanswered_session_news, 0);
    assert_eq!(state.take_attempt().unwrap()[0], CLEAR_REQUEST);
    assert_eq!(cleared.unwrap().conversation_id, fresh);

    let update = |id: &str| {
        json!({"method":"session/update","params":{
            "sessionId":id,"update":{"sessionUpdate":"usage_update","used":5,"size":100}
        }})
    };
    assert!(state.abandons(&update(ABANDONED), &[fresh]));
    let unknown = update("unknown");
    let mut turns = idle_turns(fresh);
    if !state.abandons(&unknown, &[fresh]) {
        turns.observe(&unknown);
    }
    assert!(turns.closed());
}

#[tokio::test]
async fn login_reload_records_a_split_late_answer_and_accepts_the_prompt() {
    let h = crate::agy::turn_tests::harness_with("");
    let renew = |expiry: &str| {
        let path = h
            .home()
            .join(".gemini/antigravity-cli/antigravity-oauth-token");
        let data = json!({"token":{"access_token":"synthetic","expiry":expiry}});
        crate::write_private_file(&path, &serde_json::to_vec(&data).unwrap()).unwrap();
    };
    renew("2097-01-01T00:00:00Z");
    let mut login = Login::at_launch(&h.context, h.home(), h.root.to_str().unwrap(), None, false)
        .unwrap()
        .unwrap();
    let (mut state, mut frames, mut provider) = split_late_answer().await;
    renew("2099-01-01T00:00:00Z");
    for (id, result) in [
        (6, json!({})),
        (
            2,
            json!({"modes":{"currentModeId":MODE,"availableModes":[{"id":MODE}]}}),
        ),
        (5, json!({})),
    ] {
        write_frame(
            &mut provider,
            &json!({"jsonrpc":"2.0","id":id,"result":result}),
        )
        .await
        .unwrap();
    }
    let mut turns = idle_turns("served");
    let mut input = Vec::new();
    let ready = ready_worker(
        &mut login,
        &mut input,
        &mut frames,
        "served",
        MODE,
        &mut turns,
        &Policy::deny_all(),
        &Capture::new(&h.context, "fixture"),
        &mut state,
    )
    .await;
    assert_eq!(ready.as_ref().err().map(CliError::code), None);
    ready.unwrap().unwrap();
    assert_eq!(state.unanswered_session_news, 0);
    assert_eq!(state.take_attempt().unwrap()[0], CLEAR_REQUEST);
    turns.prompt(&mut input, "served", "next").await.unwrap();
    let requests: Vec<_> = serde_json::Deserializer::from_slice(&input)
        .into_iter::<Value>()
        .collect::<Result<_, _>>()
        .unwrap();
    let methods: Vec<_> = requests
        .iter()
        .map(|frame| frame["method"].clone())
        .collect();
    assert_eq!(
        methods,
        [
            "session/close",
            "session/load",
            "session/set_mode",
            "session/close",
            "session/prompt"
        ]
    );
    assert_eq!(requests[0]["params"]["sessionId"], "served");
    assert_eq!(requests[3]["params"]["sessionId"], ABANDONED);
    assert_eq!(requests[3]["id"], FIRST_PROMPT_REQUEST);
    assert_eq!(requests[4]["id"], FIRST_PROMPT_REQUEST + 1);
}

#[tokio::test]
async fn refused_retry_mode_closes_the_late_conversation_once() {
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let (mut state, mut frames, mut provider) = split_late_answer().await;
    let retry = state.take_attempt().unwrap();
    for reply in [
        json!({"jsonrpc":"2.0","id":retry[0],"result":{
            "sessionId":ABANDONED, "modes":{"currentModeId":MODE,"availableModes":[{"id":MODE}]}
        }}),
        json!({"jsonrpc":"2.0","id":retry[2],"error":{"code":-32603,"message":"refused"}}),
    ] {
        write_frame(&mut provider, &reply).await.unwrap();
    }
    let mut input = Vec::new();
    let mut turns = idle_turns("served");
    let served = Conversation::new("served");
    let result = run_clear(
        &context,
        &mut input,
        &mut frames,
        &mut turns,
        &served,
        "/example/workspace",
        None,
        &Policy::deny_all(),
        &Capture::new(&context, "fixture"),
        None,
        &mut Vec::new(),
        &mut state,
    )
    .await;
    assert!(matches!(result, Err(ClearRefusal::Unavailable)));
    state.send_pending_closes(&mut input, &mut turns).await;
    turns
        .prompt(&mut input, &served.get(), "next")
        .await
        .unwrap();
    let requests: Vec<_> = serde_json::Deserializer::from_slice(&input)
        .into_iter::<Value>()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(requests[1]["method"], "session/set_mode");
    let prompt = requests.last().unwrap();
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(prompt["params"]["sessionId"], "served");
    turns.observe(&json!({"id":prompt["id"],"result":{"stopReason":"end_turn"}}));
    assert!(turns.idle());
    let closes: Vec<_> = requests
        .iter()
        .filter(|frame| frame["method"] == "session/close")
        .map(|frame| &frame["params"]["sessionId"])
        .collect();
    assert_eq!(closes, [ABANDONED]);
}

#[tokio::test(start_paused = true)]
async fn silent_late_closes_bound_reply_state_and_preserve_prompts() {
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let mut state = ClearState::default();
    let mut turns = idle_turns("served");
    let mut input = Vec::new();
    let (mut provider, output) = tokio::io::duplex(1024);
    let mut frames = FrameReader::new(BufReader::new(output));
    let blocks = (CLEAR_REQUEST_CEILING - CLEAR_REQUEST) / CLEAR_REQUEST_SPAN;
    for index in 0..=blocks {
        let ids = state.take_attempt().unwrap();
        let result = new_conversation(
            &mut input,
            &mut frames,
            "/example/workspace",
            None,
            &Policy::deny_all(),
            &Capture::new(&context, "fixture"),
            ids,
            "served",
            &mut state,
        )
        .await;
        assert_eq!(result.err().unwrap().code(), "agy-acp-provider-unavailable");
        if index == blocks {
            // A late answer can also arrive during an active prompt.
            turns.prompt(&mut input, "served", "first").await.unwrap();
        }
        let created = uuid::Uuid::from_u128(index as u128 + 1).to_string();
        write_frame(
            &mut provider,
            &json!({"jsonrpc":"2.0","id":ids[0],"result":{"sessionId":created}}),
        )
        .await
        .unwrap();
        let answer = frames.receive(turns.approval_turn()).await.unwrap().message;
        assert!(state.abandons(&answer, &["served"]));
        state.handle_late_answer(&answer, &["served"]);
        input.clear();
        state.send_pending_closes(&mut input, &mut turns).await;
        let close: Value = serde_json::from_slice(&input).unwrap();
        assert_eq!(close["method"], "session/close");
        assert_eq!(close["params"]["sessionId"], created);
    }
    let delayed = json!({"id":FIRST_PROMPT_REQUEST,"result":{}});
    assert!(state.abandons(&delayed, &["served"]));
    state.handle_late_answer(&delayed, &["served"]);
    for id in [
        FIRST_PROMPT_REQUEST + blocks,
        FIRST_PROMPT_REQUEST + blocks + 2,
    ] {
        let reply = json!({"id":id,"result":{"stopReason":"end_turn"}});
        assert!(!state.abandons(&reply, &["served"]));
        turns.observe(&reply);
        assert!(turns.idle());
        if id == FIRST_PROMPT_REQUEST + blocks {
            turns.prompt(&mut input, "served", "next").await.unwrap();
        }
    }
    assert!(state.stale_request_ids.is_empty());
}

/// Send one prompt while `idle` has already arrived from the provider, which
/// writes `after` once it has read the prompt.
async fn send_between(idle: &str, after: &str) -> Result<Confirmation, SendRefusal> {
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let (mut provider, output) = tokio::io::duplex(4096);
    let (mut input, prompts) = tokio::io::duplex(4096);
    provider.write_all(idle.as_bytes()).await.unwrap();
    let (commands, receive) = mpsc::channel(1);
    let view = std::sync::Arc::new(std::sync::Mutex::new(crate::agy::turn::View::Idle));
    let tracker = crate::agy::turn::Tracker::new(Conversation::new("served"), view);
    let mut turns = Turns::new(tracker, receive, Box::new(|_| true));
    let (reply, result) = oneshot::channel();
    commands
        .try_send(crate::agy::turn::Command::Send {
            text: "fixture".into(),
            reply,
            finished: oneshot::channel().1,
            delivery: None,
        })
        .unwrap();
    let mut frames = FrameReader::new(BufReader::new(output));
    let policy = Policy::deny_all();
    let capture = Capture::new(&context, "fixture");
    let conversation = Conversation::new("served");
    let bridge = drain(
        &context,
        &mut input,
        &mut frames,
        &conversation,
        "/example/workspace",
        None,
        "default",
        &mut turns,
        None,
        &policy,
        &capture,
        None,
        |_| unreachable!("no login recovery"),
    );
    let peer = async {
        let mut prompt = String::new();
        // Kept open: the bridge also answers permission requests here.
        let mut prompts = BufReader::new(prompts);
        prompts.read_line(&mut prompt).await.unwrap();
        assert!(prompt.contains("session/prompt"));
        provider.write_all(after.as_bytes()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), result)
            .await
            .expect("the send settles")
            .unwrap()
    };
    tokio::select! {
        result = peer => result,
        ended = bridge => panic!("the bridge ended: {:?}", ended.err().map(|e| e.code().to_string())),
    }
}

fn working(conversation: &str) -> String {
    let frame = json!({"jsonrpc":"2.0","method":"session/update","params":{
        "sessionId":conversation,"update":{"sessionUpdate":"agent_message_chunk",
        "content":{"type":"text","text":"working"}}}});
    format!("{frame}\n")
}

#[tokio::test]
async fn work_that_started_arriving_while_idle_does_not_confirm_the_next_prompt() {
    let frame = working("served");
    let (first, rest) = frame.split_at(24);
    assert_eq!(
        send_between(first, rest).await,
        Err(SendRefusal::Unconfirmed)
    );
    assert_eq!(
        send_between("", &frame).await,
        Ok(Confirmation::ProviderWork)
    );
}

#[tokio::test]
async fn a_permission_of_another_conversation_does_not_confirm_the_prompt() {
    let request = |conversation: &str| {
        let frame = json!({"jsonrpc":"2.0","method":"session/request_permission","id":31,
            "params":{"sessionId":conversation,
            "toolCall":{"toolCallId":"t1","kind":"execute","rawInput":{"CommandLine":"pwd"}},
            "options":[{"kind":"reject_once","optionId":"reject"}]}});
        format!("{frame}\n")
    };
    assert_eq!(
        send_between("", &request("other")).await,
        Err(SendRefusal::Unconfirmed)
    );
    // A denial for the served conversation is work of its prompt.
    assert_eq!(
        send_between("", &request("served")).await,
        Ok(Confirmation::ProviderWork)
    );
}

#[tokio::test]
async fn a_prompt_without_a_proof_file_is_not_written() {
    use crate::structured_runtime::delivery::{Delivery, new_token};
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let (_commands, receive) = mpsc::channel(1);
    let view = std::sync::Arc::new(std::sync::Mutex::new(crate::agy::turn::View::Idle));
    let tracker = crate::agy::turn::Tracker::new(Conversation::new("served"), view);
    let mut turns = Turns::new(tracker, receive, Box::new(|_| true));
    let mut input = Vec::new();
    // The session directory does not exist, so the file cannot be created.
    let delivery = Delivery::new(&context, "fixture", &new_token(), "launch", "served");
    assert!(delivery.is_some());
    let (reply, mut result) = oneshot::channel();
    let finished = oneshot::channel().1;
    turns
        .send(&mut input, "served", "first", reply, finished, delivery)
        .await
        .unwrap();
    assert_eq!(result.try_recv().unwrap(), Err(SendRefusal::Unavailable));
    assert!(input.is_empty());
    // Nothing reached the provider, so the next prompt is admitted.
    assert!(turns.idle());
    let (reply, _result) = oneshot::channel();
    let finished = oneshot::channel().1;
    turns
        .send(&mut input, "served", "second", reply, finished, None)
        .await
        .unwrap();
    assert!(String::from_utf8(input).unwrap().contains("second"));
}

use super::*;
use pretty_assertions::assert_eq;
use tokio::io::BufReader;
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
            crate::agy::turn::Tracker::new("fixture-session", view),
            receive,
            Box::new(|_| true),
        );
        let policy = Policy::deny_all();
        let error = drain(
            &mut provider_input,
            &mut frames,
            "fixture-session",
            MODE,
            &mut turns,
            None,
            &policy,
            &capture,
            None,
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
    let tracker = crate::agy::turn::Tracker::new(conversation, view);
    let mut turns = Turns::new(tracker, receive, Box::new(|_| true));
    let mut input = Vec::new();
    assert!(
        drain(
            &mut input,
            &mut frames,
            conversation,
            "default",
            &mut turns,
            None,
            &policy,
            &capture,
            None,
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
        let tracker = crate::agy::turn::Tracker::new(conversation, view);
        let mut turns = Turns::new(tracker, receive, Box::new(|_| true));
        let mut input = Vec::new();
        let (reply, _result) = oneshot::channel();
        if !initial {
            commands
                .try_send(crate::agy::turn::Command::Send {
                    text: "fixture".into(),
                    reply,
                    finished: oneshot::channel().1,
                })
                .unwrap();
        }
        let _ = drain(
            &mut input,
            &mut frames,
            conversation,
            "default",
            &mut turns,
            initial.then_some("fixture"),
            &policy,
            &capture,
            None,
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
    )
    .await;
    assert_eq!(
        refused.as_ref().err().map(CliError::code),
        Some("agy-autonomous-mode-unverified"),
    );
}

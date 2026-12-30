//! Synthetic HTTP/protocol coverage: no live provider or acceptance claim.
use super::*;
use crate::codex_app_server::tests::control_fixture;
use pretty_assertions::{assert_eq, assert_ne};

const ID: &str = "native-busy-reply";
const THREAD: &str = "native-busy-thread";
const TURN: &str = "native-busy-turn";
const TEXT: &str = "inspect the next failing test";

fn busy_event(launch: &str, provider: &str) -> activity::TurnEvent {
    serde_json::from_value(json!({
        "schema_version": activity::TURN_EVENT_VERSION,
        "event_id": "native-busy-start",
        "runtime_id": launch,
        "provider": provider,
        "provider_turn_id": TURN,
        "kind": "turn_started",
        "confidence": "authoritative"
    }))
    .unwrap()
}

fn body(launch: &str, request: &str) -> Value {
    json!({"text": TEXT, "expected_session_incarnation": launch, "request_id": request})
}

fn assert_working(state: &ServeState) {
    let record = load_session_record(&state.context, ID).unwrap();
    let turn = activity::state_for_view(&state.context, &record).unwrap();
    assert_eq!(turn.phase, activity::TurnPhase::Working);
    assert!(turn.current_turn.is_some());
}

async fn replay_and_lookup(state: Arc<ServeState>, launch: &str, expected: &Value) {
    let uri = format!("/sessions/{ID}/prompt/v2");
    let (_, replay) = call(
        router(state.clone()),
        post_json(&uri, Some(TOKEN), body(launch, "busy-reply")),
    )
    .await;
    assert_eq!(&replay, expected);
    let (_, lookup) = call(
        router(state),
        bearer_get(&format!(
            "{uri}/receipts/busy-reply?expected_session_incarnation={launch}"
        )),
    )
    .await;
    let receipt = expected
        .pointer("/data/receipt")
        .or_else(|| expected.pointer("/error/details/receipt"))
        .unwrap();
    assert_eq!(&lookup["data"]["receipt"], receipt);
}

async fn read_json<S>(socket: &mut S) -> Value
where
    S: futures_util::Stream<Item = Result<ClientMessage, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
{
    let message = socket.next().await.unwrap().unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn reply<S>(socket: &mut S, request: &Value, result: Value)
where
    S: futures_util::Sink<ClientMessage, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    socket
        .send(ClientMessage::Text(
            json!({"id": request["id"], "result": result})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
}

#[test]
fn keyed_codex_reply_reaches_native_protocol_while_turn_is_working() {
    for acknowledgement in ["accepted", "unproven", "closed"] {
        control_fixture::run_short(async |root| {
            exercise_keyed_codex_reply_reaches_native_protocol_while_turn_is_working(
                root,
                acknowledgement,
            )
            .await
        });
    }
}

async fn exercise_keyed_codex_reply_reaches_native_protocol_while_turn_is_working(
    root: &Path,
    acknowledgement: &str,
) {
    let acknowledge = acknowledgement == "accepted";
    let launch = seed_codex_app_server_session(root, ID);
    let tmux = guard_tmux(root, ID);
    fs::write(root.join("provider-layout"), "").unwrap();
    let st = state(root, Some(TOKEN), tmux);
    let record = load_session_record(&st.context, ID).unwrap();
    activity::activate_runtime(&st.context, &record).unwrap();
    // Provider hooks and the native control stream are separate inputs.
    // Establish both the durable hook activity and the protocol's active turn.
    activity::ingest_event(&st.context, ID, busy_event(&launch, "codex")).unwrap();
    codex_app_server::replace_thread_binding(&record, THREAD).unwrap();
    let listener = tokio::net::UnixListener::bind(root.join(format!("{ID}.sock"))).unwrap();
    let (seen, mut received) = tokio::sync::mpsc::unbounded_channel();
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let initialize = read_json(&mut socket).await;
        assert_eq!(initialize["method"], "initialize");
        reply(&mut socket, &initialize, json!({})).await;
        assert_eq!(read_json(&mut socket).await["method"], "initialized");
        let loaded = read_json(&mut socket).await;
        assert_eq!(loaded["method"], "thread/loaded/list");
        reply(
            &mut socket,
            &loaded,
            json!({"data": [THREAD], "nextCursor": null}),
        )
        .await;
        let resume = read_json(&mut socket).await;
        assert_eq!(resume["method"], "thread/resume");
        assert_eq!(resume["params"]["threadId"], THREAD);
        reply(&mut socket, &resume, json!({})).await;
        let usage = read_json(&mut socket).await;
        assert_eq!(usage["method"], "account/rateLimits/read");
        socket
            .send(ClientMessage::Text(
                json!({
                    "method": "turn/started",
                    "params": {"threadId": THREAD, "turn": {"id": TURN, "status": "inProgress"}}
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        reply(&mut socket, &usage, json!({"rateLimits": {}})).await;
        let prompt = read_json(&mut socket).await;
        assert_eq!(prompt["method"], "turn/start");
        assert_eq!(prompt["params"]["threadId"], THREAD);
        assert_eq!(prompt["params"]["input"][0]["text"], TEXT);
        // Interleaved reminder input and a sibling input with identical
        // text are notifications, not this request's native RPC response.
        for (item, text) in [
            (
                "reminder-input",
                "<!-- agent-notice:v1 kind=mailbox.wake source=agent-session -->\n\nMailbox: agent-session message inbox",
            ),
            ("sibling-input", TEXT),
        ] {
            socket
                .send(ClientMessage::Text(
                    json!({
                        "method": "item/completed",
                        "params": {"threadId": THREAD, "turnId": TURN,
                            "item": {"id": item, "type": "userMessage",
                                "content": [{"type": "text", "text": text}]}}
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
        }
        seen.send(prompt).unwrap();
        (socket, seen)
    });
    let (handle, commands, ready) = codex_app_server::starting_control_channel();
    let control = tokio::spawn(codex_app_server::run_control(
        st.context.clone(),
        record,
        commands,
        ready,
    ));
    handle.wait_ready(Duration::from_secs(5)).await.unwrap();
    st.codex_controls.lock().unwrap().insert(
        ID.into(),
        CodexControlEntry {
            launch_id: launch.clone(),
            handle,
        },
    );
    assert_working(&st);
    let uri = format!("/sessions/{ID}/prompt/v2");
    let (status, refused) = call(
        router(st.clone()),
        post_json(&uri, Some(TOKEN), body("replaced-runtime", "stale-runtime")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"]["code"], "session-incarnation-conflict");
    fs::write(root.join("composer"), "owner draft").unwrap();
    let (status, refused) = call(
        router(st.clone()),
        post_json(&uri, Some(TOKEN), body(&launch, "draft-refusal")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"]["code"], "composer-not-empty");
    assert_eq!(
        fs::read_to_string(root.join("composer")).unwrap(),
        "owner draft"
    );
    assert!(received.try_recv().is_err());
    fs::write(root.join("composer"), "").unwrap();
    let request = tokio::spawn(call(
        router(st.clone()),
        post_json(
            &format!("/sessions/{ID}/prompt/v2"),
            Some(TOKEN),
            body(&launch, "busy-reply"),
        ),
    ));
    let native = tokio::time::timeout(Duration::from_secs(5), received.recv())
        .await
        .unwrap()
        .unwrap();
    assert_working(&st);
    let (mut socket, _seen) = peer.await.unwrap();
    if acknowledge {
        // Model native same-turn acceptance without a completed-turn
        // event or an interrupt. A lost ACK must remain unknown.
        reply(
            &mut socket,
            &native,
            json!({"turn": {"id": TURN, "status": "inProgress"}}),
        )
        .await;
    } else if acknowledgement == "unproven" {
        reply(
            &mut socket,
            &native,
            json!({"turn": {"status": "inProgress"}}),
        )
        .await;
    } else {
        socket.close(None).await.unwrap();
    }
    let (status, result) = request.await.unwrap();
    assert!(
        native["params"]["clientUserMessageId"]
            .as_str()
            .is_some_and(|id| id.starts_with("agent-session-")),
        "a keyed busy reply must carry its provider client message id"
    );
    assert_eq!(
        status,
        if acknowledge {
            StatusCode::OK
        } else {
            StatusCode::INTERNAL_SERVER_ERROR
        },
        "{result}"
    );
    assert_working(&st);
    replay_and_lookup(st.clone(), &launch, &result).await;
    assert!(
        received.try_recv().is_err(),
        "a replay must not dispatch another request"
    );
    if acknowledgement != "closed" {
        assert!(
            tokio::time::timeout(Duration::from_millis(100), socket.next())
                .await
                .is_err(),
            "replay must not emit another native request"
        );
    }
    if acknowledgement == "unproven" {
        // A distinct authorized follow-up uses its own key. Its native ACK
        // cannot repair the earlier request's missing correlation.
        let later = tokio::spawn(call(
            router(st.clone()),
            post_json(&uri, Some(TOKEN), body(&launch, "later-reply")),
        ));
        let next = tokio::time::timeout(Duration::from_secs(5), read_json(&mut socket))
            .await
            .unwrap();
        assert_eq!(next["method"], "turn/start");
        assert_eq!(next["params"]["threadId"], THREAD);
        assert_ne!(next["id"], native["id"]);
        assert_ne!(
            next["params"]["clientUserMessageId"], native["params"]["clientUserMessageId"],
            "distinct logical replies require distinct client ids"
        );
        reply(
            &mut socket,
            &next,
            json!({"turn": {"id": TURN, "status": "inProgress"}}),
        )
        .await;
        let (status, accepted) = later.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{accepted}");
        assert_eq!(accepted["data"]["receipt"]["request_id"], "later-reply");
        assert_eq!(accepted["data"]["receipt"]["outcome"], "submitted");
        replay_and_lookup(st.clone(), &launch, &result).await;
        assert_working(&st);
    }
    control.abort();
    let _ = control.await;
}

#[tokio::test]
async fn keyed_claude_reply_uses_native_queue_without_waiting_for_idle() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), ID);
    let tmux = guard_tmux(tmp.path(), ID);
    let queue = format!(
        "  {TEXT}\n  ctrl+x ctrl+s to send now\n· Working… (running tool)\n\
         ────────────────────────────\n❯ \u{a0}Press up to edit queued messages\n\
         ────────────────────────────\n  status"
    );
    fs::write(tmp.path().join("pane-after-submit"), queue).unwrap();
    let st = state(tmp.path(), Some(TOKEN), tmux);
    let record = load_session_record(&st.context, ID).unwrap();
    activity::activate_runtime(&st.context, &record).unwrap();
    activity::ingest_event(&st.context, ID, busy_event(&launch, "claude")).unwrap();
    assert_working(&st);
    let uri = format!("/sessions/{ID}/prompt/v2");

    // The explicitly requested idle-only policy remains distinct and terminal.
    let mut idle_only = body(&launch, "idle-only");
    idle_only["require_idle"] = json!(true);
    let (status, refused) = call(router(st.clone()), post_json(&uri, Some(TOKEN), idle_only)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"]["code"], "busy");
    assert!(!tmp.path().join("submitted").exists());

    // Immediate handoff still requires the exact runtime and an empty composer.
    let (status, refused) = call(
        router(st.clone()),
        post_json(&uri, Some(TOKEN), body("replaced-runtime", "stale-runtime")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"]["code"], "session-incarnation-conflict");
    fs::write(tmp.path().join("composer"), "owner draft").unwrap();
    let (status, refused) = call(
        router(st.clone()),
        post_json(&uri, Some(TOKEN), body(&launch, "draft-refusal")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"]["code"], "composer-not-empty");
    assert_eq!(
        fs::read_to_string(tmp.path().join("composer")).unwrap(),
        "owner draft"
    );
    assert!(!tmp.path().join("submitted").exists());
    fs::write(tmp.path().join("composer"), "").unwrap();

    let (status, result) = call(
        router(st.clone()),
        post_json(&uri, Some(TOKEN), body(&launch, "busy-reply")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["data"]["queued"], true);
    assert_eq!(result["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(
        fs::read_to_string(tmp.path().join("submitted")).unwrap(),
        TEXT
    );
    assert_working(&st);
    replay_and_lookup(st, &launch, &result).await;
    assert_eq!(
        fs::read_to_string(tmp.path().join("enter-count")).unwrap(),
        "1"
    );
}

/// Drives one Claude-busy reply with the caller's default policy (no
/// `require_idle`) and returns the HTTP status plus envelope.
async fn busy_claude_reply(text: &str) -> (StatusCode, Value) {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), ID);
    let tmux = guard_tmux(tmp.path(), ID);
    let queue = format!(
        "  {text}\n  ctrl+x ctrl+s to send now\n· Working… (running tool)\n\
         ────────────────────────────\n❯ \u{a0}Press up to edit queued messages\n\
         ────────────────────────────\n  status"
    );
    fs::write(tmp.path().join("pane-after-submit"), queue).unwrap();
    let st = state(tmp.path(), Some(TOKEN), tmux);
    let mut record = load_session_record(&st.context, ID).unwrap();
    record.provider_resume = Some(
        serde_json::from_value(
            json!({"provider":"claude", "session_id":"busy-conversation",
            "resume_args":[], "captured_at":"2000-01-01T00:00:00Z", "capture_method":"fixture"}),
        )
        .unwrap(),
    );
    crate::write_session_record(&st.context, &record).unwrap();
    activity::activate_runtime(&st.context, &record).unwrap();
    let mut event = busy_event(&launch, "claude");
    event.provider_session_id = Some("busy-conversation".to_owned());
    activity::ingest_event(&st.context, ID, event).unwrap();
    let request = json!({"text": text, "expected_session_incarnation": launch,
        "request_id": "path-reply"});
    let uri = format!("/sessions/{ID}/prompt/v2");
    call(router(st), post_json(&uri, Some(TOKEN), request)).await
}

#[tokio::test]
async fn absolute_path_prompt_is_a_plain_busy_reply_but_slash_commands_stay_guarded() {
    for text in [
        TEXT,
        // Quoted paths never began with a slash and stay plain input.
        "\"/srv/agent/uploads/session-photo.png\"",
        "/srv/agent/uploads/session-photo.png",
        "/srv/agent/uploads/session-photo.png what is wrong here",
        // The same first-token rule: a multi-component name is not a command.
        "/ns/cmd argument",
    ] {
        let (status, reply) = busy_claude_reply(text).await;
        assert_eq!(status, StatusCode::OK, "{text}: {reply}");
        assert_eq!(reply["data"]["queued"], true, "{text}");
        assert_eq!(reply["data"]["receipt"]["outcome"], "submitted", "{text}");
    }
    // A genuine command, even with a path argument, is still owner-only
    // terminal input that waits for an idle session instead of queueing.
    for text in [
        "/status",
        "/model",
        "/review /srv/agent/uploads/session-photo.png",
    ] {
        let (status, refused) = busy_claude_reply(text).await;
        assert_eq!(status, StatusCode::CONFLICT, "{text}: {refused}");
        assert_eq!(refused["error"]["code"], "busy", "{text}");
    }
    // A bare slash or a prefix of a context command keeps its safe refusal.
    for text in ["/", "/cl"] {
        let (_, refused) = busy_claude_reply(text).await;
        assert_eq!(
            refused["error"]["code"], "send-context-command-unsupported",
            "{text}: {refused}"
        );
    }
}

#[tokio::test]
async fn queued_codex_attention_refuses_before_dispatch_then_admits_working_turn() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_codex_app_server_session(tmp.path(), ID);
    let st = state(tmp.path(), Some(TOKEN), empty_composer_tmux(tmp.path()));
    let mut record = load_session_record(&st.context, ID).unwrap();
    record.provider_resume = Some(
        serde_json::from_value(json!({
            "provider":"codex", "session_id":THREAD, "resume_args":[],
            "captured_at":"2000-01-01T00:00:00Z", "capture_method":"fixture"
        }))
        .unwrap(),
    );
    crate::write_session_record(&st.context, &record).unwrap();
    activity::activate_runtime(&st.context, &record).unwrap();
    let mut event = busy_event(&launch, "codex");
    event.provider_session_id = Some(THREAD.into());
    activity::ingest_event(&st.context, ID, event).unwrap();
    let (handle, mut commands, ready) = codex_app_server::starting_control_channel();
    st.codex_controls.lock().unwrap().insert(
        ID.into(),
        CodexControlEntry {
            launch_id: launch.clone(),
            handle,
        },
    );
    let uri = format!("/sessions/{ID}/prompt/v2");
    let submit = |key: &str| {
        let mut request = body(&launch, key);
        request["require_unblocked"] = true.into();
        call(router(st.clone()), post_json(&uri, Some(TOKEN), request))
    };
    let attention = |kind: &str, reason: &str| {
        let event = serde_json::from_value(json!({
            "schema_version": activity::TURN_EVENT_VERSION,
            "event_id": format!("{kind}-{reason}"), "runtime_id": launch, "provider": "codex",
            "provider_session_id": THREAD, "provider_turn_id": TURN, "kind": kind, "confidence": "authoritative",
            "attention_id": reason, "attention_kind": reason
        }))
        .unwrap();
        activity::ingest_event(&st.context, ID, event).unwrap();
    };
    let has_dispatch = || {
        fs::read_dir(session_dir(&st.context, ID))
            .unwrap()
            .any(|entry| {
                entry
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "native-dispatch")
            })
    };
    let pending = tokio::spawn(submit("during-startup"));
    // Registry, admitted handle and wait_ready's local receiver.
    tokio::time::timeout(Duration::from_secs(5), async {
        while ready.receiver_count() < 3 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    attention("attention_requested", "authentication");
    ready.send_replace(codex_app_server::Readiness::Ready { shell: false });
    let (status, raced) = pending.await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{raced}");
    assert_eq!(raced["error"]["code"], "agent-blocked");
    assert_eq!(raced["error"]["details"]["receipt"]["outcome"], "refused");
    assert!(commands.try_recv().is_err());
    assert!(!has_dispatch());
    attention("attention_requested", "other");
    attention("attention_cleared", "authentication");
    assert_eq!(submit("other").await.1["error"]["code"], "agent-blocked");
    attention("attention_cleared", "other");
    attention("attention_requested", "approval");
    let (status, refused) = submit("queued").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["error"]["code"], "agent-blocked");
    assert_eq!(refused["error"]["details"]["receipt"]["outcome"], "refused");
    assert!(commands.try_recv().is_err());
    attention("attention_requested", "clarification");
    let (status, mixed) = submit("mixed").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(mixed["error"]["code"], "agent-blocked");
    assert_eq!(mixed["error"]["details"]["receipt"]["outcome"], "refused");
    assert!(commands.try_recv().is_err());
    assert!(!has_dispatch());
    attention("attention_cleared", "approval");
    let (_, question) = submit("question").await;
    assert_eq!(question["error"]["code"], "agent-blocked");
    assert!(commands.try_recv().is_err());
    assert!(!has_dispatch());
    let default = tokio::spawn(call(
        router(st.clone()),
        post_json(&uri, Some(TOKEN), body(&launch, "default")),
    ));
    let Some(codex_app_server::ControlCommand::Prompt { response, .. }) =
        tokio::time::timeout(Duration::from_secs(5), commands.recv())
            .await
            .unwrap()
    else {
        panic!("default reply must reach native control");
    };
    response.send(Ok(TURN.into())).unwrap();
    let (status, delivered) = default.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{delivered}");
    assert_eq!(delivered["data"]["receipt"]["delivery_proof"], "native_ack");
    assert!(has_dispatch());
    attention("attention_cleared", "clarification");
    assert_working(&st);
    assert_eq!(submit("queued").await.1, refused);
    let (_, conflict) = call(
        router(st.clone()),
        post_json(&uri, Some(TOKEN), body(&launch, "queued")),
    )
    .await;
    assert_eq!(conflict["error"]["code"], "request-id-conflict");
    let responder = tokio::spawn(async move {
        let Some(codex_app_server::ControlCommand::Prompt { response, .. }) = commands.recv().await
        else {
            panic!("missing native reply");
        };
        response.send(Ok(TURN.into())).unwrap();
    });
    let (status, accepted) = submit("retry").await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!(accepted["data"]["receipt"]["delivery_proof"], "native_ack");
    responder.await.unwrap();
}

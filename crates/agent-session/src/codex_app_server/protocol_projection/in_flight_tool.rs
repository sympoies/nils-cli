use super::*;
use crate::activity;
use pretty_assertions::assert_eq;
use std::fs;

fn frame(method: &str, turn: &str, id: &str, status: &str) -> Value {
    let raw = json!({"method":method,"params":{
        "threadId":"thread-a","turnId":turn,
        "item":{"type":"commandExecution","id":id,"status":status,
            "command":"private-command","aggregatedOutput":"private-output"}
    }});
    let message = Message::Text(raw.to_string().into());
    let forwarded = forwarded_server_value(&message).unwrap().unwrap();
    assert!(!forwarded.to_string().contains("private-command"));
    assert!(!forwarded.to_string().contains("private-output"));
    let ServerProjection::Unique(value) = server_observation(&forwarded) else {
        panic!("expected correlated command observation");
    };
    value
}

#[tokio::test]
async fn command_items_are_correlated_only_with_the_open_turn() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = CliContext {
        state_dir: tmp.path().join("state"),
        host: None,
    };
    let record = crate::codex_app_server::tests::record_with_runtime(
        "commands",
        &tmp.path().join("server.sock"),
    );
    let id = &record.id;
    let runtime = &record.runtime.as_ref().unwrap().launch_id;
    fs::create_dir_all(crate::session_dir(&context, id)).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    activity::activate_runtime(&context, &record).unwrap();
    let mut observer = ProxyObserver::new();
    observer.bind_persisted("thread-a").unwrap();
    activity::ingest_codex_app_server_start(&context, id, runtime, "thread-a", "turn-a").unwrap();
    let read = || {
        let state = activity::activity_status(&context, id).unwrap().turn_state;
        let view = json!({"turn_state":state,"agent":"codex","status":"running","id":id,
            "created_at":record.created_at,"updated_at":record.updated_at});
        let board = crate::board::project_record(&view, "local", None, false).unwrap();
        let tool = &view["turn_state"]["current_turn"]["in_flight_tool"];
        assert_eq!(tool, &board["turn_state"]["current_turn"]["in_flight_tool"]);
        assert!(!view.to_string().contains("private-"));
        tool.clone()
    };
    assert_eq!(read(), Value::Null);
    let start = |id| frame("item/started", "turn-a", id, "inProgress");
    let finish = |turn, id, status| frame("item/completed", turn, id, status);
    for oldest_first in [true, false] {
        let (a, b) = if oldest_first {
            ("private-1", "private-2")
        } else {
            ("private-3", "private-4")
        };
        observer
            .observe_server(&context, &record, &start(a), None)
            .await
            .unwrap();
        let first = read();
        first["started_at"]
            .as_str()
            .unwrap()
            .parse::<Timestamp>()
            .unwrap();
        observer
            .observe_server(&context, &record, &start(b), None)
            .await
            .unwrap();
        let second = activity::activity_status(&context, id)
            .unwrap()
            .turn_state
            .current_turn
            .unwrap()
            .last_progress_at
            .unwrap();
        for frame in [
            start(a),
            finish("other", a, "failed"),
            finish("turn-a", "other", "completed"),
        ] {
            observer
                .observe_server(&context, &record, &frame, None)
                .await
                .unwrap();
            assert_eq!(read(), first);
        }
        let (done, remaining) = if oldest_first { (a, b) } else { (b, a) };
        observer
            .observe_server(
                &context,
                &record,
                &finish("turn-a", done, "completed"),
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            read(),
            if oldest_first {
                json!({"started_at":second})
            } else {
                first
            }
        );
        observer
            .observe_server(
                &context,
                &record,
                &finish("turn-a", remaining, "failed"),
                None,
            )
            .await
            .unwrap();
        assert_eq!(read(), Value::Null);
        observer
            .observe_server(&context, &record, &start(done), None)
            .await
            .unwrap();
        assert_eq!(read(), Value::Null);
    }
    // The unmatched completion above arrived before this item's first start.
    observer
        .observe_server(&context, &record, &start("other"), None)
        .await
        .unwrap();
    assert_eq!(read(), Value::Null);
    observer
        .observe_server(&context, &record, &start("private-lost"), None)
        .await
        .unwrap();
    activity::ingest_codex_app_server_completion(&context, id, runtime, "thread-a", "turn-a")
        .unwrap();
    observer
        .observe_server(&context, &record, &start("private-late"), None)
        .await
        .unwrap();
    assert_eq!(read(), Value::Null);
    assert!(
        activity::activity_status(&context, id)
            .unwrap()
            .turn_state
            .current_turn
            .is_none()
    );
    for file in ["activity.json", "activity.journal.jsonl"] {
        let stored = fs::read_to_string(crate::session_dir(&context, id).join(file)).unwrap();
        assert!(!stored.contains("private-"));
    }
}

#[test]
fn unsupported_or_inconsistent_items_and_approval_never_start_execution() {
    for (kind, status, id) in [
        ("commandExecution", "completed", "a"),
        ("commandExecution", "inProgress", ""),
        ("agentMessage", "inProgress", "a"),
    ] {
        let event = json!({"method":"item/started","params":{"threadId":"thread-a","turnId":"turn-a",
            "item":{"type":kind,"status":status,"id":id}}});
        assert!(matches!(
            server_observation(&event),
            ServerProjection::Irrelevant
        ));
    }
    let approval = json!({"id":1,"method":"item/commandExecution/requestApproval",
        "params":{"threadId":"thread-a","turnId":"turn-a","itemId":"a"}});
    let ServerProjection::Unique(request) = server_observation(&approval) else {
        panic!("approval")
    };
    assert_eq!(
        request["method"],
        json!("agent-session/attention/requested")
    );
}

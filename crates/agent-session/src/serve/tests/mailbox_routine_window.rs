// Routine mail waits for the recipient's window on the real wake path.
use super::*;
use pretty_assertions::assert_eq;

async fn send(state: &Arc<ServeState>, sender: &str, key: &str, category: &str) {
    let (status, result) = call(
        router(state.clone()),
        post_coordination(
            "/sessions/beta/messages/v1",
            sender.trim(),
            json!({"body": "routine window fixture", "idempotency_key": key, "category": category}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
}

fn summary(reminder: &Value) -> String {
    let text = reminder.as_str().expect("a due wake carries a reminder");
    let notice = crate::notice::parse_notice(text).expect("reminder is a notice");
    notice.body.lines().next().unwrap().to_string()
}

#[tokio::test]
async fn routine_window_holds_second_progress_and_urgent_mail_counts_it() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let tmp = tempfile::tempdir().unwrap();
    let (state, _, sender, _) = super::notice::setup(tmp.path());

    send(&state, &sender, "routine-progress-1", "progress").await;
    assert_eq!(
        summary(&super::notice::claim(&state)["reminder"]),
        "Mailbox: 1 progress; agent-session message inbox",
        "the first routine message wakes the recipient and opens the window"
    );

    send(&state, &sender, "routine-progress-2", "progress").await;
    drain_coordination_notifications(state.clone()).await;
    assert!(
        super::notice::claim(&state)["reminder"].is_null(),
        "routine mail inside the window must not wake the recipient: {}",
        notification_fixture(tmp.path())
    );

    send(&state, &sender, "routine-blocker", "blocker").await;
    assert_eq!(
        summary(&super::notice::claim(&state)["reminder"]),
        "Mailbox: 1 blocker, 2 progress; agent-session message inbox",
        "urgent mail wakes at once and counts the routine mail still pending"
    );
}

#[tokio::test]
async fn routine_window_holds_second_progress_on_serve_native_notice() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let tmp = tempfile::tempdir().unwrap();
    let _home = EnvGuard::set(&lock, "CODEX_HOME", tmp.path().join("codex-home").to_str().unwrap());
    let (state, launch, sender, _) = super::notice::setup(tmp.path());
    super::fixture::bind(&state.context, "beta", tmp.path(), "thread-capacity");
    super::notice::turn(&state, &launch, false);
    let (handle, mut commands) = codex_app_server::control_channel();
    state.codex_controls.lock().unwrap().insert(
        "beta".into(),
        CodexControlEntry { launch_id: launch, handle },
    );
    let path = super::fixture::path(tmp.path(), "beta");
    let responder = tokio::spawn(async move {
        let mut delivered = Vec::new();
        while let Some(command) = commands.recv().await {
            if let codex_app_server::ControlCommand::Prompt { message, client_message_id, response, .. } = command {
                super::fixture::append(&path, &message, client_message_id.as_deref().unwrap_or("unattested"), "continued-turn");
                response.send(Ok("continued-turn".into())).unwrap();
                delivered.push(message);
            }
        }
        delivered
    });

    send(&state, &sender, "native-progress-1", "progress").await;
    drain_coordination_notifications(state.clone()).await;
    assert_eq!(notification_fixture(tmp.path())["notified_generation"], 1);

    send(&state, &sender, "native-progress-2", "progress").await;
    drain_coordination_notifications(state.clone()).await;
    let receipt = notification_fixture(tmp.path());
    assert_eq!(receipt["notified_generation"], 1, "routine mail inside the window must not wake: {receipt}");

    state.codex_controls.lock().unwrap().clear();
    let delivered = responder.await.unwrap();
    assert_eq!(delivered.len(), 1, "{delivered:?}");
}

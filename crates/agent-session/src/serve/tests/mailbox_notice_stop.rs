use super::*;
use crate::activity::{ProviderHookInput, TurnPhase};
use pretty_assertions::assert_eq;

fn claude_hook(fixture: &WakeFixture, record: &SessionRecord, mut payload: Value) {
    payload["session_id"] = json!("provider-beta");
    payload["prompt_id"] = json!("background-launch");
    activity::ingest_provider_hook_input(
        &fixture.state.context,
        AgentKind::Claude,
        None,
        ProviderHookInput {
            id: &record.id,
            runtime_id: &record.runtime.as_ref().unwrap().launch_id,
            payload: &serde_json::to_vec(&payload).unwrap(),
            attention_authority: None,
        },
    )
    .unwrap();
}

async fn stopped_background_launch() -> (WakeFixture, SessionRecord) {
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_transcript(&fixture);
    let record = load_session_record(&fixture.state.context, "beta").unwrap();
    for event in [
        json!({"hook_event_name":"UserPromptSubmit"}),
        json!({"hook_event_name":"PreToolUse","tool_name":"Bash","tool_use_id":"launcher"}),
        json!({"hook_event_name":"PostToolUse","tool_name":"Bash","tool_use_id":"launcher"}),
        json!({
            "hook_event_name":"Stop", "stop_hook_active":false,
            "background_tasks":[{"id":"detached-task"}]
        }),
    ] {
        claude_hook(&fixture, &record, event);
    }
    assert_eq!(
        activity::pending::open_claude_tools(&fixture.state.context, &record),
        Some(false)
    );
    let stopped = activity::controller_state_for_record(&fixture.state.context, &record).unwrap();
    assert_eq!(stopped.phase, TurnPhase::Working);
    assert_eq!(stopped.semantic_event.unwrap().kind, "stop_observed");

    (fixture, record)
}

fn fake_claude_status(fixture: &WakeFixture, status: &str) -> PathBuf {
    let bin = fixture.temp.path().join("fake-claude");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\n[ \"$*\" = 'agents --json' ] || exit 42\nprintf '%s\\n' '{}'\n",
            json!([{"sessionId":"provider-beta","status":status}]),
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    bin
}

fn assert_wake_submitted(fixture: &WakeFixture) {
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "prompt_submitted", "{receipt}");
    assert_eq!(receipt["notified_generation"], 1);
    let submissions = fs::read_to_string(fixture.temp.path().join("submissions")).unwrap();
    assert_eq!(submissions.lines().count(), 1);
}

#[tokio::test]
async fn claude_stop_without_idle_prompt_completes_and_wakes() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let (fixture, record) = stopped_background_launch().await;
    let bin = fake_claude_status(&fixture, "idle");
    let _provider = EnvGuard::set(&lock, "AGENT_SESSION_CLAUDE_BIN", bin.to_str().unwrap());

    tokio::time::sleep(activity::CLAUDE_NOTIFICATION_STOP_DEBOUNCE).await;
    dispatch_wake(&fixture).await;

    let state = activity::controller_state_for_record(&fixture.state.context, &record).unwrap();
    assert_eq!(state.phase, TurnPhase::Waiting);
    assert_eq!(state.last_turn.unwrap().outcome, "completed");
    assert_wake_submitted(&fixture);
}

#[tokio::test]
async fn claude_stop_with_native_busy_leaves_the_wake_queued() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let (fixture, record) = stopped_background_launch().await;
    let bin = fake_claude_status(&fixture, "busy");
    let _provider = EnvGuard::set(&lock, "AGENT_SESSION_CLAUDE_BIN", bin.to_str().unwrap());

    dispatch_wake(&fixture).await;

    let state = activity::controller_state_for_record(&fixture.state.context, &record).unwrap();
    assert_eq!(state.phase, TurnPhase::Working);
    assert_eq!(state.last_turn, None);
    fixture.assert_no_input("");
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "queued");
    assert_eq!(receipt["attempted_generation"], 0);
}

#[tokio::test]
async fn claude_stop_with_background_task_wakes_after_idle_prompt() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let (fixture, record) = stopped_background_launch().await;
    claude_hook(
        &fixture,
        &record,
        json!({"hook_event_name":"Notification","notification_type":"idle_prompt"}),
    );
    tokio::time::sleep(activity::CLAUDE_NOTIFICATION_STOP_DEBOUNCE).await;
    dispatch_wake(&fixture).await;
    assert_wake_submitted(&fixture);
}

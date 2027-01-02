//! Claude turn settlement from Stop or Interrupt and subsequent idle evidence.
use super::test_clock::TestClock;
use super::*;
use pretty_assertions::{assert_eq, assert_ne};

struct Fixture {
    _tmp: tempfile::TempDir,
    _clock: TestClock,
    context: CliContext,
    record: SessionRecord,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        let clock = TestClock::freeze();
        let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
        activate_runtime(&context, &created.record).unwrap();
        Self {
            _tmp: tmp,
            _clock: clock,
            context,
            record: created.record,
        }
    }

    fn hook(&self, name: &str, prompt: &str, fields: Value) {
        let mut raw =
            json!({"hook_event_name": name, "session_id": "session-1", "prompt_id": prompt});
        raw.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let runtime = &self.record.runtime.as_ref().unwrap().launch_id;
        let event = normalize_provider_hook(AgentKind::Claude, None, runtime, &raw)
            .unwrap()
            .unwrap();
        ingest_event(&self.context, &self.record.id, event).unwrap();
        self._clock.advance(Duration::from_millis(100));
    }

    fn stop(&self, prompt: &str) {
        self.hook(
            "Stop",
            prompt,
            json!({"stop_hook_active": false, "background_tasks": []}),
        );
    }

    fn tool(&self, prompt: &str, call: &str) {
        self.hook(
            "PreToolUse",
            prompt,
            json!({"tool_name": "Bash", "tool_use_id": call, "tool_input": {"command": call}}),
        );
        self.hook(
            "PostToolUse",
            prompt,
            json!({"tool_name": "Bash", "tool_use_id": call, "tool_input": {"command": call},
                "tool_response": {"stdout": "", "stderr": "", "interrupted": false}}),
        );
    }

    /// The structured idle listing observed after the latest accepted event.
    fn observe_idle(&self) {
        self.observe_idle_with_closure(false);
    }

    fn observe_idle_with_closure(&self, closed: bool) {
        self._clock.advance(Duration::from_millis(1100));
        let state = state_for_view(&self.context, &self.record).unwrap();
        let runtime = self.record.runtime.as_ref().unwrap();
        let mut sidecar = json!({
            "schema_version": "agent-session.activity-shadow.v1",
            "runtime_id": runtime.launch_id, "runtime_generation": runtime.generation,
            "activity_revision": state.revision,
            "observation": {"observer_version": "claude-agents.v1",
                "rule_id": "claude_agents_idle", "observed_at": now(),
                "projection": "waiting", "disagrees": true}
        });
        if closed {
            sidecar["observation"]["tool_calls_closed"] = json!("closed-at-turn-end");
        }
        fs::write(
            session_dir(&self.context, &self.record.id).join("activity.shadow.json"),
            serde_json::to_vec(&sidecar).unwrap(),
        )
        .unwrap();
    }

    fn state(&self) -> TurnState {
        state_for_view(&self.context, &self.record).unwrap()
    }
}

#[test]
fn unannounced_turn_after_settled_turn_settles_on_stop_and_idle() {
    let f = Fixture::new();
    f.hook("UserPromptSubmit", "A", json!({}));
    f.stop("A");
    f.observe_idle();
    assert_eq!(f.state().phase, TurnPhase::Waiting);
    f.tool("B", "call-b1");
    f.stop("B");
    f.observe_idle();
    assert_eq!(f.state().phase, TurnPhase::Waiting);
}

/// The wake's events arrive before the previous Stop was settled by an idle
/// sample, so the wake turn's own Stop must close the stale open turn.
#[test]
fn unannounced_turn_after_unsettled_stop_settles_on_stop_and_idle() {
    let f = Fixture::new();
    f.hook("UserPromptSubmit", "A", json!({}));
    f.stop("A");
    f.tool("B", "call-b1");
    f.stop("B");
    f.observe_idle();
    let state = f.state();
    assert_eq!(state.phase, TurnPhase::Waiting);
    assert!(state.current_turn.is_none());
    assert_eq!(state.last_turn.unwrap().outcome, "completed");
}

#[test]
fn unannounced_successor_stop_without_idle_or_after_more_work_stays_open() {
    let f = Fixture::new();
    f.hook("UserPromptSubmit", "A", json!({}));
    f.stop("A");
    f.tool("B", "call-b1");
    f.stop("B");
    assert_eq!(f.state().phase, TurnPhase::Working, "no idle proof yet");
    f.observe_idle();
    f.tool("B", "call-b2");
    assert_eq!(f.state().phase, TurnPhase::Working, "work after the Stop");
}

#[test]
fn late_stop_of_a_closed_turn_cannot_settle_the_open_turn() {
    let f = Fixture::new();
    f.hook("UserPromptSubmit", "C", json!({}));
    f.stop("C");
    f.observe_idle();
    f.hook("UserPromptSubmit", "A", json!({}));
    f.stop("A");
    f.stop("C");
    f.observe_idle();
    let state = f.state();
    assert_ne!(state.phase, TurnPhase::Waiting);
    assert!(state.current_turn.is_some());
}

#[test]
fn claude_interrupt_after_denial_settles_without_stop() {
    let f = Fixture::new();
    f.hook("UserPromptSubmit", "A", json!({}));
    f.hook(
        "PreToolUse",
        "A",
        json!({"tool_name":"Bash","tool_use_id":"call","tool_input":{"command":"true"}}),
    );
    f.hook(
        "PermissionRequest",
        "A",
        json!({"tool_name":"Bash","tool_input":{"command":"true"}}),
    );
    assert_eq!(f.state().phase, TurnPhase::NeedsInput);
    f.hook("Interrupt", "A", json!({"reason":"permission_denied"}));
    assert_eq!(f.state().phase, TurnPhase::Working);
    assert_eq!(
        pending::open_claude_tools(&f.context, &f.record),
        Some(true)
    );
    f.observe_idle_with_closure(true);
    let state = f.state();
    assert_eq!(state.phase, TurnPhase::Waiting);
    assert!(state.current_turn.is_none());
    assert_eq!(state.last_turn.unwrap().outcome, "interrupted");
    assert_eq!(
        pending::open_claude_tools(&f.context, &f.record),
        Some(false)
    );
    f.hook(
        "Notification",
        "A",
        json!({"notification_type":"idle_prompt"}),
    );
    assert_eq!(f.state().last_turn.unwrap().outcome, "interrupted");
}

#[test]
fn claude_interrupt_while_working_needs_same_turn_idle() {
    let f = Fixture::new();
    f.hook("UserPromptSubmit", "A", json!({}));
    f.stop("A");
    f.hook("Interrupt", "B", json!({"reason":"stop"}));
    f.observe_idle();
    assert_ne!(f.state().phase, TurnPhase::Waiting);
    f.hook("Interrupt", "A", json!({"reason":"stop"}));
    f.tool("A", "continued");
    f.observe_idle();
    assert_ne!(f.state().phase, TurnPhase::Waiting);
    f.hook("Interrupt", "A", json!({"reason":"stop"}));
    f.observe_idle();
    let state = f.state();
    assert_eq!(state.phase, TurnPhase::Waiting);
    assert_eq!(state.last_turn.unwrap().outcome, "interrupted");
}

#[test]
fn claude_interrupt_preserves_background_task_evidence() {
    let f = Fixture::new();
    f.hook("UserPromptSubmit", "A", json!({}));
    f.hook(
        "Stop",
        "A",
        json!({"stop_hook_active":false,"background_tasks":[{"id":"task"}]}),
    );
    f.hook("Interrupt", "A", json!({"reason":"stop"}));
    f.observe_idle();
    assert_ne!(f.state().phase, TurnPhase::Waiting);
    f.hook(
        "Notification",
        "A",
        json!({"notification_type":"idle_prompt"}),
    );
    assert!(f.state().last_turn.unwrap().has_background_tasks());
}

#[test]
fn claude_interrupt_can_be_confirmed_by_idle_prompt_before_sampling() {
    let f = Fixture::new();
    f.hook("UserPromptSubmit", "A", json!({}));
    f.hook(
        "PreToolUse",
        "A",
        json!({"tool_name":"Write","tool_use_id":"call","tool_input":{}}),
    );
    f.hook("Interrupt", "A", json!({"reason":"stop"}));
    f.hook(
        "Notification",
        "A",
        json!({"notification_type":"idle_prompt"}),
    );
    assert_eq!(f.state().last_turn.unwrap().outcome, "interrupted");
    assert_eq!(
        pending::open_claude_tools(&f.context, &f.record),
        Some(false)
    );
}

#[test]
fn tool_closure_needs_a_listing_started_after_idle_prompt_on_the_same_revision() {
    let f = Fixture::new();
    f.hook("UserPromptSubmit", "A", json!({}));
    f.hook(
        "PreToolUse",
        "A",
        json!({"tool_name":"Bash", "tool_use_id":"call","tool_input":{}}),
    );
    let before_stop = now();
    f.stop("A");
    let before_prompt = now();
    f._clock.advance(Duration::from_millis(100));
    f.hook(
        "Notification",
        "A",
        json!({"notification_type":"idle_prompt"}),
    );
    let completed = f.state();
    let open = || pending::open_claude_tools(&f.context, &f.record);
    assert_eq!(open(), Some(true));
    f.observe_idle_with_closure(true);
    let path = session_dir(&f.context, &f.record.id).join("activity.shadow.json");
    let valid: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for (key, value) in [
        ("/observation/observed_at", json!(before_stop)),
        ("/observation/observed_at", json!(before_prompt)),
        (
            "/observation/observed_at",
            json!(completed.last_turn.unwrap().completed_at),
        ),
        ("/runtime_id", json!("replacement")),
        (
            "/runtime_generation",
            json!(f.record.runtime.as_ref().unwrap().generation + 1),
        ),
        ("/activity_revision", json!(completed.revision - 1)),
    ] {
        let mut changed = valid.clone();
        *changed.pointer_mut(key).unwrap() = value;
        fs::write(&path, changed.to_string()).unwrap();
        assert_eq!(open(), Some(true), "{key}");
    }
    fs::write(&path, valid.to_string()).unwrap();
    f._clock.advance(Duration::from_secs(60));
    assert_eq!(open(), Some(false));
    assert_eq!(f.state().revision, completed.revision);
}

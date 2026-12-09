//! A Claude turn that begins without `UserPromptSubmit` (a native mailbox wake)
//! still settles from its own Stop plus structured idle (sympoies/nils-cli#4444).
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
        self._clock.advance(Duration::from_millis(1100));
        let state = state_for_view(&self.context, &self.record).unwrap();
        let runtime = self.record.runtime.as_ref().unwrap();
        let sidecar = json!({
            "schema_version": "agent-session.activity-shadow.v1",
            "runtime_id": runtime.launch_id, "runtime_generation": runtime.generation,
            "activity_revision": state.revision,
            "observation": {"observer_version": "claude-agents.v1",
                "rule_id": "claude_agents_idle", "observed_at": now(),
                "projection": "waiting", "disagrees": true}
        });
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

//! A switch restarts the runtime, so it waits for work that restart would drop
//! (sympoies/nils-cli#5197).
use super::*;
use crate::session_account::claude_idle::{apply_queued, apply_queued_at};
use pretty_assertions::assert_eq;

fn ingest(st: &ServeState, record: &SessionRecord, turn: &str, kind: &str, extra: Value) {
    let mut event = json!({
        "schema_version": crate::activity::TURN_EVENT_VERSION,
        "event_id": uuid::Uuid::new_v4().to_string(),
        "runtime_id": record.runtime.as_ref().unwrap().launch_id,
        "provider": "claude", "provider_session_id": "resume-session-id",
        "provider_turn_id": turn, "kind": kind,
        "source_kind": "provider_hook", "confidence": "observed"
    });
    event
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    crate::activity::ingest_event(
        &st.context,
        &record.id,
        serde_json::from_value(event).unwrap(),
    )
    .unwrap();
}

fn stop(st: &ServeState, record: &SessionRecord, turn: &str, background: bool) {
    let evidence = if background {
        json!({"completion_candidate_reason": "background_tasks_present"})
    } else {
        json!({"completion_candidate": true, "completion_candidate_reason": "candidate"})
    };
    ingest(st, record, turn, "stop_observed", evidence);
}

/// A finished turn, closed by the later `idle_prompt` as Claude reports it.
fn finish_turn(st: &ServeState, record: &SessionRecord, turn: &str, background: bool) {
    ingest(st, record, turn, "turn_started", json!({}));
    stop(st, record, turn, background);
    ingest(st, record, turn, "turn_completed", json!({}));
}

fn deliver_prompt(st: &ServeState, record: &SessionRecord) {
    use crate::send::input_origin::{Kind, record as record_input};
    record_input(&st.context, record, "one more thing", Kind::Send).unwrap();
}

fn view(st: &ServeState, record: &SessionRecord) -> Value {
    let current = load_session_record(&st.context, &record.id).unwrap();
    serde_json::to_value(crate::claude_account::view_for_record(&current)).unwrap()
}

fn last_turn(st: &ServeState, record: &SessionRecord) -> Value {
    let state = crate::activity::state_for_view(&st.context, record).unwrap();
    serde_json::to_value(state.last_turn).unwrap()
}

fn launches(root: &Path) -> usize {
    fs::read_to_string(root.join("tmux.log"))
        .unwrap_or_default()
        .matches("new-session")
        .count()
}

fn assert_waits(st: &ServeState, record: &SessionRecord, root: &Path, reason: &str) {
    let view = view(st, record);
    assert_eq!(view["selected_account"], "alpha");
    assert_eq!(view["next"]["state"], "queued");
    assert_eq!(view["next"]["blocking_reason"], reason);
    assert_eq!(launches(root), 0);
}

fn assert_applied(st: &ServeState, record: &SessionRecord, root: &Path) {
    let view = view(st, record);
    assert_eq!(view["selected_account"], "beta");
    assert!(view.get("next").is_none());
    assert_eq!(launches(root), 1);
}

/// Apply the queued switch at a time when the wait for input is over.
fn apply_after_the_wait(st: &ServeState, record: &SessionRecord) {
    let later = jiff::Timestamp::now()
        .checked_add(jiff::SignedDuration::from_secs(60))
        .unwrap();
    apply_queued_at(&st.context, &record.id, &st.tmux_bin, later).unwrap();
}

fn request(st: &ServeState, record: &SessionRecord) {
    crate::session_account::switch(&st.context, &record.id, "beta", None, &st.tmux_bin).unwrap();
}

#[tokio::test]
async fn claude_switch_waits_until_a_delivered_prompt_is_answered() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    finish_turn(&st, &record, "turn-1", false);
    deliver_prompt(&st, &record);
    // Claude has not reported the prompt yet, so the turn state is still idle.
    request(&st, &record);
    assert_waits(&st, &record, tmp.path(), "input_unacknowledged");
    apply_queued(&st.context, &record.id, &st.tmux_bin).unwrap();
    assert_waits(&st, &record, tmp.path(), "input_unacknowledged");
    finish_turn(&st, &record, "turn-2", false);
    apply_queued(&st.context, &record.id, &st.tmux_bin).unwrap();
    assert_applied(&st, &record, tmp.path());
    assert_eq!(view(&st, &record).get("unanswered_input"), None);
}

#[tokio::test]
async fn claude_switch_stops_waiting_for_input_that_never_starts_a_turn() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    finish_turn(&st, &record, "turn-1", false);
    deliver_prompt(&st, &record);
    request(&st, &record);
    assert_waits(&st, &record, tmp.path(), "input_unacknowledged");
    apply_after_the_wait(&st, &record);
    assert_applied(&st, &record, tmp.path());
    let view = view(&st, &record);
    let reported = view["unanswered_input"].as_array().unwrap();
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0]["kind"], "send");
    let delivered_at = reported[0]["delivered_at"].as_str().unwrap();
    assert!(delivered_at.parse::<jiff::Timestamp>().is_ok());
}

#[tokio::test]
async fn claude_switch_does_not_report_input_delivered_during_a_turn() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    ingest(&st, &record, "turn-1", "turn_started", json!({}));
    // Claude handles this input in the open turn, without a newer one.
    deliver_prompt(&st, &record);
    stop(&st, &record, "turn-1", false);
    ingest(&st, &record, "turn-1", "turn_completed", json!({}));
    request(&st, &record);
    apply_after_the_wait(&st, &record);
    assert_applied(&st, &record, tmp.path());
    assert_eq!(view(&st, &record).get("unanswered_input"), None);
}

fn fail_switch_after_stop(st: &ServeState, record: &SessionRecord) -> Value {
    finish_turn(st, record, "turn-1", false);
    deliver_prompt(st, record);
    let expected = json!(crate::send::input_origin::unanswered(&st.context, record));
    assert_eq!(expected[0]["kind"], "send");
    request(st, record);

    let script = fs::read_to_string(&st.tmux_bin).unwrap();
    fs::write(
        &st.tmux_bin,
        script.replace("new-session) ", "new-session) exit 1; "),
    )
    .unwrap();
    let later = jiff::Timestamp::now()
        .checked_add(jiff::SignedDuration::from_secs(60))
        .unwrap();
    let error = apply_queued_at(&st.context, &record.id, &st.tmux_bin, later).unwrap_err();
    fs::write(&st.tmux_bin, script).unwrap();
    assert_eq!(error.code(), "claude-account-switch-resume-failed");
    let account = view(st, record);
    assert_eq!(account["selected_account"], "alpha");
    assert_eq!(account["next"]["state"], "failed");
    expected
}

#[tokio::test]
async fn failed_switch_reports_dropped_input_before_retry() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    let expected = fail_switch_after_stop(&st, &record);
    assert_eq!(view(&st, &record)["unanswered_input"], expected);
}

#[tokio::test]
async fn failed_switch_keeps_dropped_input_through_original_account_launch() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    let expected = fail_switch_after_stop(&st, &record);
    crate::session_account::switch(&st.context, &record.id, "alpha", None, &st.tmux_bin).unwrap();
    let cancelled = view(&st, &record);
    assert!(cancelled.get("next").is_none());
    crate::resume_session_by_id(&st.context, &record.id, &st.tmux_bin).unwrap();
    let resumed = view(&st, &record);
    assert_eq!(resumed["selected_account"], "alpha");
    assert_eq!(resumed["unanswered_input"], expected);
    assert_eq!(cancelled["unanswered_input"], expected);
    let mut subsequent = load_session_record(&st.context, &record.id).unwrap();
    crate::claude_account::prepare_launch(&mut subsequent).unwrap();
    let account = json!(crate::claude_account::view_for_record(&subsequent));
    assert_eq!(account.get("unanswered_input"), None);
}

#[tokio::test]
async fn refused_stop_does_not_report_dropped_input() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, probe) = idle_account_fixture(&lock, tmp.path());
    finish_turn(&st, &record, "turn-1", false);
    deliver_prompt(&st, &record);
    request(&st, &record);
    drop(probe);
    let tmux = logging_tmux(tmp.path(), &tmp.path().join("tmux.log"));
    let later = jiff::Timestamp::now()
        .checked_add(jiff::SignedDuration::from_secs(60))
        .unwrap();
    let error = apply_queued_at(&st.context, &record.id, &tmux, later).unwrap_err();
    assert_eq!(error.code(), "session-termination-failed");
    assert_eq!(view(&st, &record).get("unanswered_input"), None);
}

#[tokio::test]
async fn a_new_account_choice_keeps_the_report_of_a_failed_switch() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (_st, _broker, mut record, _probe) = idle_account_fixture(&lock, tmp.path());
    let reported = json!([{"kind": "send", "delivered_at": "2026-12-24T00:00:00Z"}]);
    crate::claude_account::queue_next(&mut record, "beta").unwrap();
    record.extra.get_mut("claude_account_next").unwrap()["unanswered_input"] = reported.clone();
    crate::claude_account::queue_next(&mut record, "gamma").unwrap();
    let next = &record.extra["claude_account_next"];
    assert_eq!(next["account"], "gamma");
    assert_eq!(next["unanswered_input"], reported);
}

#[tokio::test]
async fn claude_switch_waits_for_background_tasks_of_a_completed_turn() {
    let lock = GlobalStateLock::new();
    // Claude can handle a finished task under a new prompt or the closed one.
    for announced in [true, false] {
        let (tmp, _runtime) = short_runtime_tempdir(&lock);
        let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
        finish_turn(&st, &record, "turn-1", true);
        request(&st, &record);
        assert_waits(&st, &record, tmp.path(), "background_tasks_running");
        if announced {
            finish_turn(&st, &record, "turn-2", false);
        } else {
            stop(&st, &record, "turn-1", false);
        }
        apply_queued(&st.context, &record.id, &st.tmux_bin).unwrap();
        assert_applied(&st, &record, tmp.path());
    }
}

#[tokio::test]
async fn claude_switch_waits_for_tasks_reported_after_interrupt() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    ingest(&st, &record, "turn-1", "turn_started", json!({}));
    ingest(
        &st,
        &record,
        "turn-1",
        "stop_observed",
        json!({"completion_candidate": true, "completion_candidate_reason": "interrupted"}),
    );
    // idle_prompt closes the interrupted turn before Stop reports the tasks.
    ingest(&st, &record, "turn-1", "turn_completed", json!({}));
    stop(&st, &record, "turn-1", true);
    assert_eq!(last_turn(&st, &record)["outcome"], "interrupted");
    request(&st, &record);
    assert_waits(&st, &record, tmp.path(), "background_tasks_running");
    stop(&st, &record, "turn-1", false);
    apply_queued(&st.context, &record.id, &st.tmux_bin).unwrap();
    assert_applied(&st, &record, tmp.path());
}

#[tokio::test]
async fn claude_switch_leaves_a_failed_turn_despite_its_background_tasks() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    ingest(&st, &record, "turn-1", "turn_started", json!({}));
    stop(&st, &record, "turn-1", true);
    ingest(&st, &record, "turn-1", "turn_failed", json!({}));
    request(&st, &record);
    assert_applied(&st, &record, tmp.path());
}

#[tokio::test]
async fn a_replaced_runtime_forgets_background_tasks() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, mut record, _probe) = idle_account_fixture(&lock, tmp.path());
    finish_turn(&st, &record, "turn-1", true);
    assert_eq!(last_turn(&st, &record)["background_tasks_present"], true);
    let runtime = record.runtime.as_mut().unwrap();
    runtime.launch_id = "replacement-runtime".into();
    runtime.generation += 1;
    crate::write_session_record(&st.context, &record).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();
    assert!(crate::activity::settle_starting(&st.context, &record, None).unwrap());
    assert_eq!(
        last_turn(&st, &record).get("background_tasks_present"),
        None
    );
}

#[tokio::test]
async fn claude_switch_waits_for_a_prompt_a_hook_classified_before_its_turn_started() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    finish_turn(&st, &record, "turn-1", false);
    deliver_prompt(&st, &record);
    let store = crate::send::input_origin::Store::new(&st.context.state_dir.join("input-origin"));
    let runtime = &record.runtime.as_ref().unwrap().launch_id;
    let now = crate::coordination::now_epoch() as u64;
    let classified = store.consume(&record.id, runtime, b"one more thing", now);
    assert!(classified.unwrap().is_some());
    request(&st, &record);
    assert_waits(&st, &record, tmp.path(), "input_unacknowledged");
}

#[tokio::test]
async fn claude_switch_waits_for_background_tasks_of_a_reopened_turn() {
    let lock = GlobalStateLock::new();
    let attention = json!({"attention_id": "ask", "attention_kind": "approval"});
    let progress = vec![("progress", json!({}))];
    let asked = vec![
        ("attention_requested", attention.clone()),
        ("attention_cleared", attention),
    ];
    for events in [progress, asked] {
        let (tmp, _runtime) = short_runtime_tempdir(&lock);
        let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
        finish_turn(&st, &record, "turn-1", true);
        for (kind, extra) in events {
            ingest(&st, &record, "turn-1", kind, extra);
        }
        ingest(&st, &record, "turn-1", "turn_completed", json!({}));
        request(&st, &record);
        assert_waits(&st, &record, tmp.path(), "background_tasks_running");
    }
}

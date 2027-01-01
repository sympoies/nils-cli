//! Serialize bridge activity away from the stdio loop. Guarded send holds
//! the record lock until the provider confirms work, so never wait on that
//! lock from the task which reads the confirmation.
use super::*;
use crate::structured_runtime::{
    control::BridgeStatus,
    turn::{Outcome, SharedView, View},
};
use tokio::sync::mpsc;

pub(super) fn ignore_hook(context: &CliContext, id: &str, agent: AgentKind) -> bool {
    agent == AgentKind::Claude
        && load_session_record(context, id).is_ok_and(|r| crate::claude_structured::is_ours(&r))
}

pub(super) fn admitted(record: &SessionRecord, admission: EventAdmission) -> bool {
    crate::claude_structured::is_ours(record) == matches!(admission, EventAdmission::Structured(_))
}

pub(crate) type Reports = mpsc::Sender<(u64, Option<Outcome>)>;

pub(crate) fn project(
    context: CliContext,
    id: String,
    status: BridgeStatus,
    view: SharedView,
) -> Reports {
    let (tx, mut rx) = mpsc::channel(64);
    tokio::task::spawn_blocking(move || {
        while let Some((request, outcome)) = rx.blocking_recv() {
            let event = event(&status, request, outcome);
            if ingest_event_retry_with_admission(
                &context,
                &id,
                event,
                EventAdmission::Structured(outcome),
            )
            .is_err()
            {
                if let Ok(mut state) = view.lock() {
                    *state = View::Closed
                }
                return;
            }
        }
    });
    tx
}

fn event(status: &BridgeStatus, request: u64, outcome: Option<Outcome>) -> TurnEvent {
    let (kind, tag) = match outcome {
        None => (TurnEventKind::TurnStarted, "start"),
        Some(Outcome::Completed) => (TurnEventKind::TurnCompleted, "completed"),
        Some(Outcome::Interrupted) => (TurnEventKind::TurnCompleted, "interrupted"),
        _ => (TurnEventKind::TurnFailed, "failed"),
    };
    TurnEvent {
        schema_version: TURN_EVENT_VERSION.into(),
        event_id: format!("stream:{request}:{tag}"),
        runtime_id: status.binding.launch_id.clone(),
        provider: AgentKind::Claude.as_str().into(),
        provider_session_id: Some(status.conversation_id.clone()),
        provider_turn_id: Some(format!("stream-{request}")),
        kind,
        completion_candidate: false,
        completion_candidate_reason: None,
        failure_reason: (outcome == Some(Outcome::Failed)).then(|| "unknown".into()),
        attention_id: None,
        attention_kind: None,
        attention_correlation_ambiguous: false,
        attention_correlation_exact: false,
        tool_call: None,
        agy_turn: None,
        confidence: Confidence::Authoritative,
        source_kind: SourceKind::Runtime,
        provider_time: None,
    }
}

// Only the private bridge admission can supply an interruption. No string in
// a terminal hook or generic activity event can select this outcome.
pub(super) fn record_outcome(admission: EventAdmission, document: &mut ActivityDocument) {
    if let EventAdmission::Structured(Some(Outcome::Interrupted)) = admission
        && let Some(last) = document.state.last_turn.as_mut()
    {
        last.outcome = "interrupted".into();
    }
}

#[test]
fn projection_serializes_record_writes_without_claiming_new_ingress() {
    use pretty_assertions::assert_eq;
    let dir = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: dir.path().to_owned(),
        host: None,
    };
    let id = "projecting";
    std::fs::create_dir_all(session_dir(&context, id)).unwrap();
    for (source, ingress) in [
        (EventAdmission::Generic, true),
        (EventAdmission::CodexProtocol, true),
        (EventAdmission::Structured(Some(Outcome::Completed)), false),
    ] {
        let _writer =
            pending::acquire_record(&context, id, ActivityLockMode::Blocking, source).unwrap();
        assert!(
            crate::try_acquire_session_record_lock(&context, id)
                .unwrap()
                .is_none()
        );
        assert_eq!(pending::event_pending(&context, id).unwrap(), ingress);
    }
}

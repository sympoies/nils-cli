//! Two evaluations of one operation: a manual request and the startup
//! recovery pass can both read the ready receipt before either one commits.

use super::*;
use pretty_assertions::assert_eq;

fn titled(topic: &str) -> SessionTitleState {
    SessionTitleState {
        topic: Some(topic.to_string()),
        topic_source: SessionTitleTopicSource::Auto,
        references: Vec::new(),
        activity: None,
        extra: BTreeMap::new(),
    }
}

fn rendered(response: &RetitleV3Response) -> serde_json::Value {
    serde_json::to_value(response).unwrap()
}

fn document(context: &CliContext, id: &str) -> Vec<u8> {
    fs::read(
        context
            .state_dir
            .join(format!("sessions/{id}/session.json")),
    )
    .unwrap()
}

#[test]
fn both_evaluations_past_the_unlocked_read_return_one_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let id = "same-operation";
    let rows = codex_row("user", "make long retitle reliable", "turn-one");
    let (context, catalog, _) = fixture(tmp.path(), id, None, &rows);
    let hash = refresh_once(&context, &catalog, id, &request(id, 0, 0))
        .unwrap()
        .operation_hash;
    let first = inference_context(&context, id, &hash).unwrap();
    let second = inference_context(&context, id, &hash).unwrap();
    let commit = |inference: &InferenceContext| {
        let state = titled("Reliable long retitle");
        commit_inference(&context, &catalog, id, inference, state, &[])
    };

    let committed = commit(&first).unwrap();
    let after_first = document(&context, id);
    let repeated = commit(&second);

    assert_eq!(repeated.as_ref().err().map(CliError::code), None);
    assert_eq!(rendered(&repeated.unwrap()), rendered(&committed));
    assert_eq!(committed.outcome.as_deref(), Some("committed"));
    assert_eq!(committed.title_revision, 1);
    assert_eq!(document(&context, id), after_first);
}

#[test]
fn an_evaluation_that_reads_after_the_commit_returns_the_recorded_result() {
    let tmp = tempfile::tempdir().unwrap();
    let id = "late-evaluation";
    let rows = codex_row("user", "make long retitle reliable", "turn-one");
    let (context, catalog, _) = fixture(tmp.path(), id, None, &rows);
    let hash = refresh_once(&context, &catalog, id, &request(id, 0, 0))
        .unwrap()
        .operation_hash;
    let evaluate = || complete_manual_locally(&context, &catalog, id, &hash);

    let committed = evaluate().unwrap().expect("local title");
    let late = evaluate();

    assert_eq!(late.as_ref().err().map(CliError::code), None);
    let late = late.unwrap().expect("recorded result");
    assert_eq!(rendered(&late), rendered(&committed));
}

#[test]
fn a_recorded_failure_is_returned_as_that_failure() {
    // The second title is either valid or refused before the commit fence.
    for second_topic in ["Reliable long retitle", "objective:internal-projection"] {
        let tmp = tempfile::tempdir().unwrap();
        let id = "recorded-failure";
        let rows = codex_row("user", "make long retitle reliable", "turn-one");
        let (context, catalog, _) = fixture(tmp.path(), id, None, &rows);
        let hash = refresh_once(&context, &catalog, id, &request(id, 0, 0))
            .unwrap()
            .operation_hash;
        let first = inference_context(&context, id, &hash).unwrap();
        let second = inference_context(&context, id, &hash).unwrap();
        let commit = |inference: &InferenceContext, topic: &str| {
            commit_inference(&context, &catalog, id, inference, titled(topic), &[])
        };

        let failed = commit(&first, "objective:internal-projection").unwrap();
        let repeated = commit(&second, second_topic);

        assert_eq!(repeated.as_ref().err().map(CliError::code), None);
        assert_eq!(rendered(&repeated.unwrap()), rendered(&failed));
        assert_eq!(failed.outcome.as_deref(), Some("terminal_failure"));
        assert_eq!(failed.failure_class.as_deref(), Some("schema_validation"));
        assert_eq!(load_session_record(&context, id).unwrap().title, None);
    }
}

#[test]
fn a_change_by_another_operation_is_still_a_conflict() {
    let tmp = tempfile::tempdir().unwrap();
    let id = "other-operation";
    let rows = codex_row("user", "make long retitle reliable", "turn-one");
    let (context, catalog, transcript) = fixture(tmp.path(), id, None, &rows);
    let hash = refresh_once(&context, &catalog, id, &request(id, 0, 0))
        .unwrap()
        .operation_hash;
    let inference = inference_context(&context, id, &hash).unwrap();
    // A second request folds newer history, so the memory the first
    // evaluation read is superseded while its receipt is still ready.
    fs::OpenOptions::new()
        .append(true)
        .open(&transcript)
        .unwrap()
        .write_all(codex_row("assistant", "still working on it", "turn-one").as_bytes())
        .unwrap();
    let mut other = request(id, 0, inference.memory_revision);
    other.idempotency_key = "another-request".to_string();
    let other = refresh_once(&context, &catalog, id, &other).unwrap();
    assert_ne!(other.operation_hash, hash);
    let before = document(&context, id);

    let state = titled("Reliable long retitle");
    let error = commit_inference(&context, &catalog, id, &inference, state, &[]).unwrap_err();

    assert_eq!(error.code(), "retitle-v3-state-conflict");
    assert_eq!(document(&context, id), before);
}

#[test]
fn a_result_recorded_before_a_relaunch_is_still_a_conflict() {
    let tmp = tempfile::tempdir().unwrap();
    let id = "relaunched";
    let rows = codex_row("user", "make long retitle reliable", "turn-one");
    let (context, catalog, _) = fixture(tmp.path(), id, None, &rows);
    let hash = refresh_once(&context, &catalog, id, &request(id, 0, 0))
        .unwrap()
        .operation_hash;
    let inference = inference_context(&context, id, &hash).unwrap();
    let commit = || {
        let state = titled("Reliable long retitle");
        commit_inference(&context, &catalog, id, &inference, state, &[])
    };
    commit().unwrap();
    let mut record = load_session_record(&context, id).unwrap();
    record.runtime.as_mut().unwrap().launch_id = "launch-replacement".to_string();
    crate::write_session_record(&context, &record).unwrap();

    assert_eq!(commit().unwrap_err().code(), "retitle-v3-state-conflict");
}

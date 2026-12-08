use super::*;
use crate::provider_continuity::{self, Kind};
use pretty_assertions::assert_eq;

fn claude_clear_hook(
    context: &CliContext,
    id: &str,
    runtime_id: &str,
    payload: Value,
) -> Result<bool, CliError> {
    let payload = serde_json::to_vec(&payload).unwrap();
    ingest_provider_hook_input(
        context,
        AgentKind::Claude,
        None,
        ProviderHookInput {
            id,
            runtime_id,
            payload: &payload,
            attention_authority: None,
        },
    )
}

fn continuity(record: &SessionRecord) -> Option<Value> {
    provider_continuity::projection(record, "running")
        .map(|proof| serde_json::to_value(proof).unwrap())
}

fn without_epoch(mut proof: Value) -> Value {
    for link in proof["links"].as_array_mut().unwrap() {
        link.as_object_mut().unwrap().remove("at_epoch");
    }
    proof
}

#[test]
fn in_tui_clear_in_the_same_runtime_records_the_link_the_cli_clear_records() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    activate_runtime(&context, &created.record).unwrap();
    let before = load_session_record(&context, &created.record.id).unwrap();
    let runtime_id = before.runtime.as_ref().unwrap().launch_id.clone();

    claude_clear_hook(
        &context,
        &before.id,
        &runtime_id,
        json!({"hook_event_name": "SessionStart", "source": "clear", "session_id": "fresh-session"}),
    )
    .unwrap();

    let after = load_session_record(&context, &before.id).unwrap();
    // The CLI clear derives its link with this same writer from the record
    // before and after the conversation change.
    let mut cli_clear = after.clone();
    provider_continuity::append(&before, &mut cli_clear, Kind::Clear);
    let recorded = continuity(&after);
    assert!(recorded.is_some(), "the in-TUI clear is linked");
    let recorded = recorded.unwrap();
    assert_eq!(
        without_epoch(recorded.clone()),
        without_epoch(continuity(&cli_clear).expect("cli clear link"))
    );
    let link = &recorded["links"][0];
    assert_eq!(link["kind"], "clear");
    assert_eq!(link["from_conversation"], "session-1");
    assert_eq!(link["to_conversation"], "fresh-session");
    assert_eq!(link["from_incarnation"], link["to_incarnation"]);
    assert_eq!(link["to_incarnation"], runtime_id);
}

#[test]
fn a_conversation_change_without_clear_evidence_records_no_link() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    activate_runtime(&context, &created.record).unwrap();
    let id = created.record.id.clone();
    let runtime_id = load_session_record(&context, &id)
        .unwrap()
        .runtime
        .unwrap()
        .launch_id;

    // A clear for another runtime is refused and changes nothing.
    claude_clear_hook(
        &context,
        &id,
        "another-runtime",
        json!({"hook_event_name": "SessionStart", "source": "clear", "session_id": "foreign"}),
    )
    .unwrap_err();
    // A clear that keeps the conversation is not a change.
    claude_clear_hook(
        &context,
        &id,
        &runtime_id,
        json!({"hook_event_name": "SessionStart", "source": "clear", "session_id": "session-1"}),
    )
    .unwrap();
    // Startup and resume starts, and a new conversation observed without a
    // clear, are never promoted to a clear.
    for source in ["startup", "resume"] {
        claude_clear_hook(
            &context,
            &id,
            &runtime_id,
            json!({"hook_event_name": "SessionStart", "source": source, "session_id": "other"}),
        )
        .unwrap();
    }
    let record = load_session_record(&context, &id).unwrap();
    crate::conversation::observe_native(&context, &record, "observed-elsewhere").unwrap();

    let record = load_session_record(&context, &id).unwrap();
    assert_eq!(
        record.provider_resume.as_ref().unwrap().session_id,
        "observed-elsewhere"
    );
    assert!(continuity(&record).is_none());
    assert!(!record.extra.contains_key("provider_continuity"));
}

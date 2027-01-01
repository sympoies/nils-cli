//! Provider evidence that arrives after a guarded agy send stopped waiting.

use super::*;
use crate::agy::send_tests::{late, refused, send};
use crate::agy::turn_tests::Harness;
use pretty_assertions::assert_eq;
use serde_json::Value;

const ID: &str = "agy-late";

fn read(h: &Harness, record: &SessionRecord, key: &str) -> Value {
    let target = Target {
        session: ID.into(),
        expect_runtime: record.runtime.as_ref().unwrap().launch_id.clone(),
        idempotency_key: key.into(),
        text_stdin: false,
        tmux_bin: None,
        format: OutputFormat::Json,
    };
    serde_json::to_value(status(&h.context, record, &target, &h.tmux.0, None).unwrap()).unwrap()
}

fn record(h: &Harness) -> SessionRecord {
    load_session_record(&h.context, ID).unwrap()
}

/// Wait for a status other than the plain unknown of an unsettled attempt.
fn settled(h: &Harness, key: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = read(h, &record(h), key);
        if status != json!({"outcome": "unknown"}) || Instant::now() >= deadline {
            return status;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Send while the provider is silent, so the wait ends without evidence.
fn unconfirmed(h: &Harness, text: &str, key: &str) -> CliError {
    let _budget = crate::send::test_budget::Scope::enter(Duration::from_millis(300));
    let error = send(h, ID, text, &["--idempotency-key", key]).unwrap_err();
    assert_eq!(error.code(), "send-native-unconfirmed");
    assert_eq!(read(h, &record(h), key), json!({"outcome": "unknown"}));
    error
}

fn idle() -> Harness {
    let h = late::harness();
    h.start_idle(ID);
    h
}

#[test]
fn work_after_the_wait_settles_only_the_exact_attempt_as_submitted() {
    let h = idle();
    unconfirmed(&h, "synthetic body", "late-work");
    late::release(&h, &[late::text("working")]);
    assert_eq!(settled(&h, "late-work"), json!({"outcome": "submitted"}));
    // The turn can still fail on its quota. Delivery stays proved.
    late::release(&h, &[late::text(late::BANNER), late::end()]);
    let failed = h.wait_next_result(ID, &Value::Null);
    assert_eq!(
        failed["last_turn"]["provider_failure_kind"],
        "usage_exhausted"
    );
    assert_eq!(settled(&h, "late-work"), json!({"outcome": "submitted"}));
    // The key stays consumed and the prompt was written once.
    let (code, _) = refused(send(
        &h,
        ID,
        "synthetic body",
        &["--idempotency-key", "late-work"],
    ));
    assert_eq!(code, "send-idempotency-key-used");
    assert_eq!(late::prompts(&h), 1);
    // Another launch or conversation never inherits the evidence.
    let mut other = record(&h);
    other.runtime.as_mut().unwrap().launch_id = "other-launch".into();
    assert_eq!(read(&h, &other, "late-work"), json!({"outcome": "unknown"}));
    let mut other = record(&h);
    other.provider_resume.as_mut().unwrap().session_id =
        "00000000-0000-4000-8000-000000000000".into();
    assert_eq!(read(&h, &other, "late-work"), json!({"outcome": "unknown"}));
    // Damaged or lost evidence proves nothing, and the key stays consumed.
    let proof = std::fs::read_dir(session_dir(&h.context, ID))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains("send-delivery-"))
        .unwrap();
    std::fs::write(&proof, "{").unwrap();
    assert_eq!(
        read(&h, &record(&h), "late-work"),
        json!({"outcome": "unknown"})
    );
    std::fs::remove_file(&proof).unwrap();
    assert_eq!(
        read(&h, &record(&h), "late-work"),
        json!({"outcome": "unknown"})
    );
    let again = send(
        &h,
        ID,
        "synthetic body",
        &["--idempotency-key", "late-work"],
    );
    assert_eq!(refused(again).0, "send-idempotency-key-used");
    assert_eq!(late::prompts(&h), 1);
}

#[test]
fn an_ending_without_work_after_the_wait_keeps_its_reason() {
    let h = idle();
    let no_work = json!({"outcome": "unknown", "code": "agy-no-provider-work"});
    for (key, frames) in [
        ("stop", vec![late::end()]),
        (
            "echo",
            vec![
                late::update(json!({"sessionUpdate": "user_message_chunk",
                    "content": {"type": "text", "text": "same body"}})),
                late::text(" "),
                late::end(),
            ],
        ),
        (
            "expired",
            vec![
                late::text(
                    "agent executor error: generating and executing: request failed: synthetic: oauth2: token expired and refresh token is not set",
                ),
                late::end(),
            ],
        ),
    ] {
        unconfirmed(&h, "same body", key);
        late::release(&h, &frames);
        assert_eq!(settled(&h, key), no_work, "{key}");
        h.wait_phase(ID, "waiting");
    }
    // Later work on the same text belongs to its own attempt.
    unconfirmed(&h, "same body", "answered");
    late::release(&h, &[late::text("working"), late::end()]);
    assert_eq!(settled(&h, "answered"), json!({"outcome": "submitted"}));
    assert_eq!(settled(&h, "echo"), no_work);
    assert_eq!(late::prompts(&h), 4);
}

#[test]
fn a_quota_ending_after_the_wait_keeps_its_reason_and_reset() {
    let h = idle();
    unconfirmed(&h, "synthetic body", "with-reset");
    late::release(&h, &[late::text(late::BANNER), late::end()]);
    let status = settled(&h, "with-reset");
    let resets_at = h.wait_next_result(ID, &Value::Null)["last_turn"]["usage_resets_at"].clone();
    assert!(resets_at.is_string());
    assert_eq!(
        status,
        json!({"outcome": "unknown", "code": "agy-quota-exhausted", "resets_at": resets_at})
    );
    unconfirmed(&h, "synthetic body", "without-reset");
    late::release(
        &h,
        &[
            late::text("\n⚠ You have exhausted your quota on this model.\n"),
            late::end(),
        ],
    );
    assert_eq!(
        settled(&h, "without-reset"),
        json!({"outcome": "unknown", "code": "agy-quota-exhausted", "resets_at": null})
    );
}

/// Each case leaves no proof, so the attempt reads unknown without a reason.
#[test]
fn unattributable_evidence_after_the_wait_settles_nothing() {
    for frame in [
        // The terminal response of another request.
        r#"{"jsonrpc":"2.0","id":9999,"result":{"stopReason":"end_turn"}}"#.to_string(),
        // Work of another conversation.
        late::text("working").replace(late::CONVERSATION, "other-conversation"),
    ] {
        let h = idle();
        unconfirmed(&h, "synthetic body", "foreign");
        late::release(&h, &[frame]);
        let deadline = Instant::now() + Duration::from_secs(5);
        let record = record(&h);
        while crate::structured_runtime::send::view(&h.context, &record)
            != Some(crate::structured_runtime::turn::View::Closed)
        {
            assert!(Instant::now() < deadline, "the bridge stayed open");
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(read(&h, &record, "foreign"), json!({"outcome": "unknown"}));
    }
}

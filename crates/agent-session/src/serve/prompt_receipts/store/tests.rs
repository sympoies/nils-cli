use super::*;
use crate::serve::prompt_receipts::Outcome;
use pretty_assertions::assert_eq;
use std::os::unix::fs::PermissionsExt;

fn fixture() -> (tempfile::TempDir, CliContext, Receipt) {
    let temp = tempfile::TempDir::new().unwrap();
    let context = CliContext {
        state_dir: temp.path().to_path_buf(),
        host: None,
    };
    fs::create_dir_all(session_dir(&context, "receipt-session")).unwrap();
    let receipt = Receipt::unknown(
        "receipt-session".into(),
        "launch-one".into(),
        "attempt-one".into(),
    );
    (temp, context, receipt)
}

#[test]
fn a_concurrent_settler_cannot_lease_a_new_claim_before_dispatch() {
    let (_temp, context, receipt) = fixture();
    std::thread::scope(|scope| {
        let (visible_tx, visible_rx) = std::sync::mpsc::channel();
        let (observed_tx, observed_rx) = std::sync::mpsc::channel();
        let context = &context;
        let receipt = &receipt;
        let submit = scope.spawn(move || {
            let ClaimResult::New(owner) = claim(
                context,
                receipt.clone(),
                &fingerprint("first dispatch", false),
            )
            .unwrap() else {
                panic!("expected first claim");
            };
            visible_tx.send(()).unwrap();
            observed_rx.recv().unwrap();
            finish(owner, &ResultRecord::unknown(receipt.clone())).unwrap();
        });
        visible_rx.recv().unwrap();
        assert!(lookup(context, receipt).unwrap().is_some());
        let lease = try_lease(context, receipt).unwrap();
        let excluded = lease.is_none();
        drop(lease);
        observed_tx.send(()).unwrap();
        submit.join().unwrap();
        assert!(
            excluded,
            "a visible first claim must already exclude settlement"
        );
        assert!(try_lease(context, receipt).unwrap().is_some());
    });
}

#[test]
fn unfinished_and_partial_claims_are_unknown_and_consumed() {
    let (_temp, context, receipt) = fixture();
    let fingerprint = fingerprint("private prompt canary", true);
    let ClaimResult::New(_owner) = claim(&context, receipt.clone(), &fingerprint).unwrap() else {
        panic!("not new")
    };
    let result = lookup(&context, &receipt).unwrap().unwrap();
    assert_eq!(result.receipt.outcome, Outcome::Unknown);
    assert!(matches!(
        claim(&context, receipt.clone(), &fingerprint).unwrap(),
        ClaimResult::Existing(_)
    ));
    let claim_path = path(&context, &receipt);
    fs::write(&claim_path, b"{").unwrap();
    assert!(matches!(
        claim(&context, receipt.clone(), &fingerprint).unwrap(),
        ClaimResult::Existing(_)
    ));
    assert_eq!(
        lookup(&context, &receipt).unwrap().unwrap().receipt.outcome,
        Outcome::Unknown
    );
    assert!(
        !fs::read_to_string(claim_path)
            .unwrap()
            .contains("private prompt canary")
    );
}

#[test]
fn results_are_private_durable_scoped_and_contain_no_prompt_text() {
    let (_temp, context, receipt) = fixture();
    let fingerprint = fingerprint("prompt-text-canary", false);
    let ClaimResult::New(owner) = claim(&context, receipt.clone(), &fingerprint).unwrap() else {
        panic!("not new")
    };
    let mut submitted = receipt.clone();
    submitted.outcome = Outcome::Submitted;
    submitted.code = None;
    submitted.confirmation_diagnostic = None;
    finish(
        owner,
        &ResultRecord {
            receipt: submitted.clone(),
            status: 200,
            queued: true,
            history_turn_id: Some("native-turn-one".into()),
            history_session_id: Some("binding-thread".into()),
            native_confirmation: None,
            agy_baseline: None,
        },
    )
    .unwrap();
    assert_eq!(
        lookup(&context, &receipt).unwrap().unwrap().receipt,
        submitted
    );
    assert_eq!(
        history_bindings(context.state_dir.as_path())
            .get("codex:binding-thread")
            .and_then(|turns| turns.get("native-turn-one")),
        Some(&crate::provider_history::PromptRequestBinding {
            request_id: "attempt-one".into(),
            session_id: "receipt-session".into(),
            session_incarnation: "launch-one".into(),
        })
    );
    let mut other = receipt.clone();
    other.session_incarnation = "launch-two".into();
    assert!(lookup(&context, &other).unwrap().is_none());
    let other_fingerprint = super::fingerprint("second incarnation prompt", false);
    let ClaimResult::New(owner) = claim(&context, other.clone(), &other_fingerprint).unwrap()
    else {
        panic!("new incarnation must get a separate receipt key")
    };
    let mut second_incarnation = other;
    second_incarnation.outcome = Outcome::Submitted;
    second_incarnation.code = None;
    second_incarnation.confirmation_diagnostic = None;
    finish(
        owner,
        &ResultRecord {
            receipt: second_incarnation,
            status: 200,
            queued: false,
            history_turn_id: Some("native-turn-two".into()),
            history_session_id: Some("binding-thread".into()),
            native_confirmation: None,
            agy_baseline: None,
        },
    )
    .unwrap();
    assert_eq!(
        history_bindings(context.state_dir.as_path())
            .get("codex:binding-thread")
            .and_then(|turns| turns.get("native-turn-two"))
            .map(|binding| binding.session_incarnation.as_str()),
        Some("launch-two")
    );
    other = receipt.clone();
    other.request_id = "attempt-two".into();
    assert!(lookup(&context, &other).unwrap().is_none());
    for entry in fs::read_dir(session_dir(&context, &receipt.session_id)).unwrap() {
        let entry = entry.unwrap();
        assert_eq!(
            entry.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            !fs::read_to_string(entry.path())
                .unwrap()
                .contains("prompt-text-canary")
        );
    }
}

#[test]
fn changed_text_or_idle_policy_cannot_reuse_a_consumed_key() {
    let (_temp, context, receipt) = fixture();
    claim(&context, receipt.clone(), &fingerprint("first", true)).unwrap();
    for fingerprint in [fingerprint("second", true), fingerprint("first", false)] {
        let error = match claim(&context, receipt.clone(), &fingerprint) {
            Err(error) => error,
            Ok(_) => panic!("changed payload admitted"),
        };
        assert_eq!(error.code(), "request-id-conflict");
    }
}

#[test]
fn missing_or_corrupt_result_never_reopens_a_claim() {
    let (_temp, context, receipt) = fixture();
    claim(&context, receipt.clone(), &fingerprint("first", false)).unwrap();
    fs::write(
        path(&context, &receipt).with_extension("result"),
        b"invalid",
    )
    .unwrap();
    assert_eq!(
        lookup(&context, &receipt).unwrap().unwrap().receipt.outcome,
        Outcome::Unknown
    );
}

#[tokio::test]
async fn post_paste_guard_failure_is_unknown_even_when_not_submitted() {
    let receipt = Receipt::unknown("session".into(), "launch".into(), "attempt".into());
    for (code, details) in [
        (
            "send-session-not-idle",
            serde_json::json!({"stage":"submit", "pasted":true,"submitted":false}),
        ),
        (
            "send-native-unconfirmed",
            serde_json::json!({"stage":"submit","pasted":false,"submitted":null,"dispatched":true}),
        ),
        (
            "busy",
            serde_json::json!({"pasted":true, "not_sent":true, "enter_presses":0}),
        ),
        (
            "agent-blocked",
            serde_json::json!({"pasted":true, "cleared":false, "remaining_input":"pasted_text"}),
        ),
        ("tmux-command-failed", serde_json::Value::Null),
    ] {
        let response = crate::serve::envelope_err(CliError::runtime(
            code,
            "delivery uncertain",
            Some(details),
        ));
        let result = super::super::classify(response, receipt.clone()).await;
        assert_eq!(result.receipt.outcome, Outcome::Unknown);
        assert_eq!(
            result.receipt.code.as_deref(),
            Some("structured-prompt-outcome-unknown")
        );
    }
}

#[tokio::test]
async fn cleanup_receipt_needs_zero_enter_and_an_empty_baseline() {
    use super::super::{classify, terminal};
    use serde_json::json;

    let mut failures = Vec::new();
    for not_sent in [false, true] {
        for enters in [None, Some(0), Some(1)] {
            for cleared in [false, true] {
                for remaining in ["empty", "pasted_text", "different_text", "unobservable"] {
                    let details = json!({"pasted":true, "not_sent":not_sent, "enter_presses":enters,
                        "cleared":cleared, "remaining_input":remaining});
                    let refused = not_sent && enters == Some(0) && cleared && remaining == "empty";
                    let (_tmp, context, receipt) = fixture();
                    let payload = fingerprint("private cleanup canary", true);
                    let ClaimResult::New(owner) =
                        claim(&context, receipt.clone(), &payload).unwrap()
                    else {
                        panic!("new claim")
                    };
                    let response = terminal::failure(CliError::runtime(
                        "send-composer-mismatch",
                        "mismatch",
                        Some(details.clone()),
                    ));
                    let result = classify(response, receipt.clone()).await;
                    finish(owner, &result).unwrap();
                    let stored =
                        fs::read_to_string(path(&context, &receipt).with_extension("result"))
                            .unwrap();
                    assert!(!stored.contains("private cleanup canary"));
                    let raw: ResultRecord = serde_json::from_str(&stored).unwrap();
                    let ClaimResult::Existing(replay) =
                        claim(&context, receipt.clone(), &payload).unwrap()
                    else {
                        panic!("consumed claim")
                    };
                    assert_eq!(raw.receipt, result.receipt);
                    assert_eq!(
                        json!(raw.receipt.composer_cleanup),
                        json!({"cleared": cleared, "remaining_input": remaining})
                    );
                    assert_eq!(replay.receipt, raw.receipt);
                    assert_eq!(
                        lookup(&context, &receipt).unwrap().unwrap().receipt,
                        raw.receipt
                    );
                    let (outcome, code) = if refused {
                        (Outcome::Refused, "send-composer-mismatch")
                    } else {
                        (Outcome::Unknown, "structured-prompt-outcome-unknown")
                    };
                    if raw.receipt.outcome != outcome
                        || raw.receipt.code.as_deref() != Some(code)
                        || raw.status != 409
                    {
                        failures.push(format!("{details} recorded as {:?}", raw.receipt.outcome));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn cleanup_receipt_store_rejects_a_contradictory_refusal() {
    let (_temp, context, mut receipt) = fixture();
    let payload = fingerprint("synthetic", true);
    let ClaimResult::New(owner) = claim(&context, receipt.clone(), &payload).unwrap() else {
        panic!("new claim")
    };
    receipt.outcome = Outcome::Refused;
    receipt.composer_cleanup = serde_json::from_value(
        serde_json::json!({"cleared":false, "remaining_input":"pasted_text"}),
    )
    .unwrap();
    let result = ResultRecord::unknown(receipt.clone());
    assert!(finish(owner, &result).is_err());
    assert!(!path(&context, &receipt).with_extension("result").exists());
    assert!(matches!(
        claim(&context, receipt, &payload).unwrap(),
        ClaimResult::Existing(_)
    ));
}

#[test]
fn a_recorded_ending_without_work_is_final() {
    use super::super::bridge::ProviderFailure;
    let (_root, context, receipt) = fixture();
    let ClaimResult::New(claim) =
        claim(&context, receipt.clone(), &fingerprint("text", true)).unwrap()
    else {
        panic!("new claim");
    };
    let failure = ProviderFailure::Quota { resets_at: None };
    let unknown = ResultRecord::unknown(receipt.clone());
    let sealed = publish_without_work(&context, &unknown, failure.clone()).unwrap();
    // The request that stopped waiting publishes last, and its plain unknown
    // does not erase the reason.
    let late = finish(claim, &unknown).unwrap();
    for result in [sealed, late, lookup(&context, &receipt).unwrap().unwrap()] {
        assert_eq!(
            result.receipt.outcome,
            crate::serve::prompt_receipts::Outcome::Unknown
        );
        assert_eq!(result.receipt.provider_failure, Some(failure.clone()));
        assert_eq!(result.status, 409);
    }
}

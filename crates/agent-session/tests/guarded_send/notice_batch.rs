//! Review regressions for `notice-batch`: guards on every path and an interrupted ledger write.
use super::*;
use pretty_assertions::assert_eq;

const LEDGER: &str = "state/sessions/guarded/notice-batch-ids.txt";

#[test]
fn batch_guard_refusals_submit_and_record_nothing() {
    for (draft, extra, code) in [
        ("human draft", vec![], "send-composer-not-empty"),
        (
            "",
            vec!["--expect-runtime", "wrong"],
            "send-identity-mismatch",
        ),
        (
            "",
            vec!["--expect-provider-session", "wrong"],
            "send-identity-mismatch",
        ),
    ] {
        let fixture = Fixture::new("codex");
        fs::write(fixture.root().join("start-turn-on-enter"), "").unwrap();
        fs::write(fixture.root().join("composer"), draft).unwrap();
        fixture.refused(&fixture.batch(&batch_items(), &extra), code);
        assert!(fixture.submissions().is_empty(), "{code}");
        assert!(!fixture.root().join(LEDGER).exists(), "{code}");
    }
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nils-cli#5059: macOS timing flake")]
fn an_all_recorded_resend_still_checks_the_expected_identity() {
    let fixture = Fixture::new("codex");
    fs::write(fixture.root().join("start-turn-on-enter"), "").unwrap();
    assert_eq!(fixture.batch(&batch_items(), &[]).code, 0);
    fixture.idle();
    for extra in [
        ["--expect-runtime", "wrong"],
        ["--expect-provider-session", "wrong"],
    ] {
        fixture.refused(
            &fixture.batch(&batch_items(), &extra),
            "send-identity-mismatch",
        );
    }
    // The matching identity settles the resend as before.
    let settled = fixture.batch(
        &batch_items(),
        &[
            "--expect-runtime",
            "runtime-one",
            "--expect-provider-session",
            "provider-one",
        ],
    );
    assert_eq!(settled.code, 0, "{}", settled.stdout_text());
    assert_eq!(
        settled.stdout_json()["data"]["items"][0]["state"],
        "already-recorded"
    );
    assert_eq!(fixture.submissions().len(), 1);
}

#[test]
fn a_resend_after_an_interrupted_ledger_write_settles() {
    let fixture = Fixture::new("codex");
    fs::write(fixture.root().join("start-turn-on-enter"), "").unwrap();
    let key = ["--idempotency-key", "batch-interrupted"];
    assert_eq!(fixture.batch(&batch_items(), &key).code, 0);
    // The batch was delivered, but the process stopped before it recorded the ids.
    fs::remove_file(fixture.root().join(LEDGER)).unwrap();
    fixture.idle();
    let again = fixture.batch(&batch_items(), &key);
    assert_eq!(again.code, 0, "{}", again.stdout_text());
    let value = again.stdout_json();
    assert_eq!(value["data"]["submission"]["outcome"], "submitted");
    assert_eq!(
        value["data"]["items"],
        json!([
            {"id": "B-1", "state": "already-recorded"},
            {"id": "B-2", "state": "already-recorded"},
            {"id": "B-3", "state": "already-recorded"}
        ])
    );
    assert_eq!(fixture.submissions().len(), 1);
    // The settled ids are recorded again, so a new key skips them too.
    assert_eq!(
        fs::read_to_string(fixture.root().join(LEDGER)).unwrap(),
        "B-1\nB-2\nB-3\n"
    );
    // The same key with different items is still refused.
    let other = json!([{"id": "B-9", "kind": "schedule.tick", "source": "scheduler", "body": "other", "created_at": 1}]);
    fixture.refused(&fixture.batch(&other, &key), "send-idempotency-key-used");
    assert_eq!(fixture.submissions().len(), 1);
}

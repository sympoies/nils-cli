use super::*;
use pretty_assertions::assert_eq;

pub(super) fn assert_pending(stub: &StubEnv) {
    let out = inspect_handoff(stub);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = parse_envelope(&out.stdout);
    assert_eq!(data["data"]["status"], "awaiting-designated-review");
    assert!(data["data"].get("approval").is_none());
}

/// sympoies/nils-cli#5274: `inspect` reports the creation time of the comment
/// holding the record named by `handoff_digest`, not the tip's time. The ledger
/// holds an assignment followed by a later observation, so the tip is the
/// observation comment while the handoff identity is still the assignment.
#[test]
fn inspect_reports_the_assignment_comment_time_not_the_tip_time() {
    let seeded = records(handoff(None), Some(HEAD));
    let stub = fixture(HEAD, &seeded, vec![]);
    let out = inspect_handoff(&stub);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_ne!(data["handoff_digest"], data["state_tip_digest"]);
    assert_eq!(data["handoff_digest"], seeded[0].record_digest);
    assert_eq!(
        data["state_tip_digest"],
        seeded.last().unwrap().record_digest
    );
    // The assignment comment carries 12:00:00Z; the tip observation carries
    // 12:00:03Z, so the tip time can never satisfy this assertion.
    assert_eq!(data["handoff_created_at"], json!("2026-07-20T12:00:00Z"));
}

/// sympoies/nils-cli#5274: without a handoff record the time is `null`, never
/// the current time or the tip time.
#[test]
fn inspect_reports_null_created_at_without_a_handoff_record() {
    let stub = fixture(HEAD, &[], vec![]);
    let out = inspect_handoff(&stub);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["status"], "unassigned");
    assert_eq!(data["handoff_digest"], Value::Null);
    assert_eq!(data.get("handoff_created_at"), Some(&Value::Null));
}

/// sympoies/nils-cli#5274: the latest handoff record can be a surrender, so
/// the time is the surrender record's comment time, not the assignment's.
/// Other operations keep omitting the field.
#[test]
fn inspect_reports_the_surrender_record_comment_time() {
    let seeded = records(handoff(None), Some(HEAD));
    let tip = seeded.last().unwrap().record_digest.clone();
    let stub = writable_ledger(fixture(HEAD, &seeded, vec![]), &seeded)
        .env("AGENT_SESSION_ID", "reviewer-session");
    let surrendered = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "review-handoff",
            "surrender",
            "7",
            "--expected-head",
            HEAD,
            "--expected-state",
            &tip,
        ],
    );
    assert_eq!(
        surrendered.code, 0,
        "{} {}",
        surrendered.stdout, surrendered.stderr
    );
    let surrender_data = &parse_envelope(&surrendered.stdout)["data"];
    assert_eq!(surrender_data["status"], "surrendered");
    let surrender_digest = surrender_data["handoff_digest"]
        .as_str()
        .expect("surrender records a handoff digest")
        .to_string();
    // The field is inspect-only; surrender output stays unchanged.
    assert!(surrender_data.get("handoff_created_at").is_none());

    let out = inspect_handoff(&stub);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["handoff"]["surrendered"], true);
    assert_eq!(data["handoff_digest"], surrender_digest);
    // Seeded comments carry 12:00:00Z; the appended surrender comment carries
    // 12:00:03Z, so only the surrender record's time can satisfy this.
    assert_eq!(data["handoff_created_at"], json!("2026-07-20T12:00:03Z"));
}

#[test]
fn approved_exact_head_empty_findings_agree_between_inspect_and_check() {
    let mut owner = handoff(None);
    owner.approval_policy = forge_cli::cli::ApprovalPolicy::FinalApproval;
    let seeded = records(owner, Some(HEAD));
    let mut report = review(HEAD, "pass");
    report["state"] = json!("APPROVED");
    let stub = fixture(HEAD, &seeded, vec![report]);

    let checked = check(&stub, HEAD);
    assert_eq!(checked.code, 0, "{} {}", checked.stdout, checked.stderr);
    let checked = parse_envelope(&checked.stdout);
    assert_eq!(checked["data"]["status"], "reviewed");
    assert_eq!(checked["data"]["approval"]["state"], "finally-approved");

    let inspected = inspect_handoff(&stub);
    assert_eq!(
        inspected.code, 0,
        "{} {}",
        inspected.stdout, inspected.stderr
    );
    let inspected = parse_envelope(&inspected.stdout);
    assert_eq!(inspected["data"]["status"], checked["data"]["status"]);
    assert_eq!(inspected["data"]["approval"], checked["data"]["approval"]);
    assert_eq!(inspected["data"]["handoff"], checked["data"]["handoff"]);
    assert_eq!(inspected["data"]["head_sha"], HEAD);
    assert_eq!(
        inspected["data"]["state_tip_digest"],
        seeded.last().unwrap().record_digest
    );
    let calls = fs::read_to_string(stub.tempdir.path().join("calls.log")).unwrap();
    assert!(!calls.contains("--method POST"));
}

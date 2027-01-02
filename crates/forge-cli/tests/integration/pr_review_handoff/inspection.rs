use super::*;
use pretty_assertions::assert_eq;

#[path = "inspection/conditional.rs"]
mod conditional;

pub(super) fn assert_counts(envelope: &Value, calls: &str) {
    let rest = calls
        .lines()
        .filter(|line| line.starts_with("api ") && !line.starts_with("api graphql"))
        .count();
    let graphql = calls
        .lines()
        .filter(|line| line.starts_with("api graphql") || line.starts_with("pr view"))
        .count();
    assert_eq!(rest + graphql, calls.lines().count());

    std::assert_eq!(
        envelope["provider_calls"],
        json!({"rest":rest,"graphql":graphql,"not_modified":0})
    );
}

pub(super) fn without_counts(stub: &StubEnv, stdout: &str) -> String {
    let envelope = parse_envelope(stdout);
    let calls = fs::read_to_string(stub.tempdir.path().join("calls.log")).unwrap();
    assert_counts(&envelope, &calls);
    let suffix = format!(",\"provider_calls\":{}}}\n", envelope["provider_calls"]);
    stdout.strip_suffix(&suffix).unwrap().to_owned()
}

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

    let out = ownership(&stub);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["status"], "surrendered");
    assert_eq!(data["handoff"]["surrendered"], true);
    assert_eq!(data["approval_evaluated"], false);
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

pub(super) fn ownership(stub: &StubEnv) -> super::super::support::CmdOutput {
    run_forge_cli(
        stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "review-handoff",
            "inspect",
            "7",
            "--ownership-only",
        ],
    )
}

#[test]
fn ownership_only_skips_approval_reads_on_an_approved_pr() {
    let owner = handoff(None);
    let seeded = records(owner.clone(), Some(HEAD));
    let mut report = review(HEAD, "pass");
    report["state"] = json!("APPROVED");
    let stub = fixture(HEAD, &seeded, vec![report]);
    let log = stub.tempdir.path().join("calls.log");

    let full = inspect_handoff(&stub);
    assert_eq!(full.code, 0, "{} {}", full.stdout, full.stderr);
    let full = parse_envelope(&full.stdout);
    assert_eq!(full["data"]["status"], "reviewed");
    assert_eq!(full["data"]["approval"]["state"], "finally-approved");
    assert!(full["data"].get("approval_evaluated").is_none());
    let calls = fs::read_to_string(&log).unwrap();
    assert_eq!(calls.lines().count(), 8);
    assert_counts(&full, &calls);
    assert_eq!(calls.matches("reviews(first:").count(), 1);
    assert_eq!(calls.matches("pulls/7/reviews/1").count(), 1);

    fs::write(&log, "").unwrap();
    let out = ownership(&stub);
    std::assert_eq!(
        out.code,
        0,
        "ownership inspection must succeed: {} {}",
        out.stdout,
        out.stderr
    );
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["number"], 7);
    assert_eq!(data["head_sha"], HEAD);
    assert_eq!(data["handoff"], json!(owner));
    assert_eq!(data["status"], "assigned");
    assert_eq!(data["approval_evaluated"], false);
    assert!(data.get("approval").is_none());
    let calls = fs::read_to_string(log).unwrap();
    assert_eq!(calls.lines().count(), 3);
    assert_counts(&parse_envelope(&out.stdout), &calls);
    assert_eq!(calls.matches("comments(first:").count(), 1);
    assert_eq!(calls.matches("reviews(first:").count(), 0);
    assert_eq!(calls.matches("pulls/7/reviews").count(), 0);
    assert_eq!(calls.matches("author:").count(), 0);
    assert!(!calls.contains("--method POST"));
}

#[test]
fn ownership_only_reports_the_persisted_owner_across_head_and_reviewer_changes() {
    let owner = handoff(None);
    let seeded = records(owner.clone(), None);
    let pending = fixture(HEAD, &seeded, vec![]);
    let out = ownership(&pending);
    assert_eq!(out.code, 0, "{}", out.stdout);
    assert_eq!(parse_envelope(&out.stdout)["data"]["status"], "assigned");
    assert_refusal(&check(&pending, HEAD), 65, "awaiting_designated_review");

    let other = pending.env("AGENT_REVIEWER_SESSION", "another-reviewer");
    assert_refusal(&inspect_handoff(&other), 65, "review_assignment_conflict");
    for (stub, head) in [(other, HEAD), (fixture(OLD, &seeded, vec![]), OLD)] {
        let out = ownership(&stub);
        assert_eq!(out.code, 0, "{}", out.stdout);
        let data = &parse_envelope(&out.stdout)["data"];
        assert_eq!(data["head_sha"], head);
        assert_eq!(data["handoff"], json!(owner));
        assert_eq!(data["status"], "assigned");
        assert_eq!(data["approval_evaluated"], false);
    }
}

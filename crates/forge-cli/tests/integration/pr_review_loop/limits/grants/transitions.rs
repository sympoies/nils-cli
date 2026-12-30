use super::*;
use forge_cli::ops::review_state::{
    ReviewStatePayload, ReviewStateRecord, sha256_digest,
    tier::{ExemptionReason, ReviewExemption},
};
use pretty_assertions::{assert_eq, assert_ne};

#[test]
fn signed_high_replacement_during_rollback_survives_restoration() {
    let (stub, _, head) = replacement(None);
    let config = ENABLED.replace("role:lead", "login:lead");
    provider(&stub, head, Some(MEDIUM), Some(&config));
    let data = inspect(&stub);
    let before = ledger(&stub);
    let denied = extend_at(&stub, &data, "lead", head);
    assert_eq!(denied["error"]["code"], "review_tier_approval_required");
    assert_eq!(ledger(&stub), before);
    assert_eq!(data["tier"]["effective"], "high");
    assert_eq!(data["required_approver"], "maintainer");
    assert_eq!(extend_at(&stub, &data, "maintainer", head)["ok"], true);
}

fn live_raise(accept: bool) {
    let (stub, data) = stopped(MEDIUM);
    let config = ENABLED.replace("role:lead", "login:lead");
    provider(&stub, REPAIR, Some(HIGH), Some(&config));
    let before = ledger(&stub);
    let grant = |actor: &str| {
        if !accept {
            return extend(&stub, &data, actor);
        }
        let (input, marker) = acceptance_proposal(&data);
        approve(&stub, &marker, actor);
        let out = submit(
            &stub,
            REPAIR,
            &input.to_string(),
            &[
                "--expected-state",
                data["state_tip_digest"].as_str().unwrap(),
            ],
        );
        parse_envelope(&out.stdout)
    };
    assert_eq!(
        grant("lead")["error"]["code"],
        "review_tier_approval_required"
    );
    assert_eq!(ledger(&stub), before);
    assert_eq!(inspect(&stub)["required_approver"], "maintainer");
    let approved = grant("maintainer");
    assert_eq!(approved["ok"], true, "{approved}");
    let current = inspect(&stub);
    let receipt = if accept {
        &current["accepted_risks"][0]
    } else {
        &current["state"]["extensions"][0]
    };
    assert_eq!(receipt["grant"]["tier"], "high");
}

#[test]
fn extension_checks_current_classification() {
    live_raise(false);
}
#[test]
fn acceptance_checks_current_classification() {
    live_raise(true);
}

fn first_after_exemption(policy: &str, limit: u32, role: &str) {
    let stub = StubEnv::new().gh_stub("");
    provider(&stub, HEAD, Some("generated = ['docs/**']"), None);
    assert_eq!(submit(&stub, HEAD, "[]", &[]).code, 0);
    let mut row = read_records(&stub).remove(0);
    let tier = row.tier.as_mut().unwrap();
    tier.reason = "verified_no_review".into();
    tier.exemption = Some(ReviewExemption {
        owner_digest: sha256_digest(b"forge-bot"),
        reason: ExemptionReason::ReproducedOutput,
    });
    row.record_digest = row.compute_digest().unwrap();
    let original = format!("{}\n", json!(row.marker().unwrap()));
    fs::write(stub.tempdir.path().join("ledger.jsonl"), &original).unwrap();
    provider(&stub, REPAIR, Some(policy), Some(ENABLED));
    let out = submit(&stub, REPAIR, BLOCKER, &["--auto-state"]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let data = inspect(&stub);
    assert_eq!(data["state"]["budget"]["max_repair_rounds"], limit);
    assert_eq!(data["state"]["round"], 0);
    assert_eq!(data["required_approver"], role);
    assert_eq!(data["tier"]["review_loop"], true);
    assert!(ledger(&stub).starts_with(&original));
}

#[test]
fn medium_review_after_exemption_starts_at_one() {
    first_after_exemption(MEDIUM, 1, "lead");
}
#[test]
fn high_review_after_exemption_requires_maintainer() {
    first_after_exemption(HIGH, 2, "maintainer");
}

fn reassigned(actor: &str, generation: &str) -> (StubEnv, Value, Value) {
    reassigned_through(actor, generation, &["successor"])
}

fn reassigned_through(
    actor: &str,
    generation: &str,
    successors: &[&str],
) -> (StubEnv, Value, Value) {
    let (stub, stopped) = assigned_stop();
    append_assignments(&stub, successors);
    let stub = as_actor(stub, actor).env("AGENT_REVIEW_ASSIGNMENT_GENERATION", generation);
    let current = inspect(&stub);
    (stub, stopped, current)
}

fn append_assignments(stub: &StubEnv, successors: &[&str]) {
    let mut records = read_records(stub);
    let ReviewStatePayload::ReviewHandoff { mut handoff } = records
        .iter()
        .rev()
        .find(|r| matches!(r.payload, ReviewStatePayload::ReviewHandoff { .. }))
        .unwrap()
        .payload
        .clone()
    else {
        unreachable!()
    };
    for successor in successors {
        for surrender in [true, false] {
            handoff.surrendered = surrender;
            if !surrender {
                handoff.assignment_generation += 1;
                handoff.assigned_head = REPAIR.into();
                handoff.reviewer_digest = sha256_digest(successor.as_bytes());
                handoff.review_author = format!("reviewer-{}", handoff.assignment_generation);
            }
            records.push(
                ReviewStateRecord::new(
                    "acme/widgets",
                    7,
                    REPAIR,
                    records.len() as u64,
                    Some(records.last().unwrap().record_digest.clone()),
                    ReviewStatePayload::ReviewHandoff {
                        handoff: handoff.clone(),
                    },
                )
                .unwrap(),
            );
        }
    }
    let rows = records
        .iter()
        .map(|r| format!("{}\n", json!(r.marker().unwrap())))
        .collect::<String>();
    fs::write(stub.tempdir.path().join("ledger.jsonl"), rows).unwrap();
}

#[test]
fn independent_lead_extends_at_new_assignment_tip() {
    let (stub, stopped, current) = reassigned("lead-session", "2");
    let out = extend(&stub, &current, "member");
    assert_eq!(out["ok"], true, "{out}");
    assert_ne!(
        current["state"]["hard_stop"]["proposal_digest"],
        stopped["state"]["hard_stop"]["proposal_digest"]
    );
    assert_eq!(
        read_records(&stub).last().unwrap().assignment_generation,
        Some(2)
    );
    assert_eq!(inspect(&stub)["state"]["budget"]["max_repair_rounds"], 2);
}

fn accept(stub: &StubEnv, stopped: &Value, current: &Value, approval: &Value) -> Value {
    let (input, _) = acceptance_proposal(stopped);
    let (_, marker) = acceptance_proposal(approval);
    approve(stub, &marker, "member");
    let out = submit(
        stub,
        REPAIR,
        &input.to_string(),
        &[
            "--expected-state",
            current["state_tip_digest"].as_str().unwrap(),
        ],
    );
    parse_envelope(&out.stdout)
}

#[test]
fn independent_lead_acceptance_is_not_successor_review() {
    let (stub, stopped, current) = reassigned("lead-session", "2");
    let out = accept(&stub, &stopped, &current, &current);
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(
        read_records(&stub).last().unwrap().assignment_generation,
        Some(2)
    );
    let stub = stub.env("AGENT_SESSION_ID", "successor");
    let (input, _) = acceptance_proposal(&stopped);
    let before = read_records(&stub).len();
    let out = submit(
        &stub,
        REPAIR,
        &input["findings"].to_string(),
        &["--auto-state"],
    );
    assert_eq!(out.code, 0, "{}", out.stdout);
    assert_eq!(read_records(&stub).len(), before + 1);
}

#[test]
fn previous_proposal_cannot_follow_reassignment() {
    let (stub, stopped, current) = reassigned("lead-session", "2");
    let before = ledger(&stub);
    let mut old = stopped.clone();
    old["state_tip_digest"] = current["state_tip_digest"].clone();
    assert_eq!(
        extend(&stub, &old, "member")["error"]["code"],
        "review_extension_invalid"
    );
    assert_eq!(
        accept(&stub, &stopped, &current, &stopped)["error"]["code"],
        "review_acceptance_approval_invalid"
    );
    assert_eq!(ledger(&stub), before);
}

#[test]
fn reassigned_stop_requires_current_generation() {
    let (stub, stopped, current) = reassigned("lead-session", "1");
    let before = ledger(&stub);
    for out in [
        extend(&stub, &current, "member"),
        accept(&stub, &stopped, &current, &current),
    ] {
        assert_eq!(
            out["error"]["code"], "review_assignment_generation_conflict",
            "{out}"
        );
    }
    assert_eq!(ledger(&stub), before);
}

#[test]
fn neither_reviewer_may_approve_the_inherited_stop() {
    for actor in ["review-session", "successor"] {
        let (stub, stopped, current) = reassigned(actor, "2");
        let before = ledger(&stub);
        assert_eq!(extend(&stub, &current, "member")["ok"], false);
        assert_eq!(accept(&stub, &stopped, &current, &current)["ok"], false);
        assert_eq!(ledger(&stub), before);
    }
}

#[test]
fn reassigned_approval_cannot_be_used_on_a_different_head() {
    let (stub, stopped, current) = reassigned("lead-session", "2");
    let before = ledger(&stub);
    provider(&stub, HEAD, Some(MEDIUM), Some(ENABLED));
    assert_eq!(extend_at(&stub, &current, "member", HEAD)["ok"], false);
    assert_eq!(accept(&stub, &stopped, &current, &current)["ok"], false);
    assert_eq!(ledger(&stub), before);
}

#[test]
fn extension_by_an_approver_does_not_release_the_previous_reviewer() {
    let (stub, _, current) = reassigned("lead-session", "2");
    assert_eq!(extend(&stub, &current, "member")["ok"], true);
    let extended = inspect(&stub);
    let (mut input, marker) = acceptance_proposal(&extended);
    input["acceptance"]["approval_comment"] = 22.into();
    approve_id(&stub, &marker, "member", "22");
    let before = ledger(&stub);
    let stub = as_actor(stub, "review-session");
    let out = submit(
        &stub,
        REPAIR,
        &input.to_string(),
        &[
            "--expected-state",
            extended["state_tip_digest"].as_str().unwrap(),
        ],
    );
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_writer_conflict",
        "{}",
        out.stdout
    );
    assert_eq!(ledger(&stub), before);
}

#[test]
fn successor_stop_and_inspect_offer_the_same_new_proposal() {
    let (stub, _, current) = reassigned("successor", "2");
    let before = ledger(&stub);
    let out = submit(&stub, REPAIR, BLOCKER, &["--auto-state"]);
    let error = &parse_envelope(&out.stdout)["error"];
    assert_eq!(error["code"], "review_round_limit_exceeded");
    assert!(
        error.to_string().contains(
            current["state"]["hard_stop"]["proposal_digest"]
                .as_str()
                .unwrap()
        ),
        "{error}"
    );
    assert_eq!(ledger(&stub), before);
}

fn twice_reassigned(actor: &str) -> (StubEnv, Value, Value) {
    reassigned_through(actor, "3", &["interim", "successor"])
}

#[test]
fn unobserved_handoff_cannot_let_stop_author_extend() {
    let (stub, _, current) = twice_reassigned("review-session");
    let before = ledger(&stub);
    assert_eq!(
        extend(&stub, &current, "member")["error"]["code"],
        "review_writer_conflict"
    );
    assert_eq!(ledger(&stub), before);
}

#[test]
fn unobserved_handoff_cannot_let_stop_author_accept() {
    let (stub, stopped, current) = twice_reassigned("review-session");
    let before = ledger(&stub);
    assert_eq!(
        accept(&stub, &stopped, &current, &current)["error"]["code"],
        "review_writer_conflict"
    );
    assert_eq!(ledger(&stub), before);
}

#[test]
fn unobserved_handoff_preserves_independence_on_write_and_replay() {
    use forge_cli::ops::review_state::parse_chain;
    for actor in ["interim", "successor"] {
        let (stub, stopped, current) = twice_reassigned(actor);
        let before = ledger(&stub);
        assert_eq!(extend(&stub, &current, "member")["ok"], false);
        assert_eq!(accept(&stub, &stopped, &current, &current)["ok"], false);
        assert_eq!(ledger(&stub), before);
    }

    let (stub, stopped, current) = twice_reassigned("lead-session");
    assert_eq!(accept(&stub, &stopped, &current, &current)["ok"], true);
    let mut records = read_records(&stub);
    let last = records.last_mut().unwrap();
    assert_eq!(last.assignment_generation, Some(3));
    let ReviewStatePayload::ReviewLoopAcceptance { acceptance, .. } = &mut last.payload else {
        unreachable!()
    };
    acceptance.grant.as_mut().unwrap().approver_digest = sha256_digest(b"review-session");
    last.record_digest = last.compute_digest().unwrap();
    let markers = records
        .iter()
        .map(|r| r.marker().unwrap())
        .collect::<Vec<_>>();
    let result = parse_chain(markers.iter().map(String::as_str), "acme/widgets", 7);
    assert_eq!(
        result
            .err()
            .map(|error| error.kind().to_string())
            .as_deref(),
        Some("review_state_conflict")
    );
}

#[path = "history.rs"]
mod history;

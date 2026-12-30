use super::*;
use forge_cli::ops::review_state::parse_chain;
use pretty_assertions::assert_eq;

fn accept_at(stub: &StubEnv, stopped: &Value, current: &Value, login: &str, id: &str) -> Value {
    let (mut input, _) = acceptance_proposal(stopped);
    let (_, marker) = acceptance_proposal(current);
    input["acceptance"]["approval_comment"] = id.parse::<u64>().unwrap().into();
    approve_id(stub, &marker, login, id);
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

fn login_extension() -> StubEnv {
    let (stub, _, current) = twice_reassigned("successor");
    let out = extend(&stub, &current, "maintainer");
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(
        inspect(&stub)["state"]["extensions"][0]["grant"]["selector"],
        "login:maintainer"
    );
    stub
}

fn refused(stub: &StubEnv, before: String, out: Value) {
    assert_eq!(out["ok"], false);
    assert_eq!(ledger(stub), before);
    let message = out["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("assigned reviewer cannot approve on this PR"),
        "{message}"
    );
    assert!(
        message.contains("another approver or the maintainer"),
        "{message}"
    );
}

#[test]
fn stop_author_cannot_accept_after_login_extension() {
    let stub = as_actor(login_extension(), "review-session");
    let tip = inspect(&stub);
    refused(
        &stub,
        ledger(&stub),
        accept_at(&stub, &tip, &tip, "member", "22"),
    );
}

#[test]
fn stop_author_cannot_extend_next_stop_after_login_extension() {
    let stub = login_extension();
    let resumed = submit(&stub, REPAIR, BLOCKER, &["--auto-state"]);
    assert_eq!(resumed.code, 0, "{}", resumed.stdout);
    let next = "6666666666666666666666666666666666666666";
    provider(&stub, next, Some(MEDIUM), Some(ENABLED));
    let stop = submit(&stub, next, BLOCKER, &["--auto-state"]);
    assert_eq!(
        parse_envelope(&stop.stdout)["error"]["code"],
        "review_round_limit_exceeded"
    );
    let tip = inspect(&stub);
    let stub = as_actor(stub, "review-session");
    refused(
        &stub,
        ledger(&stub),
        extend_id(&stub, &tip, "member", next, "22"),
    );
    let stub = as_lead(stub);
    assert_eq!(extend_id(&stub, &tip, "member", next, "22")["ok"], true);
    reject_replay(&stub, "role:lead", "review-session");
}

#[test]
fn silent_reviewer_cannot_approve_after_two_more_handoffs() {
    let (stub, _, tip) = reassigned_through("interim", "4", &["interim", "next", "successor"]);
    refused(&stub, ledger(&stub), extend(&stub, &tip, "member"));
}

#[test]
fn earlier_review_author_cannot_approve_by_login() {
    let (stub, stopped, tip) = twice_reassigned("successor");
    provider(
        &stub,
        REPAIR,
        Some(MEDIUM),
        Some(&ENABLED.replace("role:lead", "login:REVIEWER-2")),
    );
    refused(
        &stub,
        ledger(&stub),
        accept_at(&stub, &stopped, &tip, "Reviewer-2", "21"),
    );
}

fn publish(stub: &StubEnv) -> Value {
    let script = fs::read_to_string(stub.tempdir.path().join("gh")).unwrap();
    let pending = json!({"data":{"repository":{"pullRequest":{"headRefOid":REPAIR,
        "reviews":{"nodes":[],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}}});
    stub.write_stub("gh", &script.replacen("case \"$*\" in", &format!(r#"case "$*" in
  *'states: [PENDING]'*) echo '{pending}'; exit 0 ;;
  "api repos/acme/widgets/pulls/7/reviews "*) echo 'https://github.com/acme/widgets/pull/7#pullrequestreview-1'; exit 0 ;;"#), 1));
    let out = run(
        stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "review",
            "7",
            "--decision",
            "comments-only",
            "--submit-review",
            "--expected-head",
            REPAIR,
            "--comment",
            "review evidence",
            "--lens",
            "testing",
        ],
    );
    parse_envelope(&out.stdout)
}

#[test]
fn successor_cannot_publish_after_login_extension_without_observing() {
    let stub = login_extension();
    let before = ledger(&stub);
    let out = publish(&stub);
    assert_eq!(out["error"]["code"], "awaiting_designated_review", "{out}");
    assert!(
        !fs::read_to_string(stub.tempdir.path().join("gh-args.log"))
            .unwrap()
            .contains("pulls/7/reviews ")
    );
    assert_eq!(ledger(&stub), before);
    assert_eq!(submit(&stub, REPAIR, BLOCKER, &["--auto-state"]).code, 0);
    let out = publish(&stub);
    assert_eq!(out["ok"], true, "{out}");
}

#[test]
fn successor_must_observe_after_login_acceptance() {
    let (stub, stopped, tip) = twice_reassigned("successor");
    assert_eq!(
        accept_at(&stub, &stopped, &tip, "maintainer", "21")["ok"],
        true
    );
    assert_eq!(
        publish(&stub)["error"]["code"],
        "awaiting_designated_review"
    );
    let before = read_records(&stub).len();
    let (input, _) = acceptance_proposal(&stopped);
    let out = submit(
        &stub,
        REPAIR,
        &input["findings"].to_string(),
        &["--auto-state"],
    );
    assert_eq!(out.code, 0, "{}", out.stdout);
    assert_eq!(read_records(&stub).len(), before + 1);
    assert_eq!(publish(&stub)["ok"], true);
}

#[test]
fn a_later_assignment_does_not_invalidate_a_grant() {
    let (stub, _, tip) = twice_reassigned("lead-session");
    assert_eq!(extend(&stub, &tip, "member")["ok"], true);
    append_assignments(&stub, &["lead-session"]);
    let stub = stub.env("AGENT_REVIEW_ASSIGNMENT_GENERATION", "4");
    let out = submit(&stub, REPAIR, BLOCKER, &["--auto-state"]);
    assert_eq!(out.code, 0, "{}", out.stdout);
}

#[test]
fn assignment_positions_by_action_and_selector() {
    for (session, login, independent) in [
        ("review-session", "Reviewer", false),
        ("interim", "Reviewer-2", false),
        ("successor", "Reviewer-3", false),
        ("lead-session", "Independent", true),
    ] {
        for selector in [
            "role:lead".into(),
            sha256_digest(session.as_bytes()),
            format!("login:{login}"),
        ] {
            for accepting in [true, false] {
                let writer = if selector.starts_with("login:") {
                    "successor"
                } else {
                    session
                };
                let (stub, stopped, tip) = twice_reassigned(writer);
                provider(
                    &stub,
                    REPAIR,
                    Some(MEDIUM),
                    Some(&ENABLED.replace("role:lead", &selector)),
                );
                let before = ledger(&stub);
                let out = if accepting {
                    accept_at(&stub, &stopped, &tip, login, "21")
                } else {
                    extend(&stub, &tip, login)
                };
                assert_eq!(
                    out["ok"], independent,
                    "{session} {selector} {accepting}: {out}"
                );
                if independent {
                    let data = inspect(&stub);
                    let receipt = if accepting {
                        &data["accepted_risks"][0]
                    } else {
                        &data["state"]["extensions"][0]
                    };
                    assert_eq!(receipt["grant"]["selector"], selector);
                } else {
                    refused(&stub, before, out);
                }
            }
        }
    }
}

fn reject_replay(stub: &StubEnv, selector: &str, actor: &str) {
    let mut records = read_records(stub);
    let last = records.last_mut().unwrap();
    let grant = match &mut last.payload {
        ReviewStatePayload::ReviewLoopAcceptance { acceptance, .. } => acceptance.grant.as_mut(),
        ReviewStatePayload::ReviewLoop { state } => {
            state.extensions.last_mut().unwrap().grant.as_mut()
        }
        _ => unreachable!(),
    }
    .unwrap();
    grant.selector = Some(selector.into());
    grant.approver_digest = sha256_digest(actor.as_bytes());
    last.record_digest = last.compute_digest().unwrap();
    let markers = records
        .iter()
        .map(|r| r.marker().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        parse_chain(markers.iter().map(String::as_str), "acme/widgets", 7)
            .err()
            .map(|e| e.kind().to_string())
            .as_deref(),
        Some("review_state_conflict")
    );
}

#[test]
fn replay_rejects_stop_author_after_login_extension() {
    let stub = as_lead(login_extension());
    let tip = inspect(&stub);
    assert_eq!(accept_at(&stub, &tip, &tip, "member", "22")["ok"], true);
    reject_replay(&stub, "role:lead", "review-session");
}

#[test]
fn replay_rejects_silent_assignee_and_earlier_login() {
    let (stub, _, tip) = reassigned_through("lead-session", "4", &["interim", "next", "successor"]);
    assert_eq!(extend(&stub, &tip, "member")["ok"], true);
    reject_replay(&stub, &sha256_digest(b"interim"), "interim");
    reject_replay(&stub, "login:REVIEWER-2", "reviewer-2");
}

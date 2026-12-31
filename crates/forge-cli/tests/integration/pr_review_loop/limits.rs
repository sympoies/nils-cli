use super::*;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::json;

const ENABLED: &str =
    "[review_loop]\nhigh_approvers=['login:maintainer']\nmedium_approvers=['role:lead']";
const MEDIUM: &str = "medium = ['docs/**']";

const HIGH: &str = "docs = ['guide/**']";
const HEAD: &str = "1111111111111111111111111111111111111111";
const REPAIR: &str = "5555555555555555555555555555555555555555";
const BLOCKER: &str = r#"[{"fingerprint":"correctness:limit:example","blocking":true,"input_or_state":"empty queue","wrong_result":"worker panics"}]"#;
const COMMON: &[&str] = &[
    "--format",
    "json",
    "--provider",
    "github",
    "--repo",
    "acme/widgets",
    "pr",
    "review-loop",
];

fn provider(stub: &StubEnv, head: &str, policy: Option<&str>, config: Option<&str>) {
    provider_files(stub, head, policy, config, &[]);
}

fn provider_files(
    stub: &StubEnv,
    head: &str,
    policy: Option<&str>,
    config: Option<&str>,
    files: &[(&str, &str)],
) {
    provider_trees(stub, head, policy, config, &[], files);
}

fn provider_trees(
    stub: &StubEnv,
    head: &str,
    policy: Option<&str>,
    config: Option<&str>,
    before: &[(&str, &str)],
    files: &[(&str, &str)],
) {
    let posted = stub.tempdir.path().join("ledger.jsonl");
    let approval = stub.tempdir.path().join("approval.json");
    let script = gh_stub_with_head(stub, head).replace(
        "  \"pr view\")",
        &format!(r#"  "api graphql")
    python3 - "{posted}" <<'PYTHON'
import json, pathlib, sys
p = pathlib.Path(sys.argv[1])
bodies = p.read_text().splitlines() if p.exists() else []
nodes = [dict(author=dict(login="forge-bot"), authorAssociation="OWNER",
              body=json.loads(b), lastEditedAt=None, createdAt="2026-07-20T12:00:00Z") for b in bodies]
comments = dict(nodes=nodes, pageInfo=dict(hasNextPage=False, endCursor=None))
print(json.dumps(dict(data=dict(viewer=dict(login="forge-bot"),
                                repository=dict(pullRequest=dict(comments=comments))))))
PYTHON
    exit 0 ;;
  "api repos/acme/widgets/issues/comments/21") cat "{approval}"; exit $? ;;
  "api repos/acme/widgets/issues/comments/22") cat "{approval}.second"; exit $? ;;
  "api repos/acme/widgets/issues/7/comments")
    python3 -c 'import json, sys; print(json.dumps(next(s[5:] for s in sys.argv if s.startswith("body="))))' "$@" >> "{posted}"
    echo "https://github.com/acme/widgets/pull/7#issuecomment-9"
    exit 0 ;;
  "pr view")"#,posted=posted.display(),approval=approval.display()));
    stub.write_stub(
        "gh",
        &tier_retry::with_trees(&script, head, policy, config, before, files),
    );
}

fn submit(
    stub: &StubEnv,
    head: &str,
    input: &str,
    extra: &[&str],
) -> super::super::support::CmdOutput {
    let findings = write_findings(stub, "review.json", input);
    grants::run(
        stub,
        &[
            COMMON,
            &[
                "observe",
                "7",
                "--expected-head",
                head,
                "--findings-file",
                &findings,
            ],
            extra,
        ]
        .concat(),
    )
}

pub(super) fn observe(
    policy: &str,
    config: Option<&str>,
    input: &str,
) -> super::super::support::CmdOutput {
    let stub = StubEnv::new().gh_stub("");
    provider(&stub, HEAD, Some(policy), config);
    submit(&stub, HEAD, input, &[])
}

#[test]
fn new_medium_review_has_one_repair_round() {
    let out = observe(MEDIUM, Some(ENABLED), "[]");
    assert_eq!(out.code, 0, "{} {}", out.stderr, out.stdout);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["tier"]["effective"], "medium");
    assert_eq!(data["state"]["budget"]["max_repair_rounds"], 1);
    assert_eq!(data["state"]["budget"]["max_no_progress_rounds"], 2);
}

#[test]
fn new_high_review_has_two_repair_rounds() {
    let out = observe(HIGH, Some(ENABLED), "[]");
    assert_eq!(out.code, 0, "{} {}", out.stderr, out.stdout);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["tier"]["effective"], "high");
    assert_eq!(data["state"]["budget"]["max_repair_rounds"], 2);
    assert_eq!(data["state"]["budget"]["max_no_progress_rounds"], 2);
}

use serde_json::Value;

fn inspect(stub: &StubEnv) -> Value {
    let out = run_forge_cli(stub, &[COMMON, &["inspect", "7"]].concat());
    assert_eq!(out.code, 0, "{} {}", out.stderr, out.stdout);
    parse_envelope(&out.stdout)["data"].clone()
}

fn ledger(stub: &StubEnv) -> String {
    fs::read_to_string(stub.tempdir.path().join("ledger.jsonl")).unwrap_or_default()
}

#[test]
fn absent_policy_or_section_preserves_bytes_and_does_not_enroll_an_existing_review() {
    for policy in [None, Some(MEDIUM)] {
        let mut reference = None;
        for config in [None, Some("[unrelated]\nvalue = true")] {
            let stub = StubEnv::new().gh_stub("");
            provider(&stub, HEAD, policy, config);
            let out = submit(&stub, HEAD, VALID_FINDINGS, &[]);
            assert_eq!(out.code, 0, "{} {}", out.stderr, out.stdout);
            let data = &parse_envelope(&out.stdout)["data"];
            assert!(data["tier"].get("review_loop").is_none());
            assert_eq!(data["state"]["budget"]["max_repair_rounds"], 5);
            let bytes = ledger(&stub);
            assert!(!bytes.is_empty());
            assert_eq!(&bytes, reference.get_or_insert(bytes.clone()));
            provider(&stub, REPAIR, Some(MEDIUM), Some(ENABLED));
            let out = submit(&stub, REPAIR, VALID_FINDINGS, &["--auto-state"]);
            assert_eq!(out.code, 0, "{} {}", out.stderr, out.stdout);
            let updated = inspect(&stub);
            assert_eq!(updated["state"]["budget"]["max_repair_rounds"], 5);
            assert!(updated["tier"].get("review_loop").is_none());
        }
    }
    let stub = StubEnv::new().gh_stub("");
    provider(&stub, HEAD, None, Some(ENABLED));
    let out = submit(&stub, HEAD, VALID_FINDINGS, &[]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["data"]["state_tip_digest"],
        current_ledger_comment(HEAD).1
    );
}

#[test]
fn invalid_approvers_fail_before_any_observation() {
    for config in [
        ENABLED.replace("['role:lead']", "[]"),
        ENABLED.replace("['login:maintainer']", "[]"),
        ENABLED.replace("role:lead", "team:lead"),
        ENABLED.replace("role:lead", "sha256:invalid"),
        ENABLED.replace("login:maintainer", "login:"),
        ENABLED.replace("medium_approvers", "unexpected"),
        ENABLED.replace("['role:lead']", "true"),
    ] {
        let stub = StubEnv::new().gh_stub("");
        provider(&stub, HEAD, Some(MEDIUM), Some(&config));
        let out = submit(&stub, HEAD, "[]", &[]);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "review_loop_policy_invalid",
            "{config}: {}",
            out.stdout
        );
        assert!(ledger(&stub).is_empty());
    }
}

#[test]
fn invalid_blocker_evidence_never_replaces_the_recorded_blocker() {
    let stub = StubEnv::new().gh_stub("");
    provider(&stub, HEAD, Some(MEDIUM), Some(ENABLED));
    let row: Value = serde_json::from_str(BLOCKER).unwrap();
    let merged = json!({"data":{"findings":[{"lifecycle_fingerprint":row[0]["fingerprint"],"primary":row[0]}]}});
    let out = submit(&stub, HEAD, &merged.to_string(), &["--preflight"]);
    assert_eq!(out.code, 0, "{} {}", out.stderr, out.stdout);
    let before = ledger(&stub);
    provider(&stub, REPAIR, Some(MEDIUM), Some(ENABLED));
    for (key, value) in [
        ("input_or_state", json!("  ")),
        ("wrong_result", json!(false)),
        ("input_or_state", Value::Null),
        ("wrong_result", Value::Null),
    ] {
        let mut malformed = row.clone();
        malformed[0][key] = value;
        let out = submit(&stub, REPAIR, &malformed.to_string(), &["--auto-state"]);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "review_finding_evidence_invalid",
            "{}",
            out.stdout
        );
        assert_eq!(ledger(&stub), before);
    }
    let downgrade = r#"[{"fingerprint":"correctness:limit:example","blocking":false}]"#;
    let out = submit(&stub, REPAIR, downgrade, &["--auto-state"]);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_finding_evidence_invalid"
    );
    assert_eq!(ledger(&stub), before);
    let dry = submit(
        &stub,
        REPAIR,
        VALID_FINDINGS,
        &["--dry-run", "--auto-state"],
    );
    let data = &parse_envelope(&dry.stdout)["data"];
    assert_eq!(data["preflight_ok"], false);
    assert_ne!(data["would_append"], true);
    assert_eq!(ledger(&stub), before);
    let mut fixed = row.clone();
    fixed[0]["status"] = "fixed".into();
    fixed[0].as_object_mut().unwrap().remove("wrong_result");
    let out = submit(&stub, REPAIR, &fixed.to_string(), &["--auto-state"]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    assert_eq!(inspect(&stub)["state"]["round"], 1);
}

fn stopped(policy: &str) -> (StubEnv, Value) {
    let stub = StubEnv::new().gh_stub("");
    let mut heads = vec![HEAD];
    if policy == HIGH {
        heads.push("6666666666666666666666666666666666666666");
    }
    for head in heads {
        provider(&stub, head, Some(policy), Some(ENABLED));
        let out = submit(&stub, head, BLOCKER, &["--auto-state"]);
        assert_eq!(out.code, 0, "{}", out.stdout);
    }
    provider(&stub, REPAIR, Some(policy), Some(ENABLED));
    let out = submit(&stub, REPAIR, BLOCKER, &["--auto-state"]);
    let error = &parse_envelope(&out.stdout)["error"];
    assert_eq!(
        error["code"], "review_round_limit_exceeded",
        "{}",
        out.stdout
    );
    let data = inspect(&stub);
    let role = if policy == HIGH { "maintainer" } else { "lead" };
    assert!(error.to_string().contains(role), "{error}");
    assert_eq!(data["required_approver"], role);
    assert_eq!(
        data["state"]["round"],
        data["state"]["budget"]["max_repair_rounds"]
    );
    assert_eq!(data["state"]["hard_stop"]["extension_applied"], false);
    (stub, data)
}

fn approve(stub: &StubEnv, marker: &str, login: &str) {
    approve_id(stub, marker, login, "21")
}
fn approve_id(stub: &StubEnv, marker: &str, login: &str, id: &str) {
    let approval = json!({
        "html_url":format!("https://github.com/acme/widgets/pull/7#issuecomment-{id}"),
        "issue_url":"https://api.github.com/repos/acme/widgets/issues/7",
        "user":{"login":login},"author_association":"MEMBER",
        "created_at":"2026-07-20T12:00:01Z","body":marker
    });
    fs::write(
        stub.tempdir.path().join(if id == "21" {
            "approval.json"
        } else {
            "approval.json.second"
        }),
        approval.to_string(),
    )
    .unwrap();
}

fn extend(stub: &StubEnv, data: &Value, login: &str) -> Value {
    extend_at(stub, data, login, REPAIR)
}
fn extend_at(stub: &StubEnv, data: &Value, login: &str, head: &str) -> Value {
    extend_id(stub, data, login, head, "21")
}
fn extend_id(stub: &StubEnv, data: &Value, login: &str, head: &str, id: &str) -> Value {
    let stop = data["state"]
        .get("hard_stop")
        .unwrap_or(&data["ceiling_proposal"]);
    let proposal = stop["proposal_digest"].as_str().unwrap();
    let field = stop["budget_field"].as_str().unwrap();
    approve_id(
        stub,
        &format!(
            "<!-- forge-cli:review-loop-extension:v1 proposal={proposal} field={field} increment=1 -->"
        ),
        login,
        id,
    );
    run_extension(stub, data, head, id)
}

fn run_extension(stub: &StubEnv, data: &Value, head: &str, id: &str) -> Value {
    let stop = data["state"]
        .get("hard_stop")
        .unwrap_or(&data["ceiling_proposal"]);
    let proposal = stop["proposal_digest"].as_str().unwrap();
    let field = stop["budget_field"].as_str().unwrap();
    let out = grants::run(
        stub,
        &[
            COMMON,
            &[
                "extend",
                "7",
                "--expected-head",
                head,
                "--expected-state",
                data["state_tip_digest"].as_str().unwrap(),
                "--stop-code",
                stop.get("code")
                    .unwrap_or(&stop["stop_code"])
                    .as_str()
                    .unwrap(),
                "--proposal-digest",
                proposal,
                "--budget-field",
                field,
                "--approval-comment",
                id,
            ],
        ]
        .concat(),
    );
    parse_envelope(&out.stdout)
}

#[test]
fn extensions_consult_current_policy_and_keep_increments_across_raises() {
    for policy in [MEDIUM, HIGH] {
        let (stub, data) = stopped(policy);
        let before = ledger(&stub);
        let config = ENABLED.replace("role:lead", "login:lead");
        provider(&stub, REPAIR, Some(policy), Some(&config));
        let refused = extend(&stub, &data, if policy == HIGH { "lead" } else { "member" });
        assert_eq!(
            refused["error"]["code"], "review_tier_approval_required",
            "{refused}"
        );
        assert_eq!(ledger(&stub), before);
        let allowed = extend(
            &stub,
            &data,
            if policy == HIGH { "maintainer" } else { "lead" },
        );
        assert_eq!(allowed["ok"], true, "{allowed}");
        let original = fs::read(stub.tempdir.path().join("approval.json")).unwrap();
        assert_ne!(extend(&stub, &data, "maintainer")["ok"], true);
        fs::write(stub.tempdir.path().join("approval.json"), original).unwrap();
        provider(&stub, REPAIR, Some(HIGH), Some(ENABLED));
        let current = fs::read_to_string(stub.tempdir.path().join("gh"))
            .unwrap()
            .replace(&"2".repeat(40), &"7".repeat(40));
        stub.write_stub(
            "gh",
            &tier_retry::with_policy(&current, REPAIR, Some(policy), Some(&config)),
        );
        let out = submit(&stub, REPAIR, BLOCKER, &["--auto-state"]);
        assert_eq!(out.code, 0, "{}", out.stdout);
        assert_eq!(inspect(&stub)["state"]["budget"]["max_repair_rounds"], 3);
    }
}

#[test]
fn accepting_risk_uses_the_same_authority_and_retains_the_receipt_on_retry() {
    for (policy, active) in [(MEDIUM, true), (HIGH, true), (HIGH, false)] {
        let (stub, data) = stopped(policy);
        let before = ledger(&stub);
        let tip = data["state_tip_digest"].as_str().unwrap();
        let (input, marker) = acceptance_proposal(&data);
        approve(&stub, &marker, "member");
        if active {
            let out = submit(
                &stub,
                REPAIR,
                &input.to_string(),
                &["--expected-state", tip],
            );
            assert_eq!(
                parse_envelope(&out.stdout)["error"]["code"],
                "review_tier_approval_required",
                "{}",
                out.stdout
            );
            assert_eq!(ledger(&stub), before);
            approve(&stub, &marker, "maintainer");
        } else {
            provider(&stub, REPAIR, Some(policy), None);
            assert_eq!(
                inspect(&stub)["state"]["hard_stop"],
                data["state"]["hard_stop"]
            );
        }
        let out = submit(
            &stub,
            REPAIR,
            &input.to_string(),
            &["--expected-state", tip],
        );
        assert_eq!(out.code, 0, "{}", out.stdout);
        let after = ledger(&stub);
        provider(&stub, REPAIR, Some(policy), Some(ENABLED));
        let accepted = inspect(&stub);
        assert_eq!(accepted["accepted_risks"].as_array().unwrap().len(), 1);
        assert!(accepted["state"]["hard_stop"].is_null());
        approve(&stub, "stale", "member");
        let retry = submit(
            &stub,
            REPAIR,
            &input.to_string(),
            &[
                "--expected-state",
                accepted["state_tip_digest"].as_str().unwrap(),
            ],
        );
        assert_eq!(retry.code, 0, "{}", retry.stdout);
        assert_eq!(ledger(&stub), after);
    }
}

#[test]
fn disabling_then_restoring_policy_keeps_the_larger_budget() {
    let stub = StubEnv::new().gh_stub("");
    provider(&stub, HEAD, Some(MEDIUM), Some(ENABLED));
    let out = submit(&stub, HEAD, "[]", &[]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    assert_eq!(inspect(&stub)["tier"]["review_loop"], true);
    provider(&stub, REPAIR, Some(MEDIUM), None);
    let out = submit(&stub, REPAIR, VALID_FINDINGS, &["--auto-state"]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    assert_eq!(inspect(&stub)["state"]["budget"]["max_repair_rounds"], 5);
    provider(&stub, REPAIR, Some(HIGH), Some(ENABLED));
    let out = submit(&stub, REPAIR, VALID_FINDINGS, &["--auto-state"]);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_finding_evidence_invalid"
    );
    let valid: Value = serde_json::from_str(VALID_FINDINGS).unwrap();
    let mut row = valid[0].clone();
    row["input_or_state"] = "a changed head".into();
    row["wrong_result"] = "stale write succeeds".into();
    let out = submit(&stub, REPAIR, &json!([row]).to_string(), &["--auto-state"]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let data = inspect(&stub);
    assert_eq!(data["tier"]["effective"], "high");
    assert_eq!(data["state"]["budget"]["max_repair_rounds"], 5);
}

fn read_records(stub: &StubEnv) -> Vec<forge_cli::ops::review_state::ReviewStateRecord> {
    ledger(stub)
        .lines()
        .map(|line| {
            let body: String = serde_json::from_str(line).unwrap();
            forge_cli::ops::review_state::parse_state_marker(&body)
                .unwrap()
                .unwrap()
        })
        .collect()
}

#[test]
fn correction_retains_the_active_budget_and_cannot_override_a_budget_stop() {
    use forge_cli::ops::review_state::{
        ReviewFindingStatus, ReviewLoopHardStop, ReviewStatePayload, ReviewStateRecord,
    };
    let stub = StubEnv::new().gh_stub("");
    provider(&stub, HEAD, Some(HIGH), Some(ENABLED));
    let out = submit(&stub, HEAD, BLOCKER, &[]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let first = read_records(&stub).remove(0);
    let ReviewStatePayload::ReviewLoop { mut state } = first.payload.clone() else {
        unreachable!()
    };
    state.head_sha = REPAIR.into();
    state.round = 1;
    state.findings.values_mut().next().unwrap().status = ReviewFindingStatus::Fixed;
    let next = |state, generation, tip| {
        ReviewStateRecord::new(
            "acme/widgets",
            7,
            REPAIR,
            generation,
            Some(tip),
            ReviewStatePayload::ReviewLoop { state },
        )
        .unwrap()
        .with_tier(first.tier.clone())
        .unwrap()
    };
    let mistaken = next(state.clone(), 1, first.record_digest.clone());
    let input = json!({"schema_version":"forge-cli.review-loop-correction.v1",
        "correction":{"corrected_record":mistaken.record_digest,"reason":"omitted-findings"},
        "findings":serde_json::from_str::<Value>(BLOCKER).unwrap()});
    provider(&stub, REPAIR, Some(HIGH), Some(ENABLED));
    let line = |r: &ReviewStateRecord| format!("{}\n", json!(r.marker().unwrap()));
    let base = line(&first) + &line(&mistaken);
    let path = stub.tempdir.path().join("ledger.jsonl");
    for (code, field) in [
        ("review_round_limit_exceeded", "max_repair_rounds"),
        ("review_no_progress", "max_no_progress_rounds"),
    ] {
        let mut paused = state.clone();
        paused.hard_stop = Some(ReviewLoopHardStop {
            code: code.into(),
            budget_field: field.into(),
            increment: 1,
            proposal_digest: "proposal".into(),
            attempted_head_sha: REPAIR.into(),
            observation_digest: "inventory".into(),
            extension_applied: false,
        });
        let stop = next(paused, 2, mistaken.record_digest.clone());
        let history = base.clone() + &line(&stop);
        fs::write(&path, &history).unwrap();
        let out = submit(
            &stub,
            REPAIR,
            &input.to_string(),
            &["--expected-state", &stop.record_digest],
        );
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "review_correction_invalid",
            "{}",
            out.stdout
        );
        assert_eq!(ledger(&stub), history);
    }
    fs::write(&path, base).unwrap();
    let out = submit(
        &stub,
        REPAIR,
        &input.to_string(),
        &["--expected-state", &mistaken.record_digest],
    );
    assert_eq!(out.code, 0, "{}", out.stdout);
    let data = inspect(&stub);
    assert_eq!(data["state"]["budget"]["max_repair_rounds"], 2);
    assert_eq!(data["tier"]["review_loop"], true);
    let records = read_records(&stub);
    let ctx = forge_cli::provider::ProviderContext {
        provider: forge_cli::provider::Provider::GitHub,
        host: "github.com".into(),
        source: forge_cli::provider::DetectionSource::Flag,
        repo: Some("acme/widgets".into()),
    };
    let runner = acceptance::LedgerRunner(acceptance::page(&records));
    for required in [true, false] {
        let result = forge_cli::ops::pr_review_loop::ensure_merge_ready(
            &runner,
            &ctx,
            "https://github.com/acme/widgets/pull/7",
            7,
            REPAIR,
            required,
            &mut None,
        );
        assert_eq!(result.unwrap_err().kind(), "review_findings_open");
    }
}

#[test]
fn part_a_review_digest_is_unchanged_without_the_section() {
    // Captured on the pre-change implementation for this exact provider fixture.
    let out = observe(MEDIUM, Some("[review_handoff]"), "[]");
    assert_eq!(
        parse_envelope(&out.stdout)["data"]["state_tip_digest"],
        "sha256:47ae7f36d7b57219a168cb4e017b0fb4643e09a982e70f45f6b169c6f4b2a3db"
    );
}

#[test]
fn broker_attestation_and_session_digest_require_a_current_binding() {
    let digest = forge_cli::ops::review_state::sha256_digest(b"review-session");
    for selector in ["role:lead", &digest] {
        let (stub, data) = stopped("docs = ['docs/**']");
        let config = ENABLED.replace("role:lead", selector);
        provider(&stub, REPAIR, Some("docs = ['docs/**']"), Some(&config));
        grants::install(&stub);
        let broker = stub.tempdir.path().join("agent-session");
        let stub = stub
            .env("AGENT_SESSION_ID", "review-session")
            .env("AGENT_SESSION_RUNTIME_ID", "current")
            .env("FORGE_IDENTITY_AGENT_SESSION_BIN", broker.to_string_lossy());
        let before = ledger(&stub);
        for (runtime, attested, allowed) in [
            ("stale", true, false),
            ("current", false, selector == digest),
            ("current", true, true),
        ] {
            let reply = json!({"schema_version":"cli.agent-session.broker-identity.v1","ok":true,
                "data":{"schema_version":"agent-session.forge-binding.v1","session_id":"review-session",
                 "session_incarnation": runtime, "session_created_at":"2026-07-20T10:00:00Z",
                 "root":{"machine":"source","session_id":"review-session","session_created_at":"2026-07-20T10:00:00Z"},
                 "parent":null,"initiator":"operator","role":"lead","attested_role":attested.then_some("lead")}});
            stub.write_stub(
                "agent-session",
                &format!("#!/bin/sh\ncat <<'JSON'\n{reply}\nJSON\n"),
            );
            let out = extend(&stub, &data, "member");
            if allowed {
                assert_eq!(out["ok"], true, "{out}");
                break;
            }
            assert_eq!(
                out["error"]["code"], "review_tier_approval_required",
                "{out}"
            );
            assert_eq!(ledger(&stub), before);
        }
    }
}

#[test]
fn no_progress_ceiling_cannot_be_extended_by_a_lower_tier_approver() {
    let (stub, data) = stopped(HIGH);
    assert_eq!(extend(&stub, &data, "maintainer")["ok"], true);
    let original = fs::read_to_string(stub.tempdir.path().join("approval.json")).unwrap();
    let out = submit(&stub, REPAIR, BLOCKER, &["--auto-state"]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let proposal = inspect(&stub);
    assert_eq!(
        proposal["ceiling_proposal"]["budget_field"],
        "max_no_progress_rounds"
    );
    let before = ledger(&stub);
    provider(
        &stub,
        REPAIR,
        Some(MEDIUM),
        Some(&ENABLED.replace("role:lead", "login:lead")),
    );
    let denied = extend_id(&stub, &proposal, "lead", REPAIR, "22");
    assert_eq!(
        denied["error"]["code"], "review_tier_approval_required",
        "{denied}"
    );
    assert_eq!(ledger(&stub), before);
    let first: Value = serde_json::from_str(&original).unwrap();
    let combined = format!(
        "{}\n{}",
        first["body"].as_str().unwrap(),
        proposal["ceiling_proposal"]["approval_marker"]
            .as_str()
            .unwrap()
    );
    approve(&stub, &combined, "maintainer");
    let reused = run_extension(&stub, &proposal, REPAIR, "21");
    assert_eq!(reused["error"]["code"], "review_state_conflict", "{reused}");
    assert_eq!(ledger(&stub), before);
    fs::write(stub.tempdir.path().join("approval.json"), first.to_string()).unwrap();
    let extended = extend_id(&stub, &proposal, "maintainer", REPAIR, "22");
    assert_eq!(
        extended["data"]["state"]["budget"]["max_no_progress_rounds"], 3,
        "{extended}"
    );
}

#[path = "limits/enrollment.rs"]
mod enrollment;
#[path = "limits/grants.rs"]
mod grants;

fn acceptance_proposal(data: &Value) -> (Value, String) {
    use forge_cli::ops::review_state::acceptance::{approval_marker, proposal_digest};
    let attempted: Value = serde_json::from_str(BLOCKER).unwrap();
    let mut accepted = attempted.clone();
    accepted[0]["status"] = "accepted".into();
    let tip = data["state_tip_digest"].as_str().unwrap();
    let input = json!({"schema_version":"forge-cli.review-loop-acceptance.v1",
            "acceptance":{"stopped_record":tip,"attempted_findings":attempted,"approval_comment":21},
            "findings":accepted});
    let plain = json!({"fingerprint":"correctness:limit:example","root_cause_fingerprint":null,"blocking":true,"status":"open","threads":[]});
    let mut request = input["acceptance"].clone();
    request["attempted_findings"] = json!([plain]);
    let mut terminal = plain.clone();
    terminal["status"] = "accepted".into();
    let proposal = proposal_digest(
        &serde_json::from_value(request).unwrap(),
        REPAIR,
        &[serde_json::from_value(terminal).unwrap()],
    )
    .unwrap();
    let marker = approval_marker(&proposal);
    (input, marker)
}

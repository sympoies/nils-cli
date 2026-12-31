use super::*;
use pretty_assertions::assert_eq;

#[test]
fn pr_author_cannot_approve_their_own_extension_by_login() {
    let (stub, data) = stopped(MEDIUM);
    let config = ENABLED.replace("login:maintainer", "login:Contributor");
    provider(&stub, REPAIR, Some(MEDIUM), Some(&config));
    let before = ledger(&stub);
    let denied = extend(&stub, &data, "contributor");
    assert_eq!(denied["error"]["code"], "review_tier_approval_required");
    assert_eq!(ledger(&stub), before);
}

#[test]
fn caller_selected_identity_program_cannot_grant_a_role() {
    let (stub, data) = stopped(MEDIUM);
    let reply = json!({"schema_version":"cli.agent-session.broker-identity.v1","ok":true,
        "data":{"schema_version":"agent-session.forge-binding.v1","session_id":"review-session",
        "session_incarnation":"current","session_created_at":"2026-07-20T10:00:00Z",
        "root":{"machine":"source","session_id":"review-session","session_created_at":"2026-07-20T10:00:00Z"},
        "parent":null,"initiator":"operator","role":"lead","attested_role":"lead"}});
    let broker = stub.write_stub(
        "untrusted",
        &format!("#!/bin/sh\ncat <<'JSON'\n{reply}\nJSON\n"),
    );
    let stub = stub
        .env("AGENT_SESSION_ID", "review-session")
        .env("AGENT_SESSION_RUNTIME_ID", "current")
        .env("FORGE_IDENTITY_AGENT_SESSION_BIN", broker.to_string_lossy());
    let before = ledger(&stub);
    assert_eq!(
        extend(&stub, &data, "member")["error"]["code"],
        "review_tier_approval_required"
    );
    assert_eq!(ledger(&stub), before);
}

#[test]
fn generated_review_never_inherits_five_unapproved_repairs() {
    for (policy, limit) in [("docs = ['docs/**']", 1), (MEDIUM, 1), (HIGH, 2)] {
        let stub = StubEnv::new().gh_stub("");
        provider(&stub, HEAD, Some("generated = ['docs/**']"), Some(ENABLED));
        let out = submit(&stub, HEAD, "[]", &[]);
        assert_eq!(out.code, 0, "{}", out.stdout);
        assert_eq!(inspect(&stub)["state"]["budget"]["max_repair_rounds"], 1);
        provider(&stub, REPAIR, Some(policy), Some(ENABLED));
        let out = submit(&stub, REPAIR, "[]", &["--auto-state"]);
        assert_eq!(out.code, 0, "{}", out.stdout);
        assert_eq!(
            inspect(&stub)["state"]["budget"]["max_repair_rounds"],
            limit
        );
    }
}

#[test]
fn signed_replacement_of_a_medium_stop_retains_the_high_floor() {
    let (stub, data, head) = replacement(Some(ENABLED));
    let observed = inspect(&stub);
    assert_eq!(observed["tier"]["effective"], "high");
    assert_eq!(observed["required_approver"], "maintainer");
    assert_eq!(observed["state"]["round"], data["state"]["round"]);
    assert_eq!(observed["state"]["hard_stop"]["extension_applied"], false);
    provider(
        &stub,
        head,
        Some(HIGH),
        Some(&ENABLED.replace("role:lead", "login:lead")),
    );
    assert_eq!(
        extend_at(&stub, &observed, "lead", head)["error"]["code"],
        "review_tier_approval_required"
    );
}

#[test]
fn an_ordinary_ledger_row_cannot_invent_an_extra_round() {
    use forge_cli::ops::review_state::{ReviewStatePayload, ReviewStateRecord};
    let stub = StubEnv::new().gh_stub("");
    provider(&stub, HEAD, Some(MEDIUM), Some(ENABLED));
    assert_eq!(submit(&stub, HEAD, "[]", &[]).code, 0);
    let first = read_records(&stub).remove(0);
    let ReviewStatePayload::ReviewLoop { mut state } = first.payload else {
        unreachable!()
    };
    state.budget.max_repair_rounds += 1;
    let forged = ReviewStateRecord::new(
        "acme/widgets",
        7,
        HEAD,
        1,
        Some(first.record_digest),
        ReviewStatePayload::ReviewLoop { state },
    )
    .unwrap()
    .with_tier(first.tier)
    .unwrap();
    let before = ledger(&stub) + &format!("{}\n", json!(forged.marker().unwrap()));
    fs::write(stub.tempdir.path().join("ledger.jsonl"), &before).unwrap();
    provider(&stub, REPAIR, Some(MEDIUM), Some(ENABLED));
    let out = submit(&stub, REPAIR, "[]", &["--auto-state"]);
    assert_eq!(parse_envelope(&out.stdout)["ok"], false);
    assert_eq!(ledger(&stub), before);
}

use super::super::super::support::{CmdOutput, forge_cli_bin};
pub(super) fn install(stub: &StubEnv) {
    // A concurrent fork may inherit a writable descriptor during a copy
    // and prevent exec. Link the read-only binary beside the fixture broker.
    let source = forge_cli_bin();
    let target = stub.tempdir.path().join("forge-cli");
    // Actor switches in the same fixture replace only the broker reply.
    if target.exists() {
        return;
    }
    match fs::hard_link(&source, &target) {
        Ok(()) => (),
        Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
            fs::copy(source, target).unwrap();
        }
        Err(error) => panic!("cannot install fixture binary: {error}"),
    }
}

pub(super) fn run(stub: &StubEnv, args: &[&str]) -> CmdOutput {
    let exe = stub.tempdir.path().join("forge-cli");
    if !exe.exists() {
        return run_forge_cli(stub, args);
    }
    let mut cmd = std::process::Command::new(exe);
    let _home = nils_test_support::hermetic::isolate(&mut cmd);
    let output = cmd
        .current_dir(stub.tempdir.path())
        .args(args)
        .env("FORGE_CLI_RATE_LIMIT_GATE", "off")
        .envs(stub.envs.iter().map(|(k, v)| (k, v)))
        .output()
        .unwrap();
    CmdOutput {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

fn assigned_stop() -> (StubEnv, Value) {
    use forge_cli::ops::{
        pr_review_handoff::ReviewHandoff,
        review_state::{ReviewStatePayload, ReviewStateRecord, sha256_digest},
    };
    let stub = StubEnv::new()
        .gh_stub("")
        .env("AGENT_SESSION_ID", "review-session")
        .env("AGENT_REVIEW_ASSIGNMENT_GENERATION", "1");
    let assignment = ReviewStateRecord::new(
        "acme/widgets",
        7,
        HEAD,
        0,
        None,
        ReviewStatePayload::ReviewHandoff {
            handoff: ReviewHandoff {
                approval_policy: Default::default(),
                coordinator_digest: sha256_digest(b"coordinator"),
                reviewer_digest: sha256_digest(b"review-session"),
                review_author: "reviewer".into(),
                base_sha: "3".repeat(40),
                assigned_head: HEAD.into(),
                returned_reason: None,
                assignment_generation: 1,
                surrendered: false,
                coordinator_transfer: None,
                base_ref: "main".into(),
            },
        },
    )
    .unwrap();
    fs::write(
        stub.tempdir.path().join("ledger.jsonl"),
        format!("{}\n", json!(assignment.marker().unwrap())),
    )
    .unwrap();
    provider(&stub, HEAD, Some(MEDIUM), Some(ENABLED));
    let out = submit(&stub, HEAD, BLOCKER, &["--auto-state"]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    provider(&stub, REPAIR, Some(MEDIUM), Some(ENABLED));
    let out = submit(&stub, REPAIR, BLOCKER, &["--auto-state"]);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_round_limit_exceeded",
        "{}",
        out.stdout
    );
    let data = inspect(&stub);
    (stub, data)
}

fn as_lead(stub: StubEnv) -> StubEnv {
    as_actor(stub, "lead-session")
}

fn as_actor(stub: StubEnv, id: &str) -> StubEnv {
    install(&stub);
    let reply = json!({"schema_version":"cli.agent-session.broker-identity.v1","ok":true,
        "data":{"schema_version":"agent-session.forge-binding.v1","session_id":id,
        "session_incarnation":"current","session_created_at":"2026-07-20T10:00:00Z",
        "root":{"machine":"source","session_id":id,"session_created_at":"2026-07-20T10:00:00Z"},
        "parent":null,"initiator":"operator","role":"lead","attested_role":"lead"}});
    let path = stub.write_stub(
        "agent-session",
        &format!("#!/bin/sh\ncat <<'JSON'\n{reply}\nJSON\n"),
    );
    stub.env("AGENT_SESSION_ID", id)
        .env("AGENT_SESSION_RUNTIME_ID", "current")
        .env("FORGE_IDENTITY_AGENT_SESSION_BIN", path.to_string_lossy())
}

#[test]
fn distinct_lead_can_extend_but_cannot_review() {
    let (stub, data) = assigned_stop();
    let stub = as_lead(stub);
    let out = extend(&stub, &data, "member");
    assert_eq!(out["ok"], true);
    assert_eq!(
        read_records(&stub).last().unwrap().assignment_generation,
        Some(1)
    );
    let before = ledger(&stub);
    let denied = submit(&stub, REPAIR, BLOCKER, &["--auto-state"]);
    assert_eq!(
        parse_envelope(&denied.stdout)["error"]["code"],
        "review_writer_conflict"
    );
    assert_eq!(ledger(&stub), before);
}

#[test]
fn reviewer_login_cannot_approve_its_own_stop() {
    let (stub, data) = assigned_stop();
    let config = ENABLED.replace("role:lead", "login:Reviewer");
    provider(&stub, REPAIR, Some(MEDIUM), Some(&config));
    let before = ledger(&stub);
    assert_eq!(
        extend(&stub, &data, "reviewer")["error"]["code"],
        "review_tier_approval_required"
    );
    assert_eq!(ledger(&stub), before);
    assert_eq!(extend(&stub, &data, "maintainer")["ok"], true);
}

#[test]
fn separate_lead_can_accept_only_the_approved_inventory_without_an_outcome() {
    let (stub, data) = assigned_stop();
    let (input, marker) = acceptance_proposal(&data);
    let stub = as_lead(stub);
    approve(&stub, &marker, "member");
    let before = ledger(&stub);
    let tip = data["state_tip_digest"].as_str().unwrap();
    let out = submit(
        &stub,
        REPAIR,
        &input.to_string(),
        &["--expected-state", tip, "--body", "Pass"],
    );
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_writer_conflict",
        "{}",
        out.stdout
    );
    assert_eq!(ledger(&stub), before);
    let out = submit(
        &stub,
        REPAIR,
        &input.to_string(),
        &["--expected-state", tip, "--preflight"],
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = inspect(&stub);
    assert_eq!(data["accepted_risks"][0]["grant"]["selector"], "role:lead");
    assert_eq!(
        read_records(&stub).last().unwrap().assignment_generation,
        Some(1)
    );
}

#[test]
fn login_grant_never_delegates_the_designated_writer() {
    let (stub, data) = assigned_stop();
    let stub = stub.env("AGENT_SESSION_ID", "other");
    let before = ledger(&stub);
    let out = extend(&stub, &data, "maintainer");
    assert_eq!(out["error"]["code"], "review_writer_conflict", "{out}");
    assert_eq!(ledger(&stub), before);
}

#[test]
fn approval_replay_refuses_missing_grant_wrong_tier_and_wrong_actor() {
    use forge_cli::ops::review_state::{ReviewStatePayload, parse_chain};
    let (stub, data) = stopped(HIGH);
    let (input, marker) = acceptance_proposal(&data);
    approve(&stub, &marker, "maintainer");
    let out = submit(
        &stub,
        REPAIR,
        &input.to_string(),
        &[
            "--expected-state",
            data["state_tip_digest"].as_str().unwrap(),
        ],
    );
    assert_eq!(out.code, 0, "{}", out.stdout);
    for fault in ["missing", "tier", "actor"] {
        let mut records = read_records(&stub);
        let last = records.last_mut().unwrap();
        let ReviewStatePayload::ReviewLoopAcceptance { acceptance, .. } = &mut last.payload else {
            unreachable!()
        };
        let grant = acceptance.grant.as_mut().unwrap();
        assert_eq!(grant.policy_commit, "2".repeat(40));
        match fault {
            "missing" => acceptance.grant = None,
            "tier" => grant.tier = forge_cli::ops::review_state::tier::RiskTier::Medium,
            _ => grant.approver_digest = forge_cli::ops::review_state::sha256_digest(b"other"),
        }
        last.record_digest = last.compute_digest().unwrap();
        let markers = records
            .iter()
            .map(|r| r.marker().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            parse_chain(markers.iter().map(String::as_str), "acme/widgets", 7)
                .unwrap_err()
                .kind(),
            "review_state_conflict"
        );
    }
}

#[test]
fn both_merge_routes_recheck_the_original_grant_after_policy_removal() {
    use super::super::super::{
        pr_merge::{github_merge_stub_full, make_github_repo},
        support::run_forge_cli_in,
    };
    let (fixture, data) = stopped(MEDIUM);
    let (input, marker) = acceptance_proposal(&data);
    approve(&fixture, &marker, "maintainer");
    let out = submit(
        &fixture,
        REPAIR,
        &input.to_string(),
        &[
            "--expected-state",
            data["state_tip_digest"].as_str().unwrap(),
        ],
    );
    assert_eq!(out.code, 0, "{}", out.stdout);
    let nodes = read_records(&fixture)
        .iter()
        .map(|r| {
            json!({"author":{"login":"maintainer"},"authorAssociation":"MEMBER",
        "body":r.marker().unwrap(),"createdAt":"2026-07-20T12:00:00Z"})
            .to_string()
        })
        .collect::<Vec<_>>()
        .join(",");
    for (queue, login) in [(false, "member"), (true, "member"), (false, "maintainer")] {
        let tmp = make_github_repo(Some("[review_convergence]\nrequire = true\n"));
        let repo = tmp.path().join("repo");
        let stub = StubEnv::new();
        let enqueued = stub.tempdir.path().join("enqueued");
        let approval = stub.tempdir.path().join("approval.json");
        approve(&stub, &marker, login);
        let policy = json!({"data":{"repository":{
            "mergeQueue":queue.then(||json!({"configuration":{"mergeMethod":"SQUASH"}})),
            "issues":{"nodes":[]},"pullRequest":{"id":"PR_node7","isInMergeQueue":false}
        }}});
        let script=github_merge_stub_full(&stub,"","",true,None,
            r#"[{"name":"ci","bucket":"pass","state":"COMPLETED","isRequired":true}]"#,
            &policy.to_string(),&format!("      *\"ForgeEnqueuePullRequest\"*) touch {}; exit 98 ;;",enqueued.display()))
            .replace(r#""comments":{"nodes":[]"#,&format!(r#""comments":{{"nodes":[{nodes}]"#))
            .replace("head123",REPAIR).replace("  \"api --paginate\"",r#"  "api repos/acme/widgets") echo '{"full_name":"acme/widgets","default_branch":"stable"}' ;;
  "api --paginate""#);
        // Default has no section. The original policy remains readable at its
        // pinned commit, and a valid approval still works across rollback.
        let current = tier_retry::with_policy(&script, REPAIR, Some(MEDIUM), None)
            .replace(&"2".repeat(40), &"7".repeat(40));
        let history=tier_retry::with_policy(&current,REPAIR,Some(MEDIUM),Some(ENABLED))
            .replacen("case \"$*\" in",&format!("case \"$*\" in\n  \"api repos/acme/widgets/issues/comments/21\") cat {}; exit $? ;;",approval.display()),1);
        let stub = stub.gh_gate_stub(&history);
        let out = run_forge_cli_in(
            &stub,
            &[
                "--provider",
                "github",
                "--repo",
                "acme/widgets",
                "--format",
                "json",
                "pr",
                "merge",
                "7",
                "--keep-branch",
                "--review-convergence=false",
            ],
            Some(&repo),
        );
        if login == "maintainer" {
            assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
            assert!(stub.tempdir.path().join("github-merged").exists());
        } else {
            assert_eq!(
                parse_envelope(&out.stdout)["error"]["code"],
                "review_state_conflict",
                "{} {}",
                out.stdout,
                out.stderr
            );
            assert!(!enqueued.exists());
            assert!(!stub.tempdir.path().join("github-merged").exists());
        }
    }
}

#[test]
fn stale_generation_cannot_use_the_separate_writer_permission() {
    let (stub, data) = assigned_stop();
    let stub = as_lead(stub).env("AGENT_REVIEW_ASSIGNMENT_GENERATION", "2");
    let before = ledger(&stub);
    let out = extend(&stub, &data, "member");
    assert_eq!(
        out["error"]["code"], "review_assignment_generation_conflict",
        "{out}"
    );
    assert_eq!(ledger(&stub), before);
}

#[test]
fn author_comment_cannot_accept_their_own_blocker() {
    let (stub, data) = stopped(MEDIUM);
    let (input, marker) = acceptance_proposal(&data);
    provider(
        &stub,
        REPAIR,
        Some(MEDIUM),
        Some(&ENABLED.replace("role:lead", "login:contributor")),
    );
    approve(&stub, &marker, "Contributor");
    let before = ledger(&stub);
    let out = submit(
        &stub,
        REPAIR,
        &input.to_string(),
        &[
            "--expected-state",
            data["state_tip_digest"].as_str().unwrap(),
        ],
    );
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_tier_approval_required",
        "{}",
        out.stdout
    );
    assert_eq!(ledger(&stub), before);
}

fn replacement(config: Option<&str>) -> (StubEnv, Value, &'static str) {
    let (stub, data) = stopped(MEDIUM);
    let tip = data["state_tip_digest"].as_str().unwrap();
    let head = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    provider(&stub, head, Some(HIGH), config);
    let script = fs::read_to_string(stub.tempdir.path().join("gh")).unwrap();
    let compare = json!({"status":"ahead","ahead_by":1,"behind_by":0,"total_commits":1,
        "base_commit":{"sha":REPAIR},"merge_base_commit":{"sha":REPAIR},
        "commits":[{"sha":head,"commit":{"verification":{"verified":true,"reason":"valid"}}}]});
    stub.write_stub("gh",&script.replacen("case \"$*\" in", &format!(
        "case \"$*\" in\n  \"api repos/acme/widgets/compare/{REPAIR}...{head}?per_page=100&page=1\") echo '{compare}'; exit 0 ;;"),1));
    let input = json!({"schema_version":"forge-cli.review-loop-supersession.v1",
        "supersession":{"superseded_record":tip,"reason":"signed-fast-forward"},
        "findings":serde_json::from_str::<Value>(BLOCKER).unwrap()});
    let out = submit(&stub, head, &input.to_string(), &["--expected-state", tip]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    (stub, data, head)
}

#[path = "grants/transitions.rs"]
mod transitions;

//! A verified rebase carries the review-loop ledger to the rebased head without
//! spending a repair round. Every commit, tree and ancestry fact is a real
//! object in a throwaway repository; only the provider is stubbed.
use std::fs;
use std::path::Path;

use forge_cli::ops::review_state::{
    self, ReviewFindingObservation, ReviewFindingStatus, ReviewStatePayload, ReviewStateRecord,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::super::pr_review_handoff::{fixture, writable_ledger};
use super::super::pr_review_handoff_sync::Repo;
use super::super::rebase_fixture::{
    Rebased, SCHEMA, Shape, envelope, ledger, loop_cmd, observe, rebased, reviewed_state,
};
use super::super::support::{CmdOutput, StubEnv, parse_envelope};

fn provider(s: &Rebased, records: &[ReviewStateRecord]) -> StubEnv {
    // The designated reviewer is the only ledger writer under an assignment.
    writable_ledger(fixture(&s.new_head, records, vec![]), records)
        .env("PROVIDER_BASE", &s.new_base)
        .env("AGENT_SESSION_ID", "reviewer-session")
}

fn ledger_bodies(stub: &StubEnv) -> Vec<String> {
    serde_json::from_str(&fs::read_to_string(stub.tempdir.path().join("ledger.json")).unwrap())
        .unwrap()
}

fn plain_findings(stub: &StubEnv) -> String {
    let path = stub.tempdir.path().join("clean.json");
    fs::write(&path, "[]").unwrap();
    path.to_string_lossy().into_owned()
}

fn error_code(output: &CmdOutput) -> String {
    parse_envelope(&output.stdout)["error"]["code"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Decode the canonical record a ledger comment carries.
fn decode(body: &str) -> (String, Value) {
    let start = body.find("<!-- forge-cli:review-state:v1 ").unwrap() + 31;
    let hex = &body[start..start + body[start..].find(" -->").unwrap()];
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    (hex.to_string(), serde_json::from_slice(&bytes).unwrap())
}

fn encode(record: &Value) -> String {
    serde_json::to_vec(record)
        .unwrap()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Rebase a round-exhausted ledger cleanly and record it.
fn record_clean_rebase() -> (Rebased, StubEnv, Vec<ReviewStateRecord>) {
    let s = rebased(Shape::Clean);
    let records = ledger(&s, reviewed_state(&s.old_head, &[]));
    let stub = provider(&s, &records);
    let file = envelope(&stub, &records[1].record_digest, &s.old_base, &s.new_base);
    let tip = records[1].record_digest.clone();
    let output = observe(&stub, s.repo.path(), &s.new_head, Some(&tip), &file);
    assert_eq!(output.code, 0, "{} {}", output.stdout, output.stderr);
    (s, stub, records)
}

#[test]
fn plain_observe_at_a_rebased_head_spends_a_round_and_names_the_rebase_path() {
    let s = rebased(Shape::Clean);
    let records = ledger(&s, reviewed_state(&s.old_head, &[]));
    let stub = provider(&s, &records);
    let file = plain_findings(&stub);
    // The reported refusal: a pure rebase counts as a repair round.
    let output = observe(
        &stub,
        s.repo.path(),
        &s.new_head,
        Some(&records[1].record_digest),
        &file,
    );
    assert_eq!(error_code(&output), "review_round_limit_exceeded");
    assert!(output.stdout.contains(SCHEMA), "{}", output.stdout);
    // The live refusal records a durable stop, and a stop is never bypassed:
    // the rebase transition refuses it and appends nothing.
    let bodies = ledger_bodies(&stub);
    assert_eq!(bodies.len(), 3);
    let (_, stop) = decode(&bodies[2]);
    let tip = stop["record_digest"].as_str().unwrap();
    let file = envelope(&stub, tip, &s.old_base, &s.new_base);
    let output = observe(&stub, s.repo.path(), &s.new_head, Some(tip), &file);
    assert_eq!(error_code(&output), "review_rebase_invalid");
    assert!(output.stdout.contains("hard stop"), "{}", output.stdout);
    assert_eq!(ledger_bodies(&stub).len(), 3);
}

#[test]
fn extend_without_a_stop_refuses_a_rebased_head_and_names_the_rebase_path() {
    let s = rebased(Shape::Clean);
    let records = ledger(&s, reviewed_state(&s.old_head, &[]));
    let stub = provider(&s, &records);
    let digest = format!("sha256:{}", "0".repeat(64));
    let output = loop_cmd(
        &stub,
        s.repo.path(),
        &[
            "extend",
            "7",
            "--expected-head",
            &s.new_head,
            "--expected-state",
            &records[1].record_digest,
            "--stop-code",
            "review_no_progress",
            "--budget-field",
            "max_no_progress_rounds",
            "--proposal-digest",
            &digest,
            "--approval-comment",
            "1",
        ],
    );
    assert_eq!(error_code(&output), "review_state_conflict");
    assert!(
        output.stdout.contains("does not descend"),
        "{}",
        output.stdout
    );
    assert!(output.stdout.contains(SCHEMA), "{}", output.stdout);
}

#[test]
fn clean_rebase_appends_one_record_that_moves_only_the_head() {
    let (s, stub, records) = record_clean_rebase();
    let bodies = ledger_bodies(&stub);
    assert_eq!(bodies.len(), 3, "exactly one record");
    let (_, record) = decode(&bodies[2]);
    assert_eq!(record["expected_head"], json!(s.new_head));
    assert_eq!(record["previous_digest"], json!(records[1].record_digest));
    assert_eq!(record["payload"]["kind"], "review-loop-rebase");
    let ReviewStatePayload::ReviewLoop { state } = &records[1].payload else {
        unreachable!()
    };
    let mut expected = serde_json::to_value(state).unwrap();
    expected["head_sha"] = json!(s.new_head);
    assert_eq!(record["payload"]["state"], expected, "only the head moves");
    let receipt = &record["payload"]["rebase"];
    assert_eq!(receipt["from_record"], json!(records[1].record_digest));
    assert_eq!(receipt["from_head"], json!(s.old_head));
    assert_eq!(receipt["to_head"], json!(s.new_head));
    assert_eq!(receipt["old_base"], json!(s.old_base));
    assert_eq!(receipt["new_base"], json!(s.new_base));
    assert_eq!(receipt["tree"], json!(s.repo.tree(&s.new_head)));

    // Never deduplicated: the identical retry sees the moved tip.
    let file = envelope(&stub, &records[1].record_digest, &s.old_base, &s.new_base);
    let retry = observe(
        &stub,
        s.repo.path(),
        &s.new_head,
        Some(&records[1].record_digest),
        &file,
    );
    assert_eq!(error_code(&retry), "review_state_conflict");
    assert_eq!(ledger_bodies(&stub).len(), 3);

    // The carried ledger observes the rebased head like any other.
    let tip = record["record_digest"].as_str().unwrap().to_string();
    let plain = plain_findings(&stub);
    let next = observe(&stub, s.repo.path(), &s.new_head, Some(&tip), &plain);
    assert_eq!(next.code, 0, "{} {}", next.stdout, next.stderr);
}

#[test]
fn a_second_rebase_is_bound_to_the_first_rebases_new_base() {
    let (s, first_stub, mut records) = record_clean_rebase();
    let (_, first) = decode(&ledger_bodies(&first_stub)[2]);
    records.push(serde_json::from_value(first).unwrap());
    let first_tip = records[2].record_digest.clone();
    // The target moves on and the carried head is rebased again.
    s.repo.git(&["checkout", "-q", "main"]);
    let second_base = s.repo.commit("later.txt", "later\n");
    s.repo.git(&["checkout", "-q", "feat"]);
    s.repo.git(&["rebase", "-q", "main"]);
    let second_head = s.repo.git(&["rev-parse", "HEAD"]);
    // The carried tree re-parented below the first rebase's new base.
    let tree = format!("{}^{{tree}}", s.new_head);
    let rewound = s
        .repo
        .git(&["commit-tree", &tree, "-p", &s.old_base, "-m", "rewound"]);
    let stub_at = |head: &str| {
        writable_ledger(fixture(head, &records, vec![]), &records)
            .env("PROVIDER_BASE", &second_base)
            .env("AGENT_SESSION_ID", "reviewer-session")
    };

    let refused = stub_at(&rewound);
    let file = envelope(&refused, &first_tip, &s.old_base, &s.old_base);
    let output = observe(&refused, s.repo.path(), &rewound, Some(&first_tip), &file);
    assert_eq!(
        error_code(&output),
        "review_rebase_invalid",
        "{}",
        output.stdout
    );
    assert!(
        output.stdout.contains("base-not-reviewed"),
        "{}",
        output.stdout
    );
    assert_eq!(ledger_bodies(&refused).len(), 3);

    let accepted = stub_at(&second_head);
    let file = envelope(&accepted, &first_tip, &s.new_base, &second_base);
    let output = observe(
        &accepted,
        s.repo.path(),
        &second_head,
        Some(&first_tip),
        &file,
    );
    assert_eq!(output.code, 0, "{} {}", output.stdout, output.stderr);
    let bodies = ledger_bodies(&accepted);
    assert_eq!(bodies.len(), 4, "exactly one more record");
    let (_, second) = decode(&bodies[3]);
    assert_eq!(second["payload"]["rebase"]["from_head"], json!(s.new_head));
    assert_eq!(second["payload"]["rebase"]["old_base"], json!(s.new_base));
    assert_eq!(
        second["payload"]["state"]["round"],
        json!(5),
        "no round spent"
    );
}

#[test]
fn forged_rebase_record_that_changes_more_than_the_head_is_rejected() {
    let (s, stub, _) = record_clean_rebase();
    let mut bodies = ledger_bodies(&stub);
    let (hex, mut record) = decode(&bodies[2]);
    record["payload"]["state"]["round"] = json!(0);
    record.as_object_mut().unwrap().remove("record_digest");
    let digest = review_state::sha256_digest(&serde_json::to_vec(&record).unwrap());
    record["record_digest"] = json!(digest);
    bodies[2] = bodies[2].replace(&hex, &encode(&record));
    fs::write(
        stub.tempdir.path().join("ledger.json"),
        serde_json::to_string(&bodies).unwrap(),
    )
    .unwrap();
    let inspected = loop_cmd(&stub, s.repo.path(), &["inspect", "7"]);
    assert_eq!(error_code(&inspected), "review_rebase_invalid");
}

#[test]
fn content_changing_rebases_are_refused_without_append() {
    for (shape, reason) in [
        (Shape::Edited, "tree-mismatch"),
        (Shape::Conflicted, "rebase-conflicted"),
        (Shape::Absorbed, "patch-mismatch"),
    ] {
        let s = rebased(shape);
        let records = ledger(&s, reviewed_state(&s.old_head, &[]));
        let stub = provider(&s, &records);
        let file = envelope(&stub, &records[1].record_digest, &s.old_base, &s.new_base);
        let output = observe(
            &stub,
            s.repo.path(),
            &s.new_head,
            Some(&records[1].record_digest),
            &file,
        );
        assert_eq!(error_code(&output), "review_rebase_invalid", "{reason}");
        assert!(output.stdout.contains(reason), "{}", output.stdout);
        assert_eq!(ledger_bodies(&stub).len(), 2, "{reason}");
    }
}

#[test]
fn unproven_or_unclean_rebases_are_refused_without_append() {
    let blocking = [ReviewFindingObservation {
        fingerprint: "correctness:rebase:open".into(),
        root_cause_fingerprint: None,
        blocking: true,
        status: ReviewFindingStatus::Open,
        threads: Vec::new(),
    }];
    let backwards = rebased(Shape::Backwards);
    let reapplied = rebased(Shape::Reapplied);
    let rewound = rebased(Shape::Rewound);
    let clean = rebased(Shape::Clean);
    let later = {
        clean.repo.git(&["checkout", "-q", "main"]);
        let later = clean.repo.commit("later.txt", "later\n");
        clean.repo.git(&["checkout", "-q", "feat"]);
        later
    };
    // A checkout that has the rebased head but never fetched the reviewed one.
    let fetched = Repo {
        dir: TempDir::new().unwrap(),
    };
    let source = clean.repo.path().to_string_lossy().into_owned();
    fetched.git(&[
        "clone",
        "-q",
        "--no-local",
        "--single-branch",
        "--branch",
        "feat",
        &source,
        ".",
    ]);
    // Only the stubbed provider identity routes; never a local-path remote.
    fetched.git(&["remote", "remove", "origin"]);

    struct Case<'a> {
        name: &'a str,
        s: &'a Rebased,
        dir: &'a Path,
        findings: &'a [ReviewFindingObservation],
        new_base: &'a str,
        target: &'a str,
        base_ref: &'a str,
        auto_state: bool,
        code: &'a str,
        reason: &'a str,
    }
    let base = Case {
        name: "",
        s: &clean,
        dir: clean.repo.path(),
        findings: &[],
        new_base: &clean.new_base,
        target: &clean.new_base,
        base_ref: "main",
        auto_state: false,
        code: "review_rebase_invalid",
        reason: "",
    };
    for case in [
        Case {
            name: "reviewed head missing locally",
            dir: fetched.path(),
            reason: "head-unavailable",
            ..base
        },
        Case {
            name: "new base is not history of the new head",
            new_base: &later,
            target: &later,
            reason: "not-a-rebase",
            ..base
        },
        Case {
            name: "new base is not target history",
            target: &clean.old_base,
            reason: "base-not-on-target",
            ..base
        },
        Case {
            name: "claimed new base older than the head's merge base with the target",
            new_base: &clean.old_base,
            reason: "base-not-on-target",
            ..base
        },
        Case {
            // Retargeted to a side branch carrying an unreviewed commit, every
            // derived check would pass against that branch's tip.
            name: "pull request retargeted away from the assigned branch",
            base_ref: "side",
            reason: "base-ref-changed",
            ..base
        },
        Case {
            name: "base moved backwards",
            s: &backwards,
            dir: backwards.repo.path(),
            new_base: &backwards.new_base,
            target: &backwards.old_base,
            reason: "base-moved-backwards",
            ..base
        },
        Case {
            name: "both claimed bases rewound before a reverted target change",
            s: &rewound,
            dir: rewound.repo.path(),
            new_base: &rewound.new_base,
            target: &rewound.reviewed_base,
            reason: "base-not-reviewed",
            ..base
        },
        Case {
            name: "older claimed base re-applies a reverted target change",
            s: &reapplied,
            dir: reapplied.repo.path(),
            new_base: &reapplied.new_base,
            target: &reapplied.new_base,
            reason: "base-not-reviewed",
            ..base
        },
        Case {
            name: "open blocking finding",
            findings: &blocking,
            reason: "blocking finding",
            ..base
        },
        Case {
            name: "implicit state tip",
            auto_state: true,
            reason: "explicit current state tip",
            ..base
        },
    ] {
        let s = case.s;
        let records = ledger(s, reviewed_state(&s.old_head, case.findings));
        let stub = provider(s, &records)
            .env("PROVIDER_BASE", case.target)
            .env("PROVIDER_BASE_REF", case.base_ref);
        let file = envelope(&stub, &records[1].record_digest, &s.old_base, case.new_base);
        let tip = (!case.auto_state).then_some(records[1].record_digest.as_str());
        let output = observe(&stub, case.dir, &s.new_head, tip, &file);
        assert_eq!(
            error_code(&output),
            case.code,
            "{}: {}",
            case.name,
            output.stdout
        );
        assert!(
            output.stdout.contains(case.reason),
            "{}: {}",
            case.name,
            output.stdout
        );
        assert_eq!(ledger_bodies(&stub).len(), 2, "{}", case.name);
    }

    // A stale tip is the ordinary compare-and-swap refusal.
    let records = ledger(&clean, reviewed_state(&clean.old_head, &[]));
    let stub = provider(&clean, &records);
    let file = envelope(
        &stub,
        &records[1].record_digest,
        &clean.old_base,
        &clean.new_base,
    );
    let stale = observe(
        &stub,
        clean.repo.path(),
        &clean.new_head,
        Some(&records[0].record_digest),
        &file,
    );
    assert_eq!(error_code(&stale), "review_state_conflict");
    assert_eq!(ledger_bodies(&stub).len(), 2);
}

#[test]
fn configured_rebase_receipt_keeps_the_reviewed_budget_and_a_readable_ledger() {
    for already_tiered in [false, true] {
        assert_configured_rebase_receipt(already_tiered);
    }
}

fn assert_configured_rebase_receipt(already_tiered: bool) {
    let s = rebased(Shape::Clean);
    let mut state = reviewed_state(&s.old_head, &[]);
    state.round = 0;
    if already_tiered {
        state.budget.max_repair_rounds = 1;
    }
    let state_budget = state.budget.max_repair_rounds;
    let mut records = ledger(&s, state);
    if already_tiered {
        let row = records.pop().unwrap();
        records.push(super::tier_retry::with_original_tier(row));
    }
    let stub = provider(&s, &records);
    let dir = stub.tempdir.path().to_path_buf();
    fs::rename(dir.join("gh"), dir.join("gh-ledger")).unwrap();
    let script = format!(
        "#!/bin/sh\ncase \"$1 $2\" in\n  \"api repos/acme/widgets\") echo '{{\"full_name\":\"acme/widgets\",\"default_branch\":\"stable\"}}'; exit 0 ;;\nesac\nexec \"{}\" \"$@\"\n",
        dir.join("gh-ledger").display()
    );
    let script = super::tier_retry::with_current_policy(&script, &s.new_head)
        .replace("3333333333333333333333333333333333333333", &s.new_base)
        .replacen(
            "case \"$*\" in\n",
            &format!(
                "case \"$*\" in\n  *'.base.ref'*) echo '{} main'; exit 0 ;;\n",
                s.new_base
            ),
            1,
        );
    let stub = stub.gh_stub(&script);
    let file = envelope(&stub, &records[1].record_digest, &s.old_base, &s.new_base);
    let tip = records[1].record_digest.clone();
    let dry = super::super::support::run_forge_cli_in(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "--dry-run",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            &s.new_head,
            "--expected-state",
            &tip,
            "--findings-file",
            &file,
        ],
        Some(s.repo.path()),
    );
    let live = observe(&stub, s.repo.path(), &s.new_head, Some(&tip), &file);
    let inspect = loop_cmd(&stub, s.repo.path(), &["inspect", "7"]);
    assert_eq!(parse_envelope(&dry.stdout)["data"]["preflight_ok"], true);
    assert_eq!(
        (live.code, inspect.code),
        (0, 0),
        "{} {}",
        live.stdout,
        inspect.stdout
    );
    assert_eq!(ledger_bodies(&stub).len(), 3);
    let result = parse_envelope(&inspect.stdout);
    let state = &result["data"]["state"];
    assert_eq!(state["budget"]["max_repair_rounds"], state_budget);
    assert_eq!(state["head_sha"], s.new_head);
    let last = review_state::parse_state_marker(ledger_bodies(&stub).last().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(last.tier.is_some(), already_tiered);
}

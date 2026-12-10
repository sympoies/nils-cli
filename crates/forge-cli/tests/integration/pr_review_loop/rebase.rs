//! A verified rebase carries the review-loop ledger to the rebased head without
//! spending a repair round. Every commit, tree and ancestry fact is a real
//! object in a throwaway repository; only the provider is stubbed.
use std::fs;
use std::path::Path;

use forge_cli::ops::pr_review_handoff::ReviewHandoff;
use forge_cli::ops::review_state::{
    self, ReviewFindingObservation, ReviewFindingStatus, ReviewLoopState, ReviewStatePayload,
    ReviewStateRecord,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::super::pr_review_handoff::{fixture, writable_ledger};
use super::super::pr_review_handoff_sync::Repo;
use super::super::support::{CmdOutput, StubEnv, parse_envelope, run_forge_cli_in};

const SCHEMA: &str = "forge-cli.review-loop-rebase.v1";

#[derive(Clone, Copy)]
enum Shape {
    /// `git rebase main` with no conflict.
    Clean,
    /// A clean rebase whose commit was then amended with new content.
    Edited,
    /// A rebase whose conflict was resolved by hand.
    Conflicted,
    /// The target already carries part of the change, so the rebased diff is
    /// smaller although its tree is the clean replay.
    Absorbed,
    /// Rebased onto an older target commit.
    Backwards,
    /// The target reverted a commit the reviewed head was based on, and the
    /// rebase names an older base so the replay re-applies the reverted change.
    Reapplied,
    /// As `Reapplied`, but both claimed bases are the older target commit, so
    /// it is the unique merge base of the reviewed head and the new base.
    Rewound,
}

/// `old_base..old_head` is the reviewed change; `new_base..new_head` the
/// rebased one, with the provider target tip at `new_base`.
struct Rebased {
    repo: Repo,
    /// The base the ledger's assignment recorded when the head was reviewed.
    reviewed_base: String,
    old_base: String,
    old_head: String,
    new_base: String,
    new_head: String,
}

fn rebased(shape: Shape) -> Rebased {
    let repo = Repo {
        dir: TempDir::new().unwrap(),
    };
    repo.git(&["init", "-q", "-b", "main"]);
    let root = repo.commit("shared.txt", "one\ntwo\nthree\n");
    if let Shape::Backwards = shape {
        let old_base = repo.commit("main.txt", "main\n");
        repo.git(&["checkout", "-q", "-b", "feat"]);
        let old_head = repo.commit("feature.txt", "feature\n");
        repo.git(&["rebase", "-q", "--onto", &root, &old_base, "feat"]);
        let new_head = repo.git(&["rev-parse", "HEAD"]);
        return Rebased {
            repo,
            reviewed_base: old_base.clone(),
            old_base,
            old_head,
            new_base: root,
            new_head,
        };
    }
    if let Shape::Reapplied | Shape::Rewound = shape {
        let reviewed_base = repo.commit("lib.txt", "lib\n");
        repo.git(&["checkout", "-q", "-b", "feat"]);
        let old_head = repo.commit("feature.txt", "feature\n");
        repo.git(&["checkout", "-q", "main"]);
        repo.git(&["revert", "--no-edit", &reviewed_base]);
        let (new_base, new_head) = if let Shape::Rewound = shape {
            // The reviewed tree, re-parented onto the older target commit.
            let tree = format!("{old_head}^{{tree}}");
            let head = repo.git(&["commit-tree", &tree, "-p", &root, "-m", "rewound"]);
            (root.clone(), head)
        } else {
            let new_base = repo.git(&["rev-parse", "HEAD"]);
            repo.git(&["rebase", "-q", "--onto", &new_base, &root, "feat"]);
            assert!(
                repo.path().join("lib.txt").exists(),
                "the replay re-applies the reverted change"
            );
            (new_base, repo.git(&["rev-parse", "HEAD"]))
        };
        return Rebased {
            repo,
            reviewed_base,
            old_base: root,
            old_head,
            new_base,
            new_head,
        };
    }
    repo.git(&["checkout", "-q", "-b", "feat"]);
    let old_head = match shape {
        Shape::Conflicted => repo.commit("shared.txt", "one\nfeature\nthree\n"),
        Shape::Absorbed => {
            fs::write(repo.path().join("other.txt"), "other\n").unwrap();
            repo.git(&["add", "other.txt"]);
            repo.commit("feature.txt", "feature\n")
        }
        _ => repo.commit("feature.txt", "feature\n"),
    };
    repo.git(&["checkout", "-q", "main"]);
    let new_base = match shape {
        Shape::Conflicted => repo.commit("shared.txt", "one\nmain\nthree\n"),
        Shape::Absorbed => repo.commit("feature.txt", "feature\n"),
        _ => repo.commit("main.txt", "main\n"),
    };
    repo.git(&["checkout", "-q", "feat"]);
    if let Shape::Conflicted = shape {
        assert!(!repo.run(&["rebase", "-q", "main"]).status.success());
        // A hand resolution: the reviewer never saw this content.
        repo.commit("shared.txt", "one\nfeature and main\nthree\n");
        repo.git(&["-c", "core.editor=true", "rebase", "--continue"]);
    } else {
        repo.git(&["rebase", "-q", "main"]);
    }
    if let Shape::Edited = shape {
        fs::write(repo.path().join("feature.txt"), "feature\ninjected\n").unwrap();
        repo.git(&["commit", "-q", "-a", "--amend", "--no-edit"]);
    }
    let new_head = repo.git(&["rev-parse", "HEAD"]);
    Rebased {
        repo,
        reviewed_base: root.clone(),
        old_base: root,
        old_head,
        new_base,
        new_head,
    }
}

fn reviewed_state(head: &str, findings: &[ReviewFindingObservation]) -> ReviewLoopState {
    let mut state = review_state::observe_review_loop(None, head, findings)
        .unwrap()
        .state;
    // The reported ledger: every repair round is already spent.
    state.round = state.budget.max_repair_rounds;
    state
}

/// The designated assignment at the reviewed head, then its ledger state.
fn ledger(s: &Rebased, state: ReviewLoopState) -> Vec<ReviewStateRecord> {
    let handoff = ReviewHandoff {
        approval_policy: Default::default(),
        coordinator_digest: review_state::sha256_digest(b"worker-session"),
        reviewer_digest: review_state::sha256_digest(b"reviewer-session"),
        review_author: "review-app[bot]".into(),
        base_sha: s.reviewed_base.clone(),
        assigned_head: s.old_head.clone(),
        returned_reason: None,
        assignment_generation: 1,
        surrendered: false,
        coordinator_transfer: None,
        base_ref: "main".into(),
    };
    let first = ReviewStateRecord::new(
        "acme/widgets",
        7,
        &s.old_head,
        0,
        None,
        ReviewStatePayload::ReviewHandoff { handoff },
    )
    .unwrap();
    let second = ReviewStateRecord::new(
        "acme/widgets",
        7,
        &s.old_head,
        1,
        Some(first.record_digest.clone()),
        ReviewStatePayload::ReviewLoop { state },
    )
    .unwrap()
    .with_assignment_generation(Some(1))
    .unwrap();
    vec![first, second]
}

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

fn envelope(stub: &StubEnv, from_record: &str, old_base: &str, new_base: &str) -> String {
    let body = json!({
        "schema_version": SCHEMA,
        "rebase": {"from_record": from_record, "old_base": old_base, "new_base": new_base},
    });
    let path = stub.tempdir.path().join("rebase.json");
    fs::write(&path, body.to_string()).unwrap();
    path.to_string_lossy().into_owned()
}

fn plain_findings(stub: &StubEnv) -> String {
    let path = stub.tempdir.path().join("clean.json");
    fs::write(&path, "[]").unwrap();
    path.to_string_lossy().into_owned()
}

fn loop_cmd(stub: &StubEnv, dir: &Path, args: &[&str]) -> CmdOutput {
    let mut argv = vec![
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        "json",
        "pr",
        "review-loop",
    ];
    argv.extend_from_slice(args);
    run_forge_cli_in(stub, &argv, Some(dir))
}

fn observe(stub: &StubEnv, dir: &Path, head: &str, state: Option<&str>, file: &str) -> CmdOutput {
    let mut args = vec![
        "observe",
        "7",
        "--expected-head",
        head,
        "--findings-file",
        file,
    ];
    match state {
        Some(tip) => args.extend(["--expected-state", tip]),
        None => args.push("--auto-state"),
    }
    loop_cmd(stub, dir, &args)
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

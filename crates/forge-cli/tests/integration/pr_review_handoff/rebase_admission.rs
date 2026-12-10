//! Handoff admission at a rebased reviewed head re-verifies every rebase that
//! leads to it from real git objects. A recorded rebase receipt is audit
//! evidence only: these records are hand-built with made-up proof facts, so
//! only the objects decide. The provider is stubbed.
use std::fs;
use std::path::Path;

use forge_cli::ops::pr_review_handoff::ReviewHandoff;
use forge_cli::ops::review_state::rebase::{self, RebaseProof, RebaseRequest};
use forge_cli::ops::review_state::{
    self, ReviewLoopState, ReviewStateChain, ReviewStatePayload, ReviewStateRecord,
};
use pretty_assertions::assert_eq;
use serde_json::Value;
use tempfile::TempDir;

use super::super::pr_review_handoff_sync::Repo;
use super::super::rebase_fixture::{Rebased, Shape, envelope, ledger, observe, rebased};
use super::super::support::{CmdOutput, StubEnv, parse_envelope, run_forge_cli_in};
use super::{assert_refusal, fixture, review, writable_ledger};

fn clean_state(head: &str) -> ReviewLoopState {
    review_state::observe_review_loop(None, head, &[])
        .unwrap()
        .state
}

fn state_of(record: &ReviewStateRecord) -> &ReviewLoopState {
    match &record.payload {
        ReviewStatePayload::ReviewLoop { state }
        | ReviewStatePayload::ReviewLoopRebase { state, .. } => state,
        _ => panic!("not a loop state"),
    }
}

fn append(
    records: &mut Vec<ReviewStateRecord>,
    head: &str,
    generation: u64,
    payload: ReviewStatePayload,
) {
    // Assignments are unowned; every loop record names its owner generation.
    let owned = !matches!(payload, ReviewStatePayload::ReviewHandoff { .. });
    let record = ReviewStateRecord::new(
        "acme/widgets",
        7,
        head,
        records.len() as u64,
        records.last().map(|r| r.record_digest.clone()),
        payload,
    )
    .unwrap();
    records.push(if owned {
        record.with_assignment_generation(Some(generation)).unwrap()
    } else {
        record
    });
}

/// Append a rebase record exactly as `apply` derives it, with a made-up
/// patch-id: read-back accepts it, so only admission can tell.
fn carry(repo: &Repo, records: &mut Vec<ReviewStateRecord>, to: &str, old: &str, new: &str) {
    let source = records
        .iter()
        .rev()
        .find(|r| !matches!(r.payload, ReviewStatePayload::ReviewHandoff { .. }))
        .unwrap();
    let request = RebaseRequest {
        from_record: source.record_digest.clone(),
        old_base: old.into(),
        new_base: new.into(),
    };
    let proof = RebaseProof {
        tree: repo.tree(to),
        patch_id: "0".repeat(40),
    };
    let chain = ReviewStateChain {
        records: records.clone(),
        tip_digest: records.last().map(|r| r.record_digest.clone()),
        ignored_stale_records: Vec::new(),
    };
    let transition =
        rebase::apply(&chain, to, chain.tip_digest.as_deref(), &request, &proof).unwrap();
    append(records, to, 1, transition.into_payload());
}

fn approved(head: &str) -> Value {
    let mut report = review(head, "pass");
    report["state"] = "APPROVED".into();
    report
}

/// The provider reports `head`, the target tip `base` and the given reviews.
fn provider(records: &[ReviewStateRecord], head: &str, base: &str, reviews: Vec<Value>) -> StubEnv {
    writable_ledger(fixture(head, records, reviews), records).env("PROVIDER_BASE", base)
}

fn gate(stub: &StubEnv, dir: &Path, head: &str) -> (CmdOutput, CmdOutput) {
    let global = [
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        "json",
    ];
    let mut check = global.to_vec();
    check.extend([
        "pr",
        "review-handoff",
        "check",
        "7",
        "--expected-head",
        head,
    ]);
    let mut merge = global.to_vec();
    merge.extend(["--dry-run", "pr", "merge", "7"]);
    (
        run_forge_cli_in(stub, &check, Some(dir)),
        run_forge_cli_in(stub, &merge, Some(dir)),
    )
}

fn assert_admitted(stub: &StubEnv, dir: &Path, head: &str) {
    let (check, merge) = gate(stub, dir, head);
    assert_eq!(check.code, 0, "{} {}", check.stdout, check.stderr);
    let data = &parse_envelope(&check.stdout)["data"];
    assert_eq!(data["status"], "reviewed");
    assert_eq!(data["approval"]["state"], "finally-approved");
    assert_eq!(merge.code, 0, "{} {}", merge.stdout, merge.stderr);
}

fn assert_not_carried(stub: &StubEnv, dir: &Path, head: &str, reason: &str) {
    let (check, merge) = gate(stub, dir, head);
    for output in [&check, &merge] {
        assert_refusal(output, 65, "awaiting_designated_review");
        assert!(
            output.stdout.contains(&format!("rebase_carry={reason}")),
            "{}",
            output.stdout
        );
    }
}

/// Provider calls of one admitted gate run (check, then merge).
fn admitted_calls(stub: &StubEnv, dir: &Path, head: &str) -> Vec<String> {
    let calls = stub.tempdir.path().join("calls.log");
    fs::write(&calls, "").unwrap();
    assert_admitted(stub, dir, head);
    let log = fs::read_to_string(&calls).unwrap();
    log.lines().map(str::to_owned).collect()
}

/// `git rebase main` of the reviewed head, then the rebase recorded through
/// the real observe path: the designated APPROVED review at the rebased head
/// is final against the moved target, with exactly the provider calls of an
/// unrebased admission (its one base read only changes shape).
#[test]
fn verified_rebase_reaches_final_approval_on_the_moved_target() {
    let s = rebased(Shape::Clean);
    let records = ledger(&s, clean_state(&s.old_head));
    let plain = provider(
        &records,
        &s.old_head,
        &s.old_base,
        vec![approved(&s.old_head)],
    );
    let unrebased = admitted_calls(&plain, s.repo.path(), &s.old_head);

    let stub = provider(
        &records,
        &s.new_head,
        &s.new_base,
        vec![approved(&s.new_head)],
    )
    .env("AGENT_SESSION_ID", "reviewer-session");
    let file = envelope(&stub, &records[1].record_digest, &s.old_base, &s.new_base);
    let tip = records[1].record_digest.clone();
    let recorded = observe(&stub, s.repo.path(), &s.new_head, Some(&tip), &file);
    assert_eq!(recorded.code, 0, "{} {}", recorded.stdout, recorded.stderr);
    let carried = admitted_calls(&stub, s.repo.path(), &s.new_head);

    let shape = |calls: &[String]| {
        calls
            .iter()
            .map(|c| c.replace(r#".base.sha + " " + .base.ref"#, ".base.sha"))
            .collect::<Vec<_>>()
    };
    assert_eq!(shape(&carried), shape(&unrebased));
}

#[test]
fn content_changing_rebase_record_is_refused_at_admission() {
    let s = rebased(Shape::Edited);
    let mut records = ledger(&s, clean_state(&s.old_head));
    carry(&s.repo, &mut records, &s.new_head, &s.old_base, &s.new_base);
    let stub = provider(
        &records,
        &s.new_head,
        &s.new_base,
        vec![approved(&s.new_head)],
    );
    assert_not_carried(&stub, s.repo.path(), &s.new_head, "tree-mismatch");
}

#[test]
fn approval_at_the_pre_rebase_head_is_not_a_candidate() {
    let s = rebased(Shape::Clean);
    let mut records = ledger(&s, clean_state(&s.old_head));
    carry(&s.repo, &mut records, &s.new_head, &s.old_base, &s.new_base);
    let stub = provider(
        &records,
        &s.new_head,
        &s.new_base,
        vec![approved(&s.old_head)],
    );
    let (check, _) = gate(&stub, s.repo.path(), &s.new_head);
    assert_refusal(&check, 65, "awaiting_designated_review");
    assert!(
        check
            .stdout
            .contains("passing review for the current head is missing"),
        "{}",
        check.stdout
    );
}

/// A forged rebase cannot hide behind a scope refresh and a later plain
/// observation, nor behind an unchanged target base.
#[test]
fn forged_rebase_behind_a_refresh_or_an_unchanged_base_is_refused() {
    // Moved target: refresh the assignment to it, then observe the head plainly.
    let s = rebased(Shape::Edited);
    let mut records = ledger(&s, clean_state(&s.old_head));
    carry(&s.repo, &mut records, &s.new_head, &s.old_base, &s.new_base);
    let ReviewStatePayload::ReviewHandoff { handoff } = &records[0].payload else {
        unreachable!()
    };
    let refreshed = ReviewHandoff {
        base_sha: s.new_base.clone(),
        assigned_head: s.new_head.clone(),
        assignment_generation: 2,
        ..handoff.clone()
    };
    let carried = state_of(records.last().unwrap()).clone();
    append(
        &mut records,
        &s.new_head,
        2,
        ReviewStatePayload::ReviewHandoff { handoff: refreshed },
    );
    append(
        &mut records,
        &s.new_head,
        2,
        ReviewStatePayload::ReviewLoop { state: carried },
    );
    let stub = provider(
        &records,
        &s.new_head,
        &s.new_base,
        vec![approved(&s.new_head)],
    )
    .env("AGENT_REVIEW_ASSIGNMENT_GENERATION", "2");
    assert_not_carried(&stub, s.repo.path(), &s.new_head, "tree-mismatch");

    // Unchanged target: the injected head re-parented on the reviewed base.
    let s = rebased(Shape::Clean);
    fs::write(s.repo.path().join("injected.txt"), "unreviewed\n").unwrap();
    s.repo.git(&["add", "injected.txt"]);
    let tree = s.repo.git(&["write-tree"]);
    let forged = s
        .repo
        .git(&["commit-tree", &tree, "-p", &s.old_base, "-m", "feature"]);
    let mut records = ledger(&s, clean_state(&s.old_head));
    carry(&s.repo, &mut records, &forged, &s.old_base, &s.old_base);
    let stub = provider(&records, &forged, &s.old_base, vec![approved(&forged)]);
    assert_not_carried(&stub, s.repo.path(), &forged, "tree-mismatch");
}

/// The target moves again and the carried head is rebased onto it.
fn chained(first: Shape) -> (Rebased, String, String) {
    let s = rebased(first);
    s.repo.git(&["checkout", "-q", "main"]);
    let second_base = s.repo.commit("later.txt", "later\n");
    s.repo.git(&["checkout", "-q", "feat"]);
    s.repo.git(&["rebase", "-q", "main"]);
    let second_head = s.repo.git(&["rev-parse", "HEAD"]);
    (s, second_base, second_head)
}

#[test]
fn every_link_of_a_chained_rebase_is_re_verified() {
    for (first, admitted) in [(Shape::Clean, true), (Shape::Edited, false)] {
        let (s, second_base, second_head) = chained(first);
        let mut records = ledger(&s, clean_state(&s.old_head));
        carry(&s.repo, &mut records, &s.new_head, &s.old_base, &s.new_base);
        carry(
            &s.repo,
            &mut records,
            &second_head,
            &s.new_base,
            &second_base,
        );
        let stub = provider(
            &records,
            &second_head,
            &second_base,
            vec![approved(&second_head)],
        );
        if admitted {
            assert_admitted(&stub, s.repo.path(), &second_head);
        } else {
            assert_not_carried(&stub, s.repo.path(), &second_head, "tree-mismatch");
        }
    }

    // A head observed as a repair round ends the lineage: an earlier rebase is
    // history of an older review, and the strict assigned base applies again.
    let s = rebased(Shape::Edited);
    let mut records = ledger(&s, clean_state(&s.old_head));
    carry(&s.repo, &mut records, &s.new_head, &s.old_base, &s.new_base);
    let repaired = s.repo.commit("feature.txt", "repaired\n");
    let observed =
        review_state::observe_review_loop(Some(state_of(records.last().unwrap())), &repaired, &[])
            .unwrap()
            .state;
    append(
        &mut records,
        &repaired,
        1,
        ReviewStatePayload::ReviewLoop { state: observed },
    );
    let stub = provider(
        &records,
        &repaired,
        &s.reviewed_base,
        vec![approved(&repaired)],
    );
    assert_admitted(&stub, s.repo.path(), &repaired);
}

/// The target moves again and `head` is base-sync merged with it.
fn synced(repo: &Repo, head: &str) -> (String, String) {
    repo.git(&["checkout", "-q", "main"]);
    let target = repo.commit("later.txt", "later\n");
    repo.git(&["checkout", "-q", "--detach", head]);
    repo.git(&["merge", "-q", "--no-edit", "main"]);
    (target, repo.git(&["rev-parse", "HEAD"]))
}

/// The gate at a sync merge of a rebased head: its sync carry-over is
/// recorded by the check, then the merge gate admits it.
fn assert_synced(stub: &StubEnv, dir: &Path, head: &str) -> Vec<String> {
    let calls = stub.tempdir.path().join("calls.log");
    fs::write(&calls, "").unwrap();
    let (check, merge) = gate(stub, dir, head);
    assert_eq!(check.code, 0, "{} {}", check.stdout, check.stderr);
    let data = &parse_envelope(&check.stdout)["data"];
    assert_eq!(data["status"], "reviewed");
    assert_eq!(data["sync_carry_over"]["head"], head);
    assert_eq!(merge.code, 0, "{} {}", merge.stdout, merge.stderr);
    let log = fs::read_to_string(&calls).unwrap();
    log.lines().map(str::to_owned).collect()
}

/// A base-sync merge of a rebased head carries the PASS only after the rebase
/// links behind the reviewed head are re-verified, and it reuses their one
/// base scope read: the same provider calls as a sync without a rebase.
#[test]
fn sync_merge_after_a_rebase_re_verifies_the_rebase() {
    let s = rebased(Shape::Clean);
    let records = ledger(&s, clean_state(&s.old_head));
    let (target, merged) = synced(&s.repo, &s.old_head);
    let plain = provider(&records, &merged, &target, vec![approved(&s.old_head)]);
    let unrebased = assert_synced(&plain, s.repo.path(), &merged);

    for (shape, admitted) in [(Shape::Clean, true), (Shape::Edited, false)] {
        let s = rebased(shape);
        let mut records = ledger(&s, clean_state(&s.old_head));
        carry(&s.repo, &mut records, &s.new_head, &s.old_base, &s.new_base);
        let (target, merged) = synced(&s.repo, &s.new_head);
        let stub = provider(&records, &merged, &target, vec![approved(&s.new_head)]);
        if admitted {
            let carried = assert_synced(&stub, s.repo.path(), &merged);
            assert_eq!(carried, unrebased);
        } else {
            assert_not_carried(&stub, s.repo.path(), &merged, "tree-mismatch");
            let (check, _) = gate(&stub, s.repo.path(), &merged);
            assert!(check.stdout.contains("repair round"), "{}", check.stdout);
        }
    }
}

#[test]
fn rebase_admission_fails_closed_without_objects_or_on_a_retarget() {
    let s = rebased(Shape::Clean);
    let mut records = ledger(&s, clean_state(&s.old_head));
    carry(&s.repo, &mut records, &s.new_head, &s.old_base, &s.new_base);

    // A checkout that has the rebased head but never fetched the reviewed one.
    let fetched = Repo {
        dir: TempDir::new().unwrap(),
    };
    let source = s.repo.path().to_string_lossy().into_owned();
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
    fetched.git(&["remote", "remove", "origin"]);
    let stub = provider(
        &records,
        &s.new_head,
        &s.new_base,
        vec![approved(&s.new_head)],
    );
    assert_not_carried(&stub, fetched.path(), &s.new_head, "head-unavailable");
    let (check, _) = gate(&stub, fetched.path(), &s.new_head);
    assert!(
        check
            .stdout
            .contains(&format!("git fetch origin {} {}", s.old_head, s.new_head)),
        "{}",
        check.stdout
    );

    let retargeted = provider(
        &records,
        &s.new_head,
        &s.new_base,
        vec![approved(&s.new_head)],
    )
    .env("PROVIDER_BASE_REF", "side");
    assert_not_carried(&retargeted, s.repo.path(), &s.new_head, "base-ref-changed");
}

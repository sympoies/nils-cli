//! Real git fixtures for a review-loop rebase, shared by the ledger transition
//! tests and the handoff admission tests. Every commit, tree and ancestry fact
//! is a real object in a throwaway repository.
use std::fs;
use std::path::Path;

use forge_cli::ops::pr_review_handoff::ReviewHandoff;
use forge_cli::ops::review_state::{
    self, ReviewFindingObservation, ReviewLoopState, ReviewStatePayload, ReviewStateRecord,
};
use serde_json::json;
use tempfile::TempDir;

use super::pr_review_handoff_sync::Repo;
use super::support::{CmdOutput, StubEnv, run_forge_cli_in};

pub(super) const SCHEMA: &str = "forge-cli.review-loop-rebase.v1";

#[derive(Clone, Copy)]
pub(super) enum Shape {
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
pub(super) struct Rebased {
    pub(super) repo: Repo,
    /// The base the ledger's assignment recorded when the head was reviewed.
    pub(super) reviewed_base: String,
    pub(super) old_base: String,
    pub(super) old_head: String,
    pub(super) new_base: String,
    pub(super) new_head: String,
}

pub(super) fn rebased(shape: Shape) -> Rebased {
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

pub(super) fn reviewed_state(head: &str, findings: &[ReviewFindingObservation]) -> ReviewLoopState {
    let mut state = review_state::observe_review_loop(None, head, findings)
        .unwrap()
        .state;
    // The reported ledger: every repair round is already spent.
    state.round = state.budget.max_repair_rounds;
    state
}

/// The designated assignment at the reviewed head, then its ledger state.
pub(super) fn ledger(s: &Rebased, state: ReviewLoopState) -> Vec<ReviewStateRecord> {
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

pub(super) fn envelope(
    stub: &StubEnv,
    from_record: &str,
    old_base: &str,
    new_base: &str,
) -> String {
    let body = json!({
        "schema_version": SCHEMA,
        "rebase": {"from_record": from_record, "old_base": old_base, "new_base": new_base},
    });
    let path = stub.tempdir.path().join("rebase.json");
    fs::write(&path, body.to_string()).unwrap();
    path.to_string_lossy().into_owned()
}

pub(super) fn loop_cmd(stub: &StubEnv, dir: &Path, args: &[&str]) -> CmdOutput {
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

pub(super) fn observe(
    stub: &StubEnv,
    dir: &Path,
    head: &str,
    state: Option<&str>,
    file: &str,
) -> CmdOutput {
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

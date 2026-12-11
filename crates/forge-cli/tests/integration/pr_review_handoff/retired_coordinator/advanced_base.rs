//! Recovery against a locally cached default branch that has advanced.
use super::*;
use nils_test_support::fixture::Fixture;
use pretty_assertions::assert_eq;

fn git(repo: &Fixture, args: &[&str]) -> String {
    let output = repo
        .git_command(&repo.temp_dir().join("repo"))
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn recover(
    advance_file: &str,
    changed_head: bool,
) -> (super::super::super::support::CmdOutput, StubEnv) {
    recover_with_provider_drift(advance_file, changed_head, None)
}

/// With `provider_drift`, the provider base is an intermediate default-branch
/// commit and the cached tip is one commit further, touching that file.
fn recover_with_provider_drift(
    advance_file: &str,
    changed_head: bool,
    provider_drift: Option<&str>,
) -> (super::super::super::support::CmdOutput, StubEnv) {
    let repo = Fixture::new();
    let path = repo.temp_dir().join("repo");
    fs::create_dir(&path).unwrap();
    git(&repo, &["init", "-q"]);
    let digest = review_state::sha256_digest(b"successor-session");
    fs::write(
        path.join(".forge-cli.toml"),
        format!("[review_handoff]\nsupervisors = [\"{digest}\"]\nstale_after = \"2h\"\n"),
    )
    .unwrap();
    fs::write(path.join("pr.txt"), "base\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "base"]);
    let base = git(&repo, &["rev-parse", "HEAD"]);
    fs::write(path.join("pr.txt"), "pr change\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "pr"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["checkout", "-q", "--detach", &base]);
    fs::write(path.join(advance_file), "default branch change\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "advance default"]);
    let base = if let Some(drift_file) = provider_drift {
        let provider_base = git(&repo, &["rev-parse", "HEAD"]);
        fs::write(path.join(drift_file), "later default branch change\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "advance default again"]);
        provider_base
    } else {
        base
    };
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/widgets.git",
        ],
    );
    git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let mut handoff = retired_coordinator_handoff();
    handoff.base_sha = base.clone();
    handoff.assigned_head = head.clone();
    let seeded = vec![
        ReviewStateRecord::new(
            "acme/widgets",
            7,
            &head,
            0,
            None,
            ReviewStatePayload::ReviewHandoff { handoff },
        )
        .unwrap(),
    ];
    let tip = seeded[0].record_digest.clone();
    let stub = writable_ledger(
        coordinator_board(fixture(&head, &seeded, vec![]), "stopped", ""),
        &seeded,
    );
    let expected_head = if changed_head { OLD } else { &head };
    let args = [
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        "json",
        "pr",
        "review-handoff",
        "recover",
        "7",
        "--expected-head",
        expected_head,
        "--expected-state",
        &tip,
        "--base-sha",
        &base,
        "--reason",
        "coordinator-retired",
    ];
    let out = super::super::super::support::run_forge_cli_in_with_env(
        &stub,
        &args,
        Some(&path),
        &[("PROVIDER_BASE", &base), ("PROVIDER_BASE_REF", "main")],
    );
    (out, stub)
}

#[test]
fn advanced_disjoint_base_rebinds_retired_coordinator() {
    let (out, stub) = recover("unrelated.txt", false);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let saved: Vec<String> =
        serde_json::from_str(&fs::read_to_string(stub.tempdir.path().join("ledger.json")).unwrap())
            .unwrap();
    let chain =
        review_state::parse_chain(saved.iter().map(String::as_str), "acme/widgets", 7).unwrap();
    let ReviewStatePayload::ReviewHandoff { handoff } = &chain.records.last().unwrap().payload
    else {
        panic!("expected handoff")
    };
    assert_eq!(
        handoff.coordinator_digest,
        review_state::sha256_digest(b"successor-session")
    );
}

#[test]
fn advanced_disjoint_base_still_refuses_changed_head() {
    let (out, _) = recover("unrelated.txt", true);
    assert_refusal(&out, 65, "review_state_conflict");
}

#[test]
fn advanced_base_touching_pr_file_rebinds() {
    let (out, _) = recover("pr.txt", false);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
}

#[test]
fn provider_base_behind_cache_with_disjoint_drift_rebinds() {
    let (out, _) = recover_with_provider_drift("journal.txt", false, Some("journal2.txt"));
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
}

#[test]
fn provider_base_behind_cache_with_conflicting_drift_is_refused() {
    let (out, _) = recover_with_provider_drift("journal.txt", false, Some("pr.txt"));
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    let error = parse_envelope(&out.stdout)["error"].clone();
    assert_eq!(
        error["details"]["prerequisite"],
        "provider_base_behind_cache"
    );
}

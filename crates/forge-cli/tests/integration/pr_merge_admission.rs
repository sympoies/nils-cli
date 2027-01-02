use super::pr_merge::{github_merge_stub_full, make_github_repo};
use super::support::{StubEnv, parse_envelope, run_forge_cli_in};
use pretty_assertions::assert_eq;

#[test]
fn newly_required_queue_controls_the_admitted_method_and_mutation() {
    let repo = make_github_repo(None);
    let stub = StubEnv::new();
    let seen = stub.tempdir.path().join("policy-read");
    let extra = format!(
        r#"      *"ForgeMergePolicy"*)
        if [ -f {seen} ]; then queue='{{"configuration":{{"mergeMethod":"REBASE"}}}}'; else touch {seen}; queue=null; fi
        echo '{{"data":{{"repository":{{"mergeQueue":'"$queue"',"issues":{{"nodes":[]}},"pullRequest":{{"id":"PR7","isInMergeQueue":false,"state":"OPEN"}}}}}}}}' ;;
      *"ForgeEnqueuePullRequest"*"pullRequestId=PR7"*"expectedHeadOid=head123"*) echo '{{"data":{{"enqueuePullRequest":{{"mergeQueueEntry":{{"state":"QUEUED"}}}}}}}}' ;;
      *"ForgeMergeQueuePoll"*) echo '{{"data":{{"repository":{{"pullRequest":{{"state":"MERGED","mergeCommit":{{"oid":"landed"}}}}}}}}}}' ;;"#,
        seen = seen.display()
    );
    let body = github_merge_stub_full(
        &stub,
        "",
        "",
        true,
        None,
        r#"[{"name":"build","state":"SUCCESS","bucket":"pass","required":true}]"#,
        "null",
        &extra,
    );
    let stub = stub.gh_gate_stub(&body);
    let out = run_forge_cli_in(
        &stub,
        &[
            "--provider",
            "github",
            "--format",
            "json",
            "pr",
            "merge",
            "7",
            "--review-convergence=false",
        ],
        Some(&repo.path().join("repo")),
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["method"], "rebase");
    assert_eq!(data["merge_sha"], "landed");
    assert_eq!(data["merge_queue"], true);
    assert!(!stub.tempdir.path().join("github-merged").exists());
}

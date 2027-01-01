//! GitHub integration refusals must stop a verdict. Fake providers only.

use pretty_assertions::assert_eq;

use super::support::{StubEnv, parse_envelope, run_forge_cli};

const DENIED_MERGE_COMMIT: &str =
    "GraphQL: Resource not accessible by integration (repository.pullRequest.mergeCommit)";
const DENIED_ROLLUP: &str = "GraphQL: Resource not accessible by integration (repository.pullRequest.statusCheckRollup.nodes.0.commit.statusCheckRollup)";
const DENIED_PROTECTION: &str = "gh: Resource not accessible by integration (HTTP 403)";

fn run(stub: &StubEnv, args: &[&str]) -> (i32, serde_json::Value) {
    let mut argv = vec![
        "--provider",
        "github",
        "--repo",
        "example/project",
        "--format",
        "json",
    ];
    argv.extend_from_slice(args);
    let out = run_forge_cli(stub, &argv);
    (out.code, parse_envelope(&out.stdout))
}

fn assert_permission_error(code: i32, env: &serde_json::Value, field: &str, hint: &str) {
    assert_eq!(code, 65, "{env}");
    assert_eq!(env["ok"], false);
    assert_eq!(env["error"]["code"], "github_permission_denied");
    let message = env["error"]["message"].as_str().unwrap();
    assert!(message.contains(field), "{message}");
    assert!(message.contains(hint), "{message}");
    assert!(!message.contains("contents: read"), "{message}");
}

#[test]
fn pr_view_names_the_inaccessible_merge_commit_field() {
    let stub = StubEnv::new().gh_stub(&format!(
        "#!/bin/sh\necho '{DENIED_MERGE_COMMIT}' >&2\nexit 1\n"
    ));
    let (code, env) = run(&stub, &["pr", "view", "7"]);
    assert_permission_error(
        code,
        &env,
        "repository.pullRequest.mergeCommit",
        "permission is unknown",
    );
}

#[test]
fn pr_checks_never_infers_a_required_check_from_an_unreadable_rollup() {
    let stub = StubEnv::new().gh_stub(&format!(
        r#"#!/bin/sh
case "$1 $2" in
  "pr checks") echo '{DENIED_ROLLUP}' >&2; exit 1;;
  "pr view")
    case " $* " in
      *" headRefOid,statusCheckRollup "*) echo '{DENIED_ROLLUP}' >&2; exit 1;;
      *) echo '{{"headRefOid":"abc123"}}';;
    esac;;
  "api repos/example/project/commits/abc123/check-runs?per_page=100") echo '{{"total_count":0,"check_runs":[]}}';;
  "api repos/example/project/commits/abc123/status?per_page=100") echo '{{"statuses":[]}}';;
  *) echo "unexpected: $*" >&2; exit 99;;
esac
"#
    ));
    let (code, env) = run(&stub, &["pr", "checks", "7"]);
    assert_permission_error(code, &env, "statusCheckRollup", "permission is unknown");
    let (code, env) = run(&stub, &["pr", "checks", "7", "--required-only=false"]);
    assert_permission_error(code, &env, "statusCheckRollup", "permission is unknown");
}

/// Gate path shared by `pr wait-checks` and `pr merge`: the required set is
/// read from branch protection, and a denied read must not become a verdict.
fn gate_stub(graphql: &str, rules: &str) -> StubEnv {
    StubEnv::new().gh_stub(&format!(
        r#"#!/bin/sh
case "$1 $2" in
  "pr view") echo '{{"headRefOid":"abc123","baseRefName":"main","url":"https://github.com/example/project/pull/7"}}';;
  "api repos/example/project/commits/abc123/check-runs?per_page=100") echo '{{"total_count":0,"check_runs":[]}}';;
  "api repos/example/project/commits/abc123/status?per_page=100") echo '{{"total_count":0,"statuses":[]}}';;
  "api graphql") {graphql};;
  "api repos/example/project/rules/branches/main?per_page=100") {rules};;
  *) echo "unexpected: $*" >&2; exit 99;;
esac
"#
    ))
}

fn wait(stub: &StubEnv) -> (i32, serde_json::Value) {
    run(
        stub,
        &[
            "pr",
            "wait-checks",
            "7",
            "--interval",
            "10ms",
            "--timeout",
            "20s",
        ],
    )
}

#[test]
fn wait_checks_fails_on_a_denied_branch_protection_read() {
    let stub = gate_stub(
        &format!("echo '{DENIED_PROTECTION}' >&2; exit 1"),
        "echo '[]'",
    );
    let (code, env) = wait(&stub);
    assert_permission_error(code, &env, "branch protection", "permission is unknown");
}

#[test]
fn wait_checks_fails_on_a_denied_ruleset_read() {
    let stub = gate_stub(
        r#"echo '{"data":{"repository":{"ref":{"branchProtectionRule":null}}}}'"#,
        &format!("echo '{DENIED_PROTECTION}' >&2; exit 1"),
    );
    let (code, env) = wait(&stub);
    assert_permission_error(code, &env, "branch rules", "metadata: read");
}

const VIEW_JSON: &str = r#"{"number":7,"url":"https://github.com/example/project/pull/7","state":"OPEN","isDraft":false,"title":"t","headRefName":"feat/x","baseRefName":"main","mergeable":"MERGEABLE","mergedAt":null,"mergeCommit":null,"labels":[]}"#;

fn view_stub(graphql: &str) -> StubEnv {
    StubEnv::new().gh_stub(&format!(
        "#!/bin/sh\ncase \"$1 $2\" in\n  \"pr view\") echo '{VIEW_JSON}';;\n  \"api graphql\") {graphql};;\n  *) echo \"unexpected: $*\" >&2; exit 99;;\nesac\n"
    ))
}

#[test]
fn pr_view_names_the_merge_commit_field_denied_in_the_lifecycle_read() {
    let stub = view_stub(&format!("echo '{DENIED_MERGE_COMMIT}' >&2; exit 1"));
    let (code, env) = run(&stub, &["pr", "view", "7"]);
    assert_permission_error(
        code,
        &env,
        "repository.pullRequest.mergeCommit",
        "permission is unknown",
    );
}

#[test]
fn readable_fields_keep_their_results() {
    let stub = view_stub(
        r#"echo '{"data":{"repository":{"pullRequest":{"state":"OPEN","mergeCommit":null,"headRefOid":"abc","ready":{"nodes":[]}}}}}'"#,
    );
    let (code, env) = run(&stub, &["pr", "view", "7"]);
    assert_eq!(code, 0, "{env}");
    assert_eq!(env["ok"], true);
    assert_eq!(env["data"]["number"], 7);
}

fn fallback_stub(failed: &str, reason: &str) -> StubEnv {
    StubEnv::new().gh_stub(&format!(
        r#"#!/bin/sh
case "$1 $2" in
  "pr checks") echo '{DENIED_ROLLUP}' >&2; exit 1;;
  "{failed}") echo '{reason}' >&2; exit 1;;
  "pr view") echo '{{"headRefOid":"abc123"}}';;
  "api repos/example/project/commits/abc123/check-runs?per_page=100") echo '{{"check_runs":[]}}';;
  *) exit 99;;
esac
"#
    ))
}

#[test]
fn fallback_refusals_name_the_failed_read() {
    for (call, field, hint) in [
        (
            "api repos/example/project/commits/abc123/check-runs?per_page=100",
            "check runs",
            "checks: read",
        ),
        (
            "api repos/example/project/commits/abc123/status?per_page=100",
            "commit statuses",
            "commit statuses: read",
        ),
        ("pr view", "headRefOid", "permission is unknown"),
    ] {
        let stub = fallback_stub(call, &format!("{DENIED_PROTECTION} private-diagnostic"));
        let (code, env) = run(&stub, &["pr", "checks", "7"]);
        assert_permission_error(code, &env, field, hint);
        assert!(!env.to_string().contains("private-diagnostic"));
    }
}

#[test]
fn fallback_preserves_the_rate_limit_code() {
    let stub = fallback_stub(
        "api repos/example/project/commits/abc123/check-runs?per_page=100",
        "gh: API rate limit exceeded (HTTP 403)",
    );
    let (code, env) = run(&stub, &["pr", "checks", "7"]);
    assert_eq!(code, 69, "{env}");
    assert_eq!(env["error"]["code"], "backend_rate_limited");
}

#[test]
fn merge_stops_before_mutation_when_workflow_runs_are_denied() {
    use super::pr_merge::{github_merge_stub, make_github_repo};
    let repo = make_github_repo(None);
    let stub = StubEnv::new();
    let merged = stub.tempdir.path().join("github-merged");
    let body = github_merge_stub(&stub, "", "", true).replace(
        "case \"$1 $2\" in",
        r#"case "$1 $2" in
  "api repos/"*/actions/runs*) echo 'gh: Resource not accessible by integration (HTTP 403)' >&2; exit 1;;"#,
    );
    let stub = stub.gh_gate_stub(&body);
    let out = super::support::run_forge_cli_in(
        &stub,
        &[
            "--provider",
            "github",
            "--format",
            "json",
            "pr",
            "merge",
            "7",
            "--expected-head",
            "head123",
        ],
        Some(&repo.path().join("repo")),
    );
    assert!(!merged.exists(), "merge request sent");
    assert_permission_error(
        out.code,
        &parse_envelope(&out.stdout),
        "workflow runs",
        "actions: read",
    );
}

#[test]
fn empty_rollup_cannot_hide_a_denied_workflow_read() {
    let stub = StubEnv::new().gh_stub(r#"#!/bin/sh
case "$1 $2" in
  "pr checks") echo '[]';;
  "pr view") echo '{"headRefOid":"abc123","baseRefName":"main","url":"https://github.com/example/project/pull/7"}';;
  "api repos/"*/actions/runs*) echo 'gh: Resource not accessible by integration (HTTP 403)' >&2; exit 1;;
  *) exit 99;;
esac
"#);
    let (code, env) = run(&stub, &["pr", "checks", "7"]);
    assert_permission_error(code, &env, "workflow runs", "actions: read");
}

#[test]
fn failed_checks_call_cannot_use_partial_stdout_as_a_verdict() {
    let stub = StubEnv::new().gh_stub(
        r#"#!/bin/sh
echo '[]'
echo 'GraphQL: Resource not accessible by integration (repository.pullRequest.otherField)' >&2
exit 1
"#,
    );
    let (code, env) = run(&stub, &["pr", "checks", "7"]);
    assert_permission_error(
        code,
        &env,
        "repository.pullRequest.otherField",
        "permission is unknown",
    );
}

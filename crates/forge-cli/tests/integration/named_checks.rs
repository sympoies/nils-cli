use super::super::support::{check_gate_fixture::without_review_policy, run_forge_cli};
use super::*;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const WORKFLOWS: &str = r#"{"workflow_runs":[
    {"check_suite_id":101,"workflow_id":1,"event":"pull_request","status":"completed"},
    {"check_suite_id":102,"workflow_id":2,"event":"pull_request","status":"completed"},
    {"check_suite_id":103,"workflow_id":1,"event":"pull_request","status":"completed"}
]}"#;

fn merge(config: &str, runs: Value, required: Value, expected: Option<&str>) {
    // The working tree omits the base's requirements.
    let repo = make_github_repo(None);
    let stub = StubEnv::new();
    let merged = stub.tempdir.path().join("github-merged");
    let base = json!({"data":{"repository":{"object":{"text":config}}}});
    let policy = json!({"data":{"repository":{"ref":{"branchProtectionRule":{
        "requiredStatusChecks":required
    }}}}});
    let graphql = format!(
        r#"
      *"refs/heads/main:.forge-cli.toml"*) printf '%s\n' '{base}' ;;
      *"ForgeCheckRequirements"*) printf '%s\n' '{policy}' ;;"#
    );
    let rest = format!(
        r#"
  "api repos/acme/widgets/commits/head123/check-runs?"*) echo '{{"check_runs":{runs}}}' ;;
  "api repos/acme/widgets/commits/head123/status?"*) echo '{{"statuses":[]}}' ;;
  "api repos/acme/widgets/rules/branches/"*) echo '[]' ;;
  "api repos/acme/widgets/actions/runs?"*) echo '{WORKFLOWS}' ;;
  "api graphql")"#
    );
    let body = github_merge_stub_full(&stub, "", "", true, None, "[]", NO_MERGE_POLICY, &graphql)
        .replace(r#""api graphql")"#, &rest);
    let stub = stub.gh_stub(&without_review_policy(&body));
    let out = run_github_merge(&stub, &repo.path().join("repo"), &[]);
    let envelope = parse_envelope(&out.stdout);
    if let Some(code) = expected {
        assert_eq!(
            envelope["error"]["code"], code,
            "base requirement must block merge: {envelope}"
        );
    } else {
        assert_eq!(out.code, 0, "{envelope}");
    }
    assert_eq!(merged.exists(), expected.is_none());
}

const CONFIG: &str = "[checks]\nrequired = [\"build\", \"lint\"]";

#[test]
fn merge_requires_configured_names() {
    for (result, error) in [
        ("failure", "checks_failed"),
        ("queued", "checks_pending"),
        ("missing", "checks_pending"),
    ] {
        let mut runs = vec![json!({"name":"build","status":"completed","conclusion":"success"})];
        if result != "missing" {
            runs.push(
                json!({"name":"lint","status":if result=="queued" {"queued"} else {"completed"},
                "conclusion":(result=="failure").then_some(result)}),
            );
        }
        merge(CONFIG, json!(runs), json!([]), Some(error));
    }
}

#[test]
fn named_checks_use_latest_runs_and_keep_provider_requirements() {
    let runs = json!([
        {"id":3,"name":"build","app":{"id":1},"check_suite":{"id":103},"status":"completed","conclusion":"success"},
        {"id":1,"name":"build","app":{"id":1},"check_suite":{"id":101},"status":"completed","conclusion":"failure"},
        {"name":"lint","status":"completed","conclusion":"success"},
        {"name":"extra","status":"completed","conclusion":"failure"}
    ]);
    merge(CONFIG, runs.clone(), json!([]), None);
    merge(
        CONFIG,
        runs,
        json!([{"context":"extra"}]),
        Some("checks_failed"),
    );
}

#[test]
fn non_table_checks_cannot_disable_the_gate() {
    for config in ["checks = [\"build\"]", "[[checks]]\nrequired = [\"build\"]"] {
        merge(
            config,
            json!([{"name":"build","status":"completed","conclusion":"failure"}]),
            json!([]),
            Some("invalid_required_checks_config"),
        );
    }
}

fn different_workflows() -> Value {
    json!([
        {"id":1,"name":"build","app":{"id":15368},"check_suite":{"id":101},
         "started_at":"2026-12-22T14:10:00Z","status":"completed","conclusion":"failure"},
        {"id":2,"name":"build","app":{"id":15368},"check_suite":{"id":102},
         "started_at":"2026-12-22T14:11:00Z","status":"completed","conclusion":"success"}
    ])
}

#[test]
fn named_build_requires_both_workflows() {
    merge(
        "[checks]\nrequired = [\"build\"]",
        different_workflows(),
        json!([]),
        Some("checks_failed"),
    );
}

#[test]
fn named_build_requires_every_job_in_one_suite() {
    let mut runs = different_workflows();
    runs[1]["check_suite"]["id"] = json!(101);
    merge(
        "[checks]\nrequired = [\"build\"]",
        runs,
        json!([]),
        Some("checks_failed"),
    );
}

#[test]
fn visible_build_failure_survives_another_workflows_success() {
    let runs = different_workflows();
    let stub = StubEnv::new().gh_stub(&format!(
        r#"#!/bin/sh
case "$*" in
  "pr view"*) echo '{{"headRefOid":"head123","baseRefName":"main","url":"https://github.com/acme/widgets/pull/7"}}' ;;
  *ForgeCheckRequirements*) echo '{{"data":{{"repository":{{"ref":{{"branchProtectionRule":null}}}}}}}}' ;;
  *"/check-runs?"*) echo '{{"check_runs":{runs}}}' ;;
  *"/status?"*) echo '{{"statuses":[]}}' ;;
  *"/rules/branches/"*) echo '[]' ;;
  *"/actions/runs?"*) echo '{WORKFLOWS}' ;;
  *) exit 99 ;;
esac
"#
    ));
    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "wait-checks",
            "7",
            "--interval",
            "10ms",
            "--timeout",
            "2s",
        ],
    );
    assert_eq!(out.code, 1, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "checks_failed"
    );
}

#[test]
fn invalid_check_names_cannot_disable_the_gate() {
    for value in ["[]", "false", r#"[" "]"#, r#"["lint", 42]"#] {
        merge(
            &format!("[checks]\nrequired = {value}"),
            json!([]),
            json!([]),
            Some("invalid_required_checks_config"),
        );
    }
}

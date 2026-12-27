use super::*;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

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
  "api repos/acme/widgets/actions/runs?"*) echo '{{"workflow_runs":[]}}' ;;
  "api graphql")"#
    );
    let body = github_merge_stub_full(&stub, "", "", true, None, "[]", NO_MERGE_POLICY, &graphql)
        .replace(r#""api graphql")"#, &rest);
    let stub = stub.gh_stub(&body);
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
        {"id":3,"name":"build","app":{"id":1},"status":"completed","conclusion":"success"},
        {"id":1,"name":"build","app":{"id":1},"status":"completed","conclusion":"failure"},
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

//! Exercise issue and pull request label history through the CLI with a fake GitHub backend.

use std::fs;

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::support::{CmdOutput, StubEnv, parse_envelope, run_forge_cli};

const GH: &str = r#"#!/bin/sh
case "$1 $2" in
  "api user") echo '{"login":"account-a"}'; exit 0 ;;
  "api rate_limit")
    test "$GH_TOKEN" = fixture-value || exit 97
    echo probe >> calls
    echo '{"resources":{"graphql":{"limit":5000,"remaining":4900,"reset":1900000000}}}'
    exit 0 ;;
  "api graphql")
    if [ "$FORGE_IDENTITY_PRINCIPAL" = background ]; then
      test "$GH_TOKEN" = fixture-value || exit 97
    fi ;;
  *) exit 97 ;;
esac
case "$*" in
  *"owner=sandbox"*"name=widget"*"number=42"*"issueOrPullRequest("*"... on Issue "*"LABELED_EVENT, UNLABELED_EVENT"*"... on PullRequest "*"LABELED_EVENT, UNLABELED_EVENT"*) ;;
  *) exit 97 ;;
esac
case "$*" in
  *"after=next"*)
    if [ -n "$FAILURE" ]; then echo "$FAILURE" >&2; exit 1; fi
    cat page-two; exit ;;
  *"after="*) exit 97 ;;
esac
echo first >> calls
cat <<'JSON'
{"data":{"repository":{"issueOrPullRequest":{"timelineItems":{"nodes":[
  {"__typename":"UnlabeledEvent","actor":{"login":"reviewer"},"label":{"name":"hold"},"created_at":"2030-01-03T00:00:00Z"},
  {"__typename":"LabeledEvent","actor":null,"label":{"name":"hold later"},"created_at":"2030-01-02T00:00:00Z"}
],"page_info":{"has_next_page":true,"end_cursor":"next"}}}}}}
JSON
"#;

const LAST: &str = r#"{"data":{"repository":{"issueOrPullRequest":{"timelineItems":{"nodes":[
  {"__typename":"LabeledEvent","actor":{"login":"triage"},"label":{"name":"hold"},"created_at":"2030-01-01T00:00:00Z"}
],"page_info":{"has_next_page":false}}}}}}"#;

fn fixture(second: &str) -> StubEnv {
    let stub = StubEnv::new().gh_stub(GH);
    fs::write(stub.tempdir.path().join("page-two"), second).unwrap();
    stub
}

fn run(stub: &StubEnv, provider: &str, extra: &[&str]) -> CmdOutput {
    let mut args = vec![
        "--provider",
        provider,
        "--repo",
        "sandbox/widget",
        "--format",
        "json",
        "issue",
        "label-events",
        "42",
    ];
    args.extend_from_slice(extra);
    run_forge_cli(stub, &args)
}

#[test]
fn merges_pages_in_time_order_and_filters_by_exact_label() {
    let stub = fixture(LAST);
    let added = json!({"event":"labeled","label":"hold","actor":"triage","created_at":"2030-01-01T00:00:00Z"});
    let other = json!({"event":"labeled","label":"hold later","actor":null,"created_at":"2030-01-02T00:00:00Z"});
    let removed = json!({"event":"unlabeled","label":"hold","actor":"reviewer","created_at":"2030-01-03T00:00:00Z"});
    for (args, expected) in [
        (&[][..], json!([added, other, removed])),
        (&["--label", "hold"][..], json!([added, removed])),
        (&["--label", "absent"][..], json!([])),
    ] {
        let out = run(&stub, "github", args);
        assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
        let envelope = parse_envelope(&out.stdout);
        assert_eq!(
            envelope["schema_version"],
            "cli.forge-cli.issue.label-events.v1"
        );
        assert_eq!(envelope["ok"], true);
        assert_eq!(
            envelope["data"],
            json!({
                "provider":"github", "repo":"sandbox/widget", "number":42, "events":expected
            })
        );
    }
}

fn assert_error(out: CmdOutput, status: i32, code: &str) {
    assert_eq!(out.code, status, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["schema_version"], "cli.forge-cli.error.v1");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], code);
    assert!(envelope.get("data").is_none());
}

#[test]
fn failed_or_incomplete_second_page_never_publishes_the_first() {
    for (message, status, code) in [
        (
            "GraphQL: API rate limit exceeded",
            69,
            "backend_rate_limited",
        ),
        (
            "GraphQL: Resource not accessible by integration",
            65,
            "github_permission_denied",
        ),
    ] {
        let stub = fixture("").env("FAILURE", message);
        assert_error(run(&stub, "github", &[]), status, code);
    }
    for (kind, status, code) in [
        ("RATE_LIMITED", 69, "backend_rate_limited"),
        ("FORBIDDEN", 65, "github_permission_denied"),
    ] {
        let mut page: Value = serde_json::from_str(LAST).unwrap();
        page["errors"] = json!([{"type":kind}]);
        assert_error(
            run(&fixture(&page.to_string()), "github", &[]),
            status,
            code,
        );
    }
    for page in [
        LAST.replace("false", "true"),
        LAST.replace("2030-01-01T00:00:00Z", "invalid"),
        LAST.replace("\"label\":{\"name\":\"hold\"}", "\"label\":null"),
        LAST.replace(
            "\"data\":",
            "\"errors\":[{\"message\":\"partial\"}],\"data\":",
        ),
    ] {
        assert_error(
            run(&fixture(&page), "github", &[]),
            65,
            "issue_events_incomplete",
        );
    }
}

#[test]
fn background_read_probes_the_budget_and_audits_the_selected_principal() {
    let stub = fixture(LAST)
        .env("FORGE_IDENTITY_PRINCIPAL", "background")
        .env("FIXTURE_ACCOUNT_A_CREDENTIAL", "fixture-value")
        .env("FORGE_CLI_RATE_LIMIT_GATE", "on");
    let config = stub.tempdir.path().join("xdg-config/forge-cli");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("identity.toml"),
        include_str!("../../../nils-common/tests/fixtures/identity/policy.toml")
            .replace("contributor", "background"),
    )
    .unwrap();
    assert_error(run(&stub, "gitlab", &[]), 64, "provider_unsupported");
    let out = run(&stub, "github", &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let calls = fs::read_to_string(stub.tempdir.path().join("calls")).unwrap();
    assert!(calls.starts_with("probe\nfirst\n"), "{calls}");
    let audit = fs::read_to_string(
        stub.tempdir
            .path()
            .join("xdg-state/forge-cli/identity-audit.jsonl"),
    )
    .unwrap();
    let rows: Vec<Value> = audit
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        rows.iter().any(|row| row["principal"] == "background"
            && row["operation"] == "api_read"
            && row["profile_id"] == "account-a"
            && row["outcome"] == "execution_succeeded"),
        "{audit}"
    );
}

#[test]
fn operation_is_a_network_read() {
    let out = run_forge_cli(
        &StubEnv::new(),
        &[
            "operation-effect",
            "--format",
            "json",
            "--",
            "issue",
            "label-events",
            "42",
        ],
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["data"]["operation"], "issue.label-events");
    assert_eq!(envelope["data"]["effect"], "read_only");
    assert_eq!(envelope["data"]["provider_effect"], "network_read");
}

//! `repo settings view/diff/apply` integration tests.
//!
//! Every arm drives a stub `gh` binary only — no live provider calls and no
//! real token. The stub models a repository's settings as JSON (set per test via
//! `INITIAL_JSON` / `APPLIED_JSON`), the Dependabot-alerts toggle as a flag
//! file (204 enabled / 404 disabled), and an organization repo list via
//! `ORG_JSON`. The PATCH branch copies its `--input` body to `patch_body` so a
//! test can assert booleans transmit typed, not as strings.

#[allow(dead_code)]
#[path = "integration/support.rs"]
mod support;
use pretty_assertions::assert_eq;
use support::{StubEnv, parse_envelope, run_forge_cli};

/// GitHub stub for `repo settings`. Parses `gh api` argv into method/path/
/// --input, then answers from per-test JSON env vars and flag files:
/// - `patched` flag: after a PATCH, repo reads answer `APPLIED_JSON`.
/// - `vuln_enabled` flag: vulnerability-alerts reads answer 204 (enabled),
///   otherwise 404 (disabled).
/// - `patch_body`: the last PATCH JSON body, for typed-boolean assertions.
const GH_STUB: &str = r##"#!/bin/bash
printf '%s\n' "$*" >> all_calls
method="GET"; path=""; input=""
if [ "$1" = "api" ]; then
  shift
  while [ $# -gt 0 ]; do
    case "$1" in
      -X|--method) method="$2"; shift 2 ;;
      --input) input="$2"; shift 2 ;;
      --hostname|-f|-F) shift 2 ;;
      -*) shift ;;
      *) if [ -z "$path" ]; then path="$1"; fi; shift ;;
    esac
  done
fi
if [ "$method" = "$FAIL_METHOD" ]; then echo "gh: Not Found (HTTP 404)" >&2; exit 1; fi
case "$method $path" in
  "GET repos/acme/widget")
    if [ -e patched ]; then printf '%s' "$APPLIED_JSON"; else printf '%s' "$INITIAL_JSON"; fi ;;
  "PATCH repos/acme/widget")
    if [ -n "$input" ]; then cp "$input" patch_body; fi
    touch patched
    printf '%s' "$APPLIED_JSON" ;;
  "GET repos/acme/widget/vulnerability-alerts")
    if [ -e vuln_enabled ]; then exit 0;
    elif [ -e vuln_forbid_read ]; then echo "gh: Forbidden (HTTP 403)" >&2; exit 1;
    else echo "gh: Not Found (HTTP 404)" >&2; exit 1; fi ;;
  "PUT repos/acme/widget/vulnerability-alerts")
    if [ -n "$PUT_VULN_FAIL" ]; then echo "gh: $PUT_VULN_FAIL" >&2; exit 1; fi
    printf '%s\n' "PUT vulnerability-alerts" >> calls
    if [ -n "$READBACK_FORBIDDEN" ]; then touch vuln_forbid_read; else touch vuln_enabled; fi
    printf '' ;;
  "DELETE repos/acme/widget/vulnerability-alerts")
    printf '%s\n' "DELETE vulnerability-alerts" >> calls
    rm -f vuln_enabled; printf '' ;;
  "GET repos/acme/widget/automated-security-fixes")
    if [ -e asf_enabled ]; then printf '{"enabled":true,"paused":false}'; else echo "gh: Not Found (HTTP 404)" >&2; exit 1; fi ;;
  "PUT repos/acme/widget/automated-security-fixes")
    printf '%s\n' "PUT automated-security-fixes" >> calls
    touch asf_enabled; printf '' ;;
  "DELETE repos/acme/widget/automated-security-fixes")
    printf '%s\n' "DELETE automated-security-fixes" >> calls
    rm -f asf_enabled; printf '' ;;
  "GET repos/acme/widget/code-scanning/default-setup")
    if [ -e cs_configured ]; then printf '{"state":"configured"}'; else printf '{"state":"not-configured"}'; fi ;;
  "PATCH repos/acme/widget/code-scanning/default-setup")
    printf '%s\n' "PATCH code-scanning/default-setup" >> calls
    if [ -n "$input" ]; then cp "$input" cs_body; fi
    touch cs_configured; printf '{"run_id":1}' ;;
  "GET orgs/acme/repos")
    printf '%s' "$ORG_JSON" ;;
  *) echo "unexpected stub call: $method $path" >&2; exit 91 ;;
esac
"##;

/// Build `forge-cli repo settings <sub> [positional] <extra...>`.
fn args<'a>(sub: &'a str, positional: Option<&'a str>, extra: &'a [&'a str]) -> Vec<&'a str> {
    let mut out = vec!["repo", "settings", sub];
    if let Some(p) = positional {
        out.push(p);
    }
    out.extend_from_slice(extra);
    out
}

fn stub() -> StubEnv {
    StubEnv::new().gh_stub(GH_STUB)
}

/// Write a baseline TOML file into the stub tempdir; return its path.
fn write_baseline(env: &StubEnv, body: &str) -> String {
    let path = env.tempdir.path().join("baseline.toml");
    std::fs::write(&path, body).expect("write baseline");
    path.to_string_lossy().into_owned()
}

fn private_repo_json() -> &'static str {
    r#"{"private":true,"has_wiki":true,"allow_squash_merge":true,"allow_merge_commit":true,"allow_rebase_merge":true,"squash_merge_commit_title":"PR_TITLE","squash_merge_commit_message":"PR_BODY","allow_update_branch":false,"allow_auto_merge":false,"has_projects":true,"has_discussions":false,"delete_branch_on_merge":false,"security_and_analysis":{"secret_scanning":{"status":"enabled"},"secret_scanning_push_protection":{"status":"disabled"}}}"#
}

fn public_repo_json() -> &'static str {
    r#"{"private":false,"has_wiki":true,"allow_squash_merge":true,"security_and_analysis":{"secret_scanning":{"status":"disabled"},"secret_scanning_push_protection":{"status":"disabled"}}}"#
}

fn applied_public_repo_json() -> &'static str {
    r#"{"private":false,"has_wiki":false,"allow_squash_merge":false,"security_and_analysis":{"secret_scanning":{"status":"enabled"},"secret_scanning_push_protection":{"status":"disabled"}}}"#
}

/// Run `repo settings <sub>` with a baseline body and extra flags.
fn run_settings(
    env: &StubEnv,
    sub: &str,
    baseline_body: &str,
    extra: &[&str],
) -> support::CmdOutput {
    let baseline = write_baseline(env, baseline_body);
    let mut flags = vec![
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    flags.extend_from_slice(extra);
    run_forge_cli(env, &args(sub, Some("acme/widget"), &flags))
}

// ----- view -----------------------------------------------------------------

#[test]
fn view_reports_values_and_skips_public_only_keys_on_private_repo() {
    let env = stub().env("INITIAL_JSON", private_repo_json());
    let argv = args(
        "view",
        Some("acme/widget"),
        &["--provider", "github", "--format", "json"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(
        envelope["schema_version"],
        "cli.forge-cli.repo.settings.view.v1"
    );
    let data = &envelope["data"];
    assert_eq!(data["repo"], "acme/widget");
    assert_eq!(data["private"], true);

    // A [repo] boolean key is reported with its current value.
    let values = data["values"].as_array().expect("values array");
    let wiki = values
        .iter()
        .find(|v| v["key"] == "has_wiki")
        .expect("has_wiki row");
    assert_eq!(wiki["value"], true);
    assert_eq!(wiki["skipped_private"], false);

    // A [security] security_and_analysis key is reported (dependabot disabled).
    let fixes = values
        .iter()
        .find(|v| v["key"] == "automated_security_fixes")
        .expect("automated_security_fixes row");
    assert_eq!(fixes["value"], false);

    // public_* keys are skipped on a private repository, never drift/unknown.
    for key in [
        "public_secret_scanning",
        "public_push_protection",
        "public_codeql_default_setup",
    ] {
        let row = values
            .iter()
            .find(|v| v["key"] == *key)
            .unwrap_or_else(|| panic!("{key} row missing"));
        assert_eq!(row["skipped_private"], true, "{key}");
        assert_eq!(row["value"], serde_json::Value::Null, "{key}");
    }
}

// ----- diff: exit codes -----------------------------------------------------

#[test]
fn diff_exits_zero_when_clean_and_nonzero_when_drift() {
    // Clean: baseline matches the stub's current values exactly.
    let clean = r#"[repo]
has_wiki = true
allow_squash_merge = true
[security]
automated_security_fixes = false
"#;
    let env = stub().env("INITIAL_JSON", private_repo_json());
    let baseline = write_baseline(&env, clean);
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    let argv = args("diff", Some("acme/widget"), &binding);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "clean diff must exit 0: {}", out.stdout);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(
        envelope["schema_version"],
        "cli.forge-cli.repo.settings.diff.v1"
    );
    assert_eq!(envelope["data"]["drift_count"], 0);

    // Drift: has_wiki differs from the stub's current `true`.
    let drift = r#"[repo]
has_wiki = false
"#;
    let env = stub().env("INITIAL_JSON", private_repo_json());
    let baseline = write_baseline(&env, drift);
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    let argv = args("diff", Some("acme/widget"), &binding);
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "drift must exit non-zero: {}", out.stdout);
    assert_eq!(out.code, 10, "drift exits with the documented drift code");
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["data"]["drift_count"], 1);
    let row = &envelope["data"]["drift"][0];
    assert_eq!(row["key"], "has_wiki");
    assert_eq!(row["current"], true);
    assert_eq!(row["baseline"], false);
}

// ----- diff: per-key coverage ----------------------------------------------

#[test]
fn diff_detects_drift_for_each_key_kind() {
    // One key per store: repo boolean, repo string, security_and_analysis, and
    // the Dependabot-alerts toggle (stub starts disabled -> 404).
    let baseline = r#"[repo]
has_wiki = false
squash_merge_commit_title = "COMMIT_TITLE"
[security]
automated_security_fixes = true
vulnerability_alerts = true
"#;
    let env = stub().env("INITIAL_JSON", private_repo_json());
    let baseline = write_baseline(&env, baseline);
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    let argv = args("diff", Some("acme/widget"), &binding);
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "{}", out.stdout);
    let envelope = parse_envelope(&out.stdout);
    let drift = envelope["data"]["drift"].as_array().expect("drift");
    let keys: Vec<&str> = drift.iter().filter_map(|d| d["key"].as_str()).collect();
    assert!(keys.contains(&"has_wiki"), "repo bool drift: {keys:?}");
    assert!(
        keys.contains(&"squash_merge_commit_title"),
        "repo string drift: {keys:?}"
    );
    assert!(
        keys.contains(&"automated_security_fixes"),
        "security_and_analysis drift: {keys:?}"
    );
    assert!(
        keys.contains(&"vulnerability_alerts"),
        "dependabot-alerts drift: {keys:?}"
    );
}

#[test]
fn diff_skips_public_only_keys_on_private_repo() {
    // The baseline asks for a public-only key, but the repo is private: it must
    // be skipped — neither drift nor unknown.
    let baseline = r#"[security]
public_secret_scanning = false
"#;
    let env = stub().env("INITIAL_JSON", private_repo_json());
    let baseline = write_baseline(&env, baseline);
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    let argv = args("diff", Some("acme/widget"), &binding);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(
        out.code, 0,
        "public-only key must be skipped: {}",
        out.stdout
    );
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["data"]["drift_count"], 0);
    assert_eq!(
        envelope["data"]["unknown"].as_array().map(|a| a.len()),
        Some(0)
    );
}

// ----- baseline validation --------------------------------------------------

#[test]
fn diff_rejects_unknown_key_before_any_backend_call() {
    let env = stub().env("INITIAL_JSON", private_repo_json());
    let baseline = write_baseline(&env, "[repo]\ndefinitely_not_a_key = true\n");
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    let argv = args("diff", Some("acme/widget"), &binding);
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "repo_settings_baseline_unknown_key"
    );
    // The baseline is validated before the repository is read.
    assert!(
        !env.tempdir.path().join("all_calls").exists(),
        "unknown key must be rejected before any backend call"
    );
}

// ----- apply: dry-run -------------------------------------------------------

#[test]
fn apply_dry_run_reports_plan_and_writes_nothing() {
    let baseline = r#"[repo]
has_wiki = false
"#;
    let env = stub().env("INITIAL_JSON", private_repo_json());
    let baseline = write_baseline(&env, baseline);
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
        "--dry-run",
    ];
    let argv = args("apply", Some("acme/widget"), &binding);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(
        envelope["schema_version"],
        "cli.forge-cli.repo.settings.apply.v1"
    );
    let data = &envelope["data"];
    assert_eq!(data["changed"], false);
    let changes = data["changes"].as_array().expect("changes");
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["key"], "has_wiki");
    assert_eq!(changes[0]["before"], true);
    assert_eq!(changes[0]["after"], false);
    // No mutation may have run during dry-run.
    assert!(
        !env.tempdir.path().join("patch_body").exists(),
        "dry-run must not write a PATCH body"
    );
    assert!(!env.tempdir.path().join("patched").exists());
}

// ----- apply: PATCH body correctness ---------------------------------------

#[test]
fn apply_sends_typed_booleans_and_nested_security_and_analysis() {
    let baseline = r#"[repo]
has_wiki = false
allow_squash_merge = false
[security]
public_secret_scanning = true
"#;
    let env = stub()
        .env("INITIAL_JSON", public_repo_json())
        .env("APPLIED_JSON", applied_public_repo_json());
    let baseline = write_baseline(&env, baseline);
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    let argv = args("apply", Some("acme/widget"), &binding);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);

    // Inspect the PATCH body the stub captured.
    let body_path = env.tempdir.path().join("patch_body");
    let body: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&body_path).expect("patch body")).unwrap();

    // Top-level booleans must be JSON booleans, not strings.
    assert_eq!(body["has_wiki"], serde_json::json!(false), "has_wiki typed");
    assert_eq!(
        body["allow_squash_merge"],
        serde_json::json!(false),
        "allow_squash_merge typed"
    );
    assert!(
        body["has_wiki"].is_boolean(),
        "has_wiki must be a JSON boolean, got {value}",
        value = body["has_wiki"]
    );

    // security_and_analysis must nest the status wrapper.
    let security = &body["security_and_analysis"];
    assert_eq!(
        security["secret_scanning"]["status"],
        serde_json::json!("enabled"),
        "nested security status: {security}"
    );
}

// ----- apply: idempotency ---------------------------------------------------

#[test]
fn apply_is_idempotent_second_run_reports_no_changes() {
    // First run sees drift and patches; the stub then answers APPLIED_JSON
    // (matching the baseline). The second run must report no changes.
    let baseline = r#"[repo]
has_wiki = false
"#;
    let applied = r#"{"private":true,"has_wiki":false,"allow_squash_merge":true}"#;
    let env = stub()
        .env("INITIAL_JSON", private_repo_json())
        .env("APPLIED_JSON", applied);
    let baseline = write_baseline(&env, baseline);
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    let argv = args("apply", Some("acme/widget"), &binding);

    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "first apply: {}", out.stdout);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["data"]["changed"], true);
    assert_eq!(envelope["data"]["changes"][0]["after"], false);

    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "second apply: {}", out.stdout);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(
        envelope["data"]["changed"], false,
        "second apply must be a no-op"
    );
    assert_eq!(
        envelope["data"]["changes"].as_array().map(|a| a.len()),
        Some(0)
    );
}

// ----- apply: Dependabot-alerts dedicated endpoint --------------------------

#[test]
fn apply_writes_vulnerability_alerts_through_its_own_endpoint() {
    // vulnerability_alerts drifts (stub starts disabled). The write must go to
    // the dedicated vulnerability-alerts endpoint (PUT), not the repo PATCH.
    let baseline = r#"[security]
vulnerability_alerts = true
"#;
    let env = stub().env("INITIAL_JSON", private_repo_json());
    let baseline = write_baseline(&env, baseline);
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    let argv = args("apply", Some("acme/widget"), &binding);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    let changes = envelope["data"]["changes"].as_array().expect("changes");
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["key"], "vulnerability_alerts");
    assert_eq!(changes[0]["before"], false);
    assert_eq!(changes[0]["after"], true);

    // The dedicated endpoint was used (PUT recorded), and the repo PATCH body
    // must not contain a top-level vulnerability_alerts field.
    let calls = std::fs::read_to_string(env.tempdir.path().join("calls")).expect("calls");
    assert!(
        calls.contains("PUT vulnerability-alerts"),
        "vulnerability_alerts must use PUT: {calls}"
    );
    let body_path = env.tempdir.path().join("patch_body");
    if body_path.exists() {
        let body: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&body_path).unwrap()).unwrap();
        assert!(
            body.get("vulnerability_alerts").is_none(),
            "vulnerability_alerts must not be a PATCH field: {body}"
        );
    }
}

// ----- apply: dedicated security endpoints ---------------------------------

#[test]
fn apply_writes_security_toggles_through_dedicated_endpoints_in_order() {
    // automated_security_fixes needs vulnerability alerts on first, so the
    // alerts write must precede it. Neither key may ride the repo PATCH.
    let baseline = r#"[security]
automated_security_fixes = true
vulnerability_alerts = true
"#;
    let env = stub().env("INITIAL_JSON", private_repo_json());
    let baseline = write_baseline(&env, baseline);
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    let argv = args("apply", Some("acme/widget"), &binding);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(
        envelope["data"]["changes"].as_array().map(|a| a.len()),
        Some(2)
    );
    let calls = std::fs::read_to_string(env.tempdir.path().join("calls")).expect("calls");
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        vec!["PUT vulnerability-alerts", "PUT automated-security-fixes"]
    );
    assert!(!env.tempdir.path().join("patch_body").exists());
}

#[test]
fn apply_configures_codeql_default_setup_on_public_repo() {
    let baseline = "[security]\npublic_codeql_default_setup = true\n";
    let env = stub().env("INITIAL_JSON", public_repo_json());
    let baseline = write_baseline(&env, baseline);
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    let argv = args("apply", Some("acme/widget"), &binding);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    let change = &envelope["data"]["changes"][0];
    assert_eq!(change["key"], "public_codeql_default_setup");
    assert_eq!(change["before"], false);
    assert_eq!(change["after"], true);
    let body: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(env.tempdir.path().join("cs_body")).expect("cs body"),
    )
    .unwrap();
    assert_eq!(body, serde_json::json!({"state": "configured"}));
    assert!(!env.tempdir.path().join("patch_body").exists());
}

// ----- apply: post-send failure honesty ------------------------------------

#[test]
fn apply_post_send_failure_reports_outcome_unknown() {
    // A 5xx on the PATCH leaves the outcome unknown: the error must not read as
    // "nothing happened".
    let body = r##"#!/bin/bash
printf '%s\n' "$*" >> all_calls
method="GET"; path=""
if [ "$1" = "api" ]; then
  shift
  while [ $# -gt 0 ]; do
    case "$1" in
      -X|--method) method="$2"; shift 2 ;;
      --input) shift 2 ;;
      --hostname|-f|-F) shift 2 ;;
      -*) shift ;;
      *) if [ -z "$path" ]; then path="$1"; fi; shift ;;
    esac
  done
fi
case "$method $path" in
  "PATCH repos/acme/widget")
    echo "gh: Internal Server Error (HTTP 500)" >&2
    exit 1 ;;
  "GET repos/acme/widget")
    printf '%s' "$INITIAL_JSON" ;;
  "GET repos/acme/widget/vulnerability-alerts")
    echo "gh: Not Found (HTTP 404)" >&2; exit 1 ;;
  *) exit 91 ;;
esac
"##;
    let env = StubEnv::new()
        .gh_stub(body)
        .env("INITIAL_JSON", private_repo_json());
    let baseline = write_baseline(&env, "[repo]\nhas_wiki = false\n");
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    let argv = args("apply", Some("acme/widget"), &binding);
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "{}", out.stdout);
    let error = &parse_envelope(&out.stdout)["error"];
    assert_eq!(error["code"], "repo_settings_outcome_unknown");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|m| m.contains("may have been applied")),
        "message must flag the unknown outcome: {error:?}"
    );
    // The PATCH was attempted (and failed), unlike a pre-send refusal.
    assert!(env.tempdir.path().join("all_calls").exists());
}

// ----- diff --org -----------------------------------------------------------

#[test]
fn diff_org_scans_non_archived_non_fork_repositories() {
    // The org list mixes a source repo, a fork, and an archived repo; only the
    // source repo is scanned. It drifts on has_wiki.
    let org_json = r#"[
  {"full_name":"acme/widget","fork":false,"archived":false},
  {"full_name":"acme/forked","fork":true,"archived":false},
  {"full_name":"acme/old","fork":false,"archived":true}
]"#;
    let env = stub()
        .env("ORG_JSON", org_json)
        .env("INITIAL_JSON", private_repo_json());
    let baseline = write_baseline(&env, "[repo]\nhas_wiki = false\n");
    let binding = [
        "--provider",
        "github",
        "--format",
        "json",
        "--baseline",
        &baseline,
        "--org",
        "acme",
    ];
    let argv = args("diff", None, &binding);
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "org drift must exit non-zero: {}", out.stdout);
    let envelope = parse_envelope(&out.stdout);
    let data = &envelope["data"];
    assert_eq!(data["org"], "acme");
    // Only the one non-archived, non-fork repo is scanned.
    assert_eq!(
        data["repos"].as_array().map(|a| a.len()),
        Some(1),
        "fork and archived repos must be excluded"
    );
    assert_eq!(data["repos"][0]["repo"], "acme/widget");
    assert_eq!(data["total_drift"], 1);
}

// ----- apply: read-back honesty ---------------------------------------------

#[test]
fn apply_fails_when_readback_does_not_match_the_baseline() {
    // The PATCH is accepted but the repository still reports the old value.
    let env = stub()
        .env("INITIAL_JSON", private_repo_json())
        .env("APPLIED_JSON", private_repo_json());
    let out = run_settings(&env, "apply", "[repo]\nhas_wiki = false\n", &[]);
    assert_ne!(out.code, 0, "{}", out.stdout);
    let error = &parse_envelope(&out.stdout)["error"];
    assert_eq!(error["code"], "repo_settings_readback_mismatch");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|m| m.contains("has_wiki")),
        "{error:?}"
    );
}

#[test]
fn apply_reports_an_unreadable_readback_as_unverified() {
    // The write succeeds but the follow-up read of the toggle is refused.
    let env = stub()
        .env("INITIAL_JSON", private_repo_json())
        .env("READBACK_FORBIDDEN", "1");
    let out = run_settings(
        &env,
        "apply",
        "[security]\nvulnerability_alerts = true\n",
        &[],
    );
    assert_ne!(out.code, 0, "{}", out.stdout);
    let error = &parse_envelope(&out.stdout)["error"];
    assert_eq!(error["code"], "repo_settings_readback_unverified");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|m| m.contains("vulnerability_alerts")),
        "{error:?}"
    );
}

// ----- apply: partial write -------------------------------------------------

#[test]
fn apply_names_applied_keys_when_a_later_write_fails() {
    for failure in [
        "Forbidden (HTTP 403)",
        "Not Found (HTTP 404)",
        "Internal Server Error (HTTP 500)",
    ] {
        let env = stub()
            .env("INITIAL_JSON", private_repo_json())
            .env("APPLIED_JSON", private_repo_json())
            .env("PUT_VULN_FAIL", failure);
        let out = run_settings(
            &env,
            "apply",
            "[repo]\nhas_wiki = false\n[security]\nvulnerability_alerts = true\n",
            &[],
        );
        assert_ne!(out.code, 0, "{failure}: {}", out.stdout);
        let error = &parse_envelope(&out.stdout)["error"];
        assert_eq!(
            error["code"], "repo_settings_partial_apply",
            "{failure}: {error:?}"
        );
        let message = error["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("has_wiki"),
            "{failure}: applied key missing: {message}"
        );
        assert!(
            message.contains("vulnerability_alerts"),
            "{failure}: failed key missing: {message}"
        );
    }
}

// ----- apply: dry-run makes no write call -----------------------------------

#[test]
fn apply_dry_run_makes_no_toggle_or_default_setup_call() {
    let env = stub().env("INITIAL_JSON", public_repo_json());
    let out = run_settings(
        &env,
        "apply",
        "[security]\nvulnerability_alerts = true\nautomated_security_fixes = true\npublic_codeql_default_setup = true\n",
        &["--dry-run"],
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(
        envelope["data"]["changes"].as_array().map(|a| a.len()),
        Some(3)
    );
    let calls = std::fs::read_to_string(env.tempdir.path().join("all_calls")).expect("calls");
    for write in ["PUT", "DELETE", "PATCH"] {
        assert!(!calls.contains(write), "dry-run issued {write}: {calls}");
    }
}

// ----- unknown rows ---------------------------------------------------------

#[test]
fn unreadable_keys_are_unknown_not_drift_and_text_output_shows_them() {
    let env = stub().env("INITIAL_JSON", r#"{"private":true}"#);
    let out = run_settings(&env, "diff", "[repo]\nhas_wiki = false\n", &[]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["drift_count"], 0);
    assert_eq!(data["unknown"][0]["key"], "has_wiki");

    let baseline = write_baseline(&env, "[repo]\nhas_wiki = false\n");
    let flags = ["--provider", "github", "--baseline", &baseline];
    let argv = args("diff", Some("acme/widget"), &flags);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{}", out.stdout);
    assert!(
        out.stdout.contains("unknown") && out.stdout.contains("has_wiki"),
        "{}",
        out.stdout
    );
}

// ----- input and provider rejection -----------------------------------------

#[test]
fn non_github_provider_is_rejected() {
    let env = stub();
    let baseline = write_baseline(&env, "[repo]\nhas_wiki = false\n");
    let flags = [
        "--provider",
        "gitlab",
        "--format",
        "json",
        "--baseline",
        &baseline,
    ];
    let argv = args("diff", Some("acme/widget"), &flags);
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "provider_unsupported"
    );
}

#[test]
fn positional_and_repo_flag_must_agree() {
    let env = stub().env("INITIAL_JSON", private_repo_json());
    let out = run_settings(
        &env,
        "diff",
        "[repo]\nhas_wiki = false\n",
        &["--repo", "other/thing"],
    );
    assert_ne!(out.code, 0, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "repo_target_conflict"
    );
}

#[test]
fn org_scan_rejects_a_repository_target() {
    let env = stub().env("ORG_JSON", "[]");
    let out = run_settings(
        &env,
        "diff",
        "[repo]\nhas_wiki = false\n",
        &["--org", "acme"],
    );
    assert_ne!(out.code, 0, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "repo_settings_org_target_conflict"
    );
}

#[test]
fn empty_baseline_is_rejected_before_any_backend_call() {
    let env = stub().env("INITIAL_JSON", private_repo_json());
    let out = run_settings(&env, "diff", "# nothing here\n", &[]);
    assert_ne!(out.code, 0, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "repo_settings_baseline_empty"
    );
    assert!(!env.tempdir.path().join("all_calls").exists());
}

#[test]
fn settings_404_distinguishes_missing_repo_from_refused_write() {
    for (method, code, exit) in [
        ("PATCH", "repo_settings_forbidden", 1),
        ("GET", "repo_not_found", 65),
    ] {
        let env = StubEnv::new()
            .gh_stub(GH_STUB)
            .env("INITIAL_JSON", private_repo_json())
            .env("FAIL_METHOD", method);
        let baseline = write_baseline(&env, "[repo]\nhas_wiki = false\n");
        let binding = [
            "--provider",
            "github",
            "--format",
            "json",
            "--baseline",
            &baseline,
        ];
        let out = run_forge_cli(&env, &args("apply", Some("acme/widget"), &binding));
        let error = &parse_envelope(&out.stdout)["error"];
        assert_eq!(error["code"], code, "{error}");
        assert_eq!(out.code, exit);
        if method == "PATCH" {
            assert!(error["message"].as_str().unwrap().contains("admin"));
        }
    }
}

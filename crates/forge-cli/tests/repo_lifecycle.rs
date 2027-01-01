//! `repo archive` / `repo unarchive` / `repo delete` integration tests.
//!
//! Every arm drives stub `gh` / `glab` binaries only — no live provider calls.
//! The stubs keep a state file for the archive flag, record mutation calls in
//! `calls`, and record every invocation in `all_calls` so refusal tests can
//! prove no backend was contacted at all.

#[allow(dead_code)]
#[path = "integration/support.rs"]
mod support;
use pretty_assertions::assert_eq;
use support::{StubEnv, parse_envelope, run_forge_cli};

/// GitHub stub: `state` file holds the archived flag; `deleted` marker makes
/// reads answer 404; `DELETE_403=1` makes delete fail with a scope error;
/// `DELETE_500=1` makes delete fail with a 5xx (post-send failure). The PATCH
/// branch pins the boolean-field convention: the archive flag must be sent
/// with `-F` (a `-f` string would exit 92).
const GH_STUB: &str = r##"#!/bin/sh
printf '%s\n' "$*" >> all_calls
case "$1" in
  api)
    if [ "$2" = "-X" ]; then
      printf '%s\n' "$3 $4" >> calls
      if [ "$WRITE_404" = "1" ]; then echo "gh: Not Found (HTTP 404)" >&2; exit 1; fi
      case "$3" in
        PATCH)
          if [ "$5" != "-F" ]; then exit 92; fi
          case "$6" in
            archived=true) echo true > state ;;
            *) echo false > state ;;
          esac
          printf '{"archived":true,"open_issues_count":%s}' "${ISSUES:-3}" ;;
        DELETE)
          if [ "$DELETE_500" = "1" ]; then
            echo "gh: Internal Server Error (HTTP 500)" >&2
            exit 1
          fi
          if [ "$DELETE_403" = "1" ]; then
            echo "gh: Must have admin rights to delete this repository; OAuth apps and classic tokens need the delete_repo scope (HTTP 403)" >&2
            exit 1
          fi
          rm -f state; touch deleted
          printf '' ;;
        *) exit 91 ;;
      esac
    else
      if [ -e deleted ] || [ "$GET_404" = "1" ]; then
        echo "gh: Not Found (HTTP 404)" >&2
        exit 1
      fi
      archived="${INITIAL:-false}"; [ -f state ] && archived=$(cat state)
      printf '{"archived":%s,"open_issues_count":%s}' "$archived" "${ISSUES:-3}"
    fi ;;
  *) exit 91 ;;
esac
"##;

/// GitLab stub: `state` holds the archived flag; `scheduled` marker makes
/// reads report `marked_for_deletion_on`; `DELETE_403=1` fails delete.
const GLAB_STUB: &str = r##"#!/bin/sh
printf '%s\n' "$*" >> all_calls
method=GET; path=""
case "$2" in
  --hostname) method=GET; path="$4" ;;
  --method)
    method="$3"
    # api_call_with_method_fields emits: api --method M --hostname H path
    if [ "$4" = "--hostname" ]; then path="$6"; else path="$5"; fi ;;
  *) exit 91 ;;
esac
case "$method $path" in
  "GET projects/acme%2Fwidget")
    if [ -e deleted ] || [ "$GET_404" = "1" ]; then
      echo "404 Not Found" >&2
      printf '%s\n' '{"message":"404 Project Not Found"}' >&2
      exit 1
    fi
    archived="${INITIAL:-false}"; [ -f state ] && archived=$(cat state)
    if [ -e scheduled ]; then
      printf '{"archived":%s,"marked_for_deletion_on":"2026-12-07"}' "$archived"
    else
      printf '{"archived":%s,"marked_for_deletion_on":null}' "$archived"
    fi ;;
  "POST projects/acme%2Fwidget/archive")
    printf '%s\n' "POST $path" >> calls
    echo true > state; printf '{"archived":true}' ;;
  "POST projects/acme%2Fwidget/unarchive")
    printf '%s\n' "POST $path" >> calls
    echo false > state; printf '{"archived":false}' ;;
  "DELETE projects/acme%2Fwidget")
    printf '%s\n' "DELETE $path" >> calls
    if [ "$DELETE_403" = "1" ]; then
      echo "403 Forbidden" >&2
      printf '%s\n' '{"message":"403 Forbidden: requires admin or owner role"}' >&2
      exit 1
    fi
    touch scheduled
    printf '{"archived":true,"marked_for_deletion_on":"2026-12-07"}' ;;
  "GET projects/acme%2Fwidget/issues?"*) printf '[]' ;;
  "GET projects/acme%2Fwidget/merge_requests?"*) printf '[]' ;;
  *) exit 91 ;;
esac
"##;

fn stub(provider: &str, body: &str) -> StubEnv {
    if provider == "github" {
        StubEnv::new().gh_stub(body)
    } else {
        StubEnv::new().glab_stub(body)
    }
}

/// Build `forge-cli repo <sub> <positional> --provider … --repo … --format json`
/// plus any extra flags.
fn args<'a>(
    sub: &'a str,
    positional: &'a str,
    provider: &'a str,
    repo: &'a str,
    extra: &[&'a str],
) -> Vec<&'a str> {
    let mut out = vec![
        "repo",
        sub,
        positional,
        "--provider",
        provider,
        "--repo",
        repo,
        "--format",
        "json",
    ];
    out.extend_from_slice(extra);
    out
}

// ----- Tier A: delete safeguards -------------------------------------------

#[test]
fn delete_refuses_wrong_confirm_before_any_backend_call() {
    let env = stub("github", GH_STUB);
    let argv = args(
        "delete",
        "acme/widget",
        "github",
        "acme/widget",
        &["--confirm", "other/widget"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "repo_delete_confirm_mismatch"
    );
    // The confirmation guard is local: no backend may be contacted at all.
    assert!(!env.tempdir.path().join("all_calls").exists());
}

#[test]
fn delete_refuses_confirm_variants_that_are_not_exact() {
    // Case, trailing slash, provider prefix, and URL forms are all distinct
    // from the resolved target and must be rejected before any backend call.
    for confirm in [
        "Acme/widget",
        "acme/widget/",
        "github:acme/widget",
        "https://github.com/acme/widget",
    ] {
        let env = stub("github", GH_STUB);
        let argv = args(
            "delete",
            "acme/widget",
            "github",
            "acme/widget",
            &["--confirm", confirm],
        );
        let out = run_forge_cli(&env, &argv);
        assert_ne!(out.code, 0, "confirm={confirm}: {}", out.stdout);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "repo_delete_confirm_mismatch",
            "confirm={confirm}"
        );
        assert!(
            !env.tempdir.path().join("all_calls").exists(),
            "confirm={confirm}: the guard must run before any backend call"
        );
    }
}

#[test]
fn delete_refuses_conflicting_positional_and_repo_flag() {
    // The positional target and --repo must agree; a conflict is rejected
    // before any backend call instead of silently preferring one side.
    let env = stub("github", GH_STUB);
    let argv = args(
        "delete",
        "acme/widget",
        "github",
        "other/widget",
        &["--confirm", "acme/widget"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "repo_target_conflict"
    );
    assert!(!env.tempdir.path().join("all_calls").exists());
}

#[test]
fn delete_missing_repo_reports_not_found_without_mutation() {
    let env = stub("github", GH_STUB).env("GET_404", "1");
    let argv = args(
        "delete",
        "acme/widget",
        "github",
        "acme/widget",
        &["--confirm", "acme/widget"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "repo_not_found"
    );
    // The state read ran; no mutation may be recorded.
    assert!(!env.tempdir.path().join("calls").exists());
}

#[test]
fn delete_refuses_missing_confirm() {
    let env = stub("github", GH_STUB);
    let argv = args("delete", "acme/widget", "github", "acme/widget", &[]);
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "repo_delete_confirm_required"
    );
    assert!(!env.tempdir.path().join("all_calls").exists());
}

#[test]
fn delete_refuses_non_archived_repo_without_allow_unarchived() {
    for (provider, body) in [("github", GH_STUB), ("gitlab", GLAB_STUB)] {
        let env = stub(provider, body).env("INITIAL", "false");
        let argv = args(
            "delete",
            "acme/widget",
            provider,
            "acme/widget",
            &["--confirm", "acme/widget"],
        );
        let out = run_forge_cli(&env, &argv);
        assert_ne!(out.code, 0, "{} {}", provider, out.stdout);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "repo_not_archived",
            "{provider}"
        );
        // The state read happened, but no mutation may be recorded.
        assert!(!env.tempdir.path().join("calls").exists());
    }
}

#[test]
fn delete_maps_missing_scope_403_to_forbidden_error() {
    for (provider, body) in [("github", GH_STUB), ("gitlab", GLAB_STUB)] {
        let env = stub(provider, body)
            .env("INITIAL", "true")
            .env("DELETE_403", "1");
        let argv = args(
            "delete",
            "acme/widget",
            provider,
            "acme/widget",
            &["--confirm", "acme/widget", "--allow-unarchived"],
        );
        let out = run_forge_cli(&env, &argv);
        assert_ne!(out.code, 0, "{} {}", provider, out.stdout);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "repo_delete_forbidden",
            "{provider}"
        );
        assert_eq!(out.code, 65, "{provider}: validation exits DATA");
    }
}

// ----- Tier B: happy paths, noop, dry-run, delayed deletion ----------------

#[test]
fn archive_unarchive_roundtrip_reads_back_state() {
    // GitHub: PATCH archived=true then archived=false, read-back each time.
    let env = stub("github", GH_STUB).env("INITIAL", "false");
    let argv = args("archive", "acme/widget", "github", "acme/widget", &[]);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["schema_version"], "cli.forge-cli.repo.archive.v1");
    assert_eq!(envelope["data"]["archived_before"], false);
    assert_eq!(envelope["data"]["archived_after"], true);
    assert_eq!(envelope["data"]["changed"], true);

    let argv = args("unarchive", "acme/widget", "github", "acme/widget", &[]);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(
        envelope["schema_version"],
        "cli.forge-cli.repo.unarchive.v1"
    );
    assert_eq!(envelope["data"]["archived_before"], true);
    assert_eq!(envelope["data"]["archived_after"], false);

    // GitLab: POST archive / unarchive endpoints, read-back each time.
    let env = stub("gitlab", GLAB_STUB).env("INITIAL", "false");
    let argv = args("archive", "acme/widget", "gitlab", "acme/widget", &[]);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["data"]["archived_after"], true);
    assert!(env.tempdir.path().join("calls").exists());

    let argv = args("unarchive", "acme/widget", "gitlab", "acme/widget", &[]);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["data"]["archived_after"], false);
}

#[test]
fn archive_already_archived_and_unarchive_active_are_noops() {
    let env = stub("github", GH_STUB).env("INITIAL", "true");
    let argv = args("archive", "acme/widget", "github", "acme/widget", &[]);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["data"]["changed"], false);
    assert_eq!(envelope["data"]["archived_after"], true);
    assert!(!env.tempdir.path().join("calls").exists());

    let env = stub("gitlab", GLAB_STUB).env("INITIAL", "false");
    let argv = args("unarchive", "acme/widget", "gitlab", "acme/widget", &[]);
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["data"]["changed"], false);
    assert_eq!(envelope["data"]["archived_after"], false);
    assert!(!env.tempdir.path().join("calls").exists());
}

#[test]
fn delete_dry_run_reports_plan_counts_and_warnings_without_writing() {
    let env = stub("github", GH_STUB)
        .env("INITIAL", "true")
        .env("ISSUES", "3");
    let argv = args(
        "delete",
        "acme/widget",
        "github",
        "acme/widget",
        &["--confirm", "acme/widget", "--dry-run"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["schema_version"], "cli.forge-cli.repo.delete.v1");
    let data = &envelope["data"];
    assert_eq!(data["provider"], "github");
    assert_eq!(data["repo"], "acme/widget");
    assert_eq!(data["will_lose"]["open_issues_count"], 3);
    // The plan must contain the delete mutation.
    let plan = data["plan"].as_array().expect("plan array");
    assert!(
        plan.iter()
            .any(|item| item.as_str().is_some_and(|s| s.contains("DELETE"))),
        "plan must include the delete call: {plan:?}"
    );
    // No mutation may have run during dry-run.
    assert!(!env.tempdir.path().join("calls").exists());

    // Non-archived dry-run warns that --allow-unarchived is required.
    let env = stub("github", GH_STUB).env("INITIAL", "false");
    let argv = args(
        "delete",
        "acme/widget",
        "github",
        "acme/widget",
        &["--confirm", "acme/widget", "--dry-run"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let warnings = parse_envelope(&out.stdout)["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().is_some_and(|s| s.contains("--allow-unarchived"))),
        "dry-run must warn about the unarchived guard: {warnings:?}"
    );
}

#[test]
fn delete_gitlab_reports_scheduled_deletion() {
    let env = stub("gitlab", GLAB_STUB).env("INITIAL", "true");
    let argv = args(
        "delete",
        "acme/widget",
        "gitlab",
        "acme/widget",
        &["--confirm", "acme/widget", "--allow-unarchived"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["schema_version"], "cli.forge-cli.repo.delete.v1");
    let data = &envelope["data"];
    assert_eq!(data["deletion_scheduled"], true);
    assert_eq!(data["marked_for_deletion_on"], "2026-12-07");
    assert_eq!(data["deleted"], false);
}

#[test]
fn delete_github_read_back_404_reports_gone() {
    let env = stub("github", GH_STUB).env("INITIAL", "true");
    let argv = args(
        "delete",
        "acme/widget",
        "github",
        "acme/widget",
        &["--confirm", "acme/widget", "--allow-unarchived"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let envelope = parse_envelope(&out.stdout);
    let data = &envelope["data"];
    assert_eq!(data["deleted"], true);
    assert_eq!(data["deletion_scheduled"], false);
}

#[test]
fn delete_refuses_when_readback_shows_repo_alive() {
    // Stub whose DELETE succeeds but reads keep answering 200: the read-back
    // guard must refuse to report success.
    let body = r##"#!/bin/sh
printf '%s\n' "$*" >> all_calls
case "$1" in
  api)
    if [ "$2" = "-X" ] && [ "$3" = "DELETE" ]; then
      printf '%s\n' "DELETE $4" >> calls
      printf ''
    else
      printf '{"archived":true,"open_issues_count":0}'
    fi ;;
  *) exit 91 ;;
esac
"##;
    let env = stub("github", body).env("INITIAL", "true");
    let argv = args(
        "delete",
        "acme/widget",
        "github",
        "acme/widget",
        &["--confirm", "acme/widget", "--allow-unarchived"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "repo_delete_readback_mismatch"
    );
}

// ----- Tier B: post-send failure honesty ------------------------------------

#[test]
fn delete_5xx_mutation_failure_reports_outcome_unknown() {
    // A 5xx after the request was sent leaves the outcome unknown: the error
    // must not read as "nothing happened".
    let env = stub("github", GH_STUB)
        .env("INITIAL", "true")
        .env("DELETE_500", "1");
    let argv = args(
        "delete",
        "acme/widget",
        "github",
        "acme/widget",
        &["--confirm", "acme/widget", "--allow-unarchived"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "{}", out.stdout);
    let error = &parse_envelope(&out.stdout)["error"];
    assert_eq!(error["code"], "repo_mutation_outcome_unknown");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|m| m.contains("may have been applied")),
        "message must flag the unknown outcome: {error:?}"
    );
    // The mutation was attempted (and failed), unlike a pre-send refusal.
    assert!(env.tempdir.path().join("calls").exists());
}

#[test]
fn archive_readback_failure_reports_readback_unverified() {
    // The mutation succeeds but the verification read fails with a 5xx; the
    // archive state is then unverified, not unchanged.
    let body = r##"#!/bin/sh
printf '%s\n' "$*" >> all_calls
case "$1" in
  api)
    if [ "$2" = "-X" ]; then
      printf '%s\n' "$3 $4" >> calls
      echo true > state
      printf '{"archived":true,"open_issues_count":0}'
    else
      if [ -f state ]; then
        echo "gh: Internal Server Error (HTTP 500)" >&2
        exit 1
      fi
      printf '{"archived":false,"open_issues_count":0}'
    fi ;;
  *) exit 91 ;;
esac
"##;
    let env = stub("github", body).env("INITIAL", "false");
    let argv = args("archive", "acme/widget", "github", "acme/widget", &[]);
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "{}", out.stdout);
    let error = &parse_envelope(&out.stdout)["error"];
    assert_eq!(error["code"], "repo_readback_unverified");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|m| m.contains("read-back failed")),
        "message must flag the unverified read-back: {error:?}"
    );
    // The mutation did run.
    assert!(env.tempdir.path().join("calls").exists());
}

#[test]
fn delete_readback_failure_reports_readback_unverified() {
    // The delete is accepted but the verification read fails with a 5xx; the
    // repository may already be gone, so the outcome must not read as
    // "nothing happened".
    let body = r##"#!/bin/sh
printf '%s\n' "$*" >> all_calls
case "$1" in
  api)
    if [ "$2" = "-X" ]; then
      printf '%s\n' "$3 $4" >> calls
      touch mutated
      printf ''
    else
      if [ -e mutated ]; then
        echo "gh: Internal Server Error (HTTP 500)" >&2
        exit 1
      fi
      printf '{"archived":true,"open_issues_count":0}'
    fi ;;
  *) exit 91 ;;
esac
"##;
    let env = stub("github", body).env("INITIAL", "true");
    let argv = args(
        "delete",
        "acme/widget",
        "github",
        "acme/widget",
        &["--confirm", "acme/widget", "--allow-unarchived"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_ne!(out.code, 0, "{}", out.stdout);
    let error = &parse_envelope(&out.stdout)["error"];
    assert_eq!(error["code"], "repo_delete_readback_unverified");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|m| m.contains("read-back failed")),
        "message must flag the unverified read-back: {error:?}"
    );
    // The delete did run.
    assert!(env.tempdir.path().join("calls").exists());
}

// ----- Tier B: GitLab dry-run counts ----------------------------------------

#[test]
fn delete_gitlab_dry_run_reports_zero_counts_from_empty_lists() {
    let env = stub("gitlab", GLAB_STUB).env("INITIAL", "true");
    let argv = args(
        "delete",
        "acme/widget",
        "gitlab",
        "acme/widget",
        &["--confirm", "acme/widget", "--dry-run"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let will_lose = &parse_envelope(&out.stdout)["data"]["will_lose"];
    assert_eq!(will_lose["open_issues_count"], 0);
    assert_eq!(will_lose["open_merge_requests_count"], 0);
    match will_lose["counts_note"].as_str() {
        None | Some("") => {}
        Some(note) => panic!("successful list calls must not report a note: {note}"),
    }
    // No mutation may have run during dry-run.
    assert!(!env.tempdir.path().join("calls").exists());
}

#[test]
fn delete_gitlab_dry_run_reports_unavailable_counts_when_list_calls_fail() {
    let body = r##"#!/bin/sh
printf '%s\n' "$*" >> all_calls
method=GET; path=""
case "$2" in
  --hostname) method=GET; path="$4" ;;
  --method)
    method="$3"
    if [ "$4" = "--hostname" ]; then path="$6"; else path="$5"; fi ;;
  *) exit 91 ;;
esac
case "$method $path" in
  "GET projects/acme%2Fwidget")
    printf '{"archived":true,"marked_for_deletion_on":null}' ;;
  "GET projects/acme%2Fwidget/issues?"*) echo "400 Bad Request" >&2; exit 1 ;;
  "GET projects/acme%2Fwidget/merge_requests?"*) echo "400 Bad Request" >&2; exit 1 ;;
  *) exit 91 ;;
esac
"##;
    let env = stub("gitlab", body).env("INITIAL", "true");
    let argv = args(
        "delete",
        "acme/widget",
        "gitlab",
        "acme/widget",
        &["--confirm", "acme/widget", "--dry-run"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let will_lose = &parse_envelope(&out.stdout)["data"]["will_lose"];
    assert_eq!(will_lose["open_issues_count"], serde_json::Value::Null);
    assert_eq!(
        will_lose["counts_note"],
        "counts unavailable: issue list call failed"
    );
}

#[test]
fn archive_dry_run_warning_does_not_mention_delete_confirm() {
    // The dry-run warning is action-specific: archive/unarchive never mention
    // the delete confirmation flag.
    let env = stub("github", GH_STUB).env("INITIAL", "false");
    let argv = args(
        "archive",
        "acme/widget",
        "github",
        "acme/widget",
        &["--dry-run"],
    );
    let out = run_forge_cli(&env, &argv);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let warnings = parse_envelope(&out.stdout)["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        warnings.iter().any(|w| w
            .as_str()
            .is_some_and(|s| s.contains("no backend is invoked"))),
        "dry-run must warn that no mutation runs: {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .all(|w| !w.as_str().is_some_and(|s| s.contains("--confirm"))),
        "archive dry-run must not mention the delete confirmation: {warnings:?}"
    );
}

#[test]
fn github_write_404_after_read_names_admin_role() {
    for action in ["archive", "unarchive", "delete"] {
        let env = stub("github", GH_STUB)
            .env(
                "INITIAL",
                if action == "archive" { "false" } else { "true" },
            )
            .env("WRITE_404", "1");
        let extra: &[&str] = if action == "delete" {
            &["--confirm", "acme/widget"]
        } else {
            &[]
        };
        let out = run_forge_cli(
            &env,
            &args(action, "acme/widget", "github", "acme/widget", extra),
        );
        let error = &parse_envelope(&out.stdout)["error"];
        assert_eq!(error["code"], format!("repo_{action}_forbidden"), "{error}");
        assert_eq!(out.code, 65);
        assert!(error["message"].as_str().unwrap().contains("admin"));
    }
}

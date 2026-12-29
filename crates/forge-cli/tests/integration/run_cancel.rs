//! Hermetic workflow-run cancellation fencing, single-write, and receipts.
use super::support::{StubEnv, parse_envelope, run_forge_cli};
use pretty_assertions::{assert_eq, assert_ne};
use std::fs;

const RUN_HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PR_HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const STUB: &str = r#"#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
path = next((a for a in args if a.startswith('repos/')), 'user')
post = 'POST' in args
root = os.environ['FIXTURE_ROOT']
actor = 'account-b' if os.environ.get('GH_TOKEN') == 'fixture-b' else 'account-a'
if args[:2] == ['api', 'graphql']:
    assert 'base=release/next' in args and 'headCommit' in ' '.join(args)
    with open(root + '/calls', 'a') as f: f.write('QUEUE\n')
    print(os.environ['QUEUE'])
    sys.exit(0)
if path == 'user':
    print(json.dumps({'login': actor})); sys.exit(0)
with open(root + '/calls', 'a') as f: f.write(('POST ' if post else 'GET ') + path + '\n')
posted = os.path.exists(root + '/posted')
lag = bool(os.environ.get('CANCEL_LAG'))
null_head = bool(os.environ.get('RUN_NULL_HEAD'))
run = {'id': 42, 'head_sha': 'a' * 40, 'head_branch': (None if null_head else os.environ.get('RUN_BRANCH', 'feature')), 'status': ('completed' if posted and not lag else os.environ.get('RUN_STATUS', 'in_progress')), 'conclusion': (os.environ.get('POST_CONCLUSION', 'cancelled') if posted and not lag else os.environ.get('RUN_CONCLUSION')), 'html_url': 'https://github.com/example/widget/actions/runs/42', 'head_repository': (None if null_head else {'full_name': os.environ.get('RUN_REPO', 'example/widget')}), 'pull_requests': json.loads(os.environ.get('RUN_PRS', '[{"number": 7}]'))}
run['head_sha'] = os.environ.get('RUN_SHA', run['head_sha'])
run['event'] = os.environ.get('RUN_EVENT', 'pull_request')
if post:
    with open(root + '/posted', 'a') as f: f.write(path + '\n')
    if os.environ.get('POST_FAIL'):
        print('provider unavailable', file=sys.stderr); sys.exit(1)
    if path.endswith('/comments'):
        if os.environ.get('COMMENT_FAIL'):
            print('provider unavailable', file=sys.stderr); sys.exit(1)
        with open(root + '/comment', 'w') as f: f.write(' '.join(args))
        print('https://github.com/example/widget/pull/7#issuecomment-1')
    sys.exit(0)
if '/pulls/' in path:
    print(json.dumps({'number': int(path.rsplit('/', 1)[-1]), 'head': {'sha': os.environ.get('PR_HEAD', 'b' * 40), 'ref': os.environ.get('PR_REF', 'feature'), 'repo': {'full_name': os.environ.get('PR_REPO', 'example/widget')}}}))
elif path.endswith('/runs/42'):
    if posted and os.environ.get('RECEIPT_FAIL'):
        print('provider unavailable', file=sys.stderr); sys.exit(1)
    print(json.dumps(run))
else:
    print('unexpected fixture request: ' + path, file=sys.stderr); sys.exit(9)
"#;

#[path = "cancel_group.rs"]
mod merge_group;

fn fixture() -> StubEnv {
    let stub = StubEnv::new().gh_stub(STUB);
    let root = stub.tempdir.path().to_string_lossy().into_owned();
    stub.env("FIXTURE_ROOT", root)
}
fn invoke(stub: &StubEnv, args: &[&str]) -> super::support::CmdOutput {
    let mut argv = vec![
        "--provider",
        "github",
        "--repo",
        "example/widget",
        "--format",
        "json",
        "run",
        "cancel",
        "42",
        "--pr",
        "7",
        "--expected-head",
        PR_HEAD,
    ];
    argv.extend_from_slice(args);
    run_forge_cli(stub, &argv)
}
fn invoke_current_head(stub: &StubEnv, args: &[&str]) -> super::support::CmdOutput {
    invoke_current_head_at(stub, RUN_HEAD, args)
}
fn invoke_current_head_at(stub: &StubEnv, head: &str, args: &[&str]) -> super::support::CmdOutput {
    let mut argv = vec!["--current-head", "--reason", "urgent fix needs the runner"];
    argv.extend_from_slice(args);
    let mut full = vec![
        "--provider",
        "github",
        "--repo",
        "example/widget",
        "--format",
        "json",
        "run",
        "cancel",
        "42",
        "--pr",
        "7",
        "--expected-head",
        head,
    ];
    full.extend(argv);
    run_forge_cli(stub, &full)
}
fn posts(stub: &StubEnv) -> String {
    fs::read_to_string(stub.tempdir.path().join("posted")).unwrap_or_default()
}
fn calls(stub: &StubEnv) -> String {
    fs::read_to_string(stub.tempdir.path().join("calls")).unwrap_or_default()
}

#[test]
fn run_cancel_cancels_a_superseded_run_and_reads_it_back() {
    let stub = fixture();
    let out = invoke(&stub, &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    assert_eq!(
        posts(&stub),
        "repos/example/widget/actions/runs/42/cancel\n"
    );
    let data = parse_envelope(&out.stdout)["data"].clone();
    assert_eq!(data["outcome"], "cancelled");
    assert_eq!(data["status"], "completed");
    assert_eq!(data["conclusion"], "cancelled");
    assert_eq!(data["run_head_sha"], RUN_HEAD);
    assert_eq!(data["current_head"], PR_HEAD);
    assert_eq!(data["prior_status"], "in_progress");
    assert_eq!(data["cancel_requested"], true);
    // Read-before-write ordering: run, then PR, then the single write, then
    // one bounded receipt read.
    assert_eq!(
        calls(&stub),
        "GET repos/example/widget/actions/runs/42\n\
         GET repos/example/widget/pulls/7\n\
         POST repos/example/widget/actions/runs/42/cancel\n\
         GET repos/example/widget/actions/runs/42\n"
    );
}

#[test]
fn run_cancel_refuses_the_current_head_run() {
    let stub = fixture().env("PR_HEAD", RUN_HEAD);
    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "example/widget",
            "--format",
            "json",
            "run",
            "cancel",
            "42",
            "--pr",
            "7",
            "--expected-head",
            RUN_HEAD,
        ],
    );
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    assert!(out.stdout.contains("run_is_current_head"));
    assert!(posts(&stub).is_empty());
}

#[test]
fn run_cancel_refuses_runs_of_another_pr_branch_or_fork() {
    for stub in [
        fixture().env("RUN_PRS", "[{\"number\": 8}]"),
        fixture().env("RUN_PRS", "[]").env("RUN_BRANCH", "other"),
        fixture().env("RUN_REPO", "fork/widget"),
    ] {
        let out = invoke(&stub, &[]);
        assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
        assert!(out.stdout.contains("run_pr_mismatch"));
        assert!(posts(&stub).is_empty());
    }
    // An empty association list from GitHub is accepted when the branch and
    // repository match (card assumption A1).
    let stub = fixture().env("RUN_PRS", "[]");
    let out = invoke(&stub, &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    assert_eq!(
        posts(&stub),
        "repos/example/widget/actions/runs/42/cancel\n"
    );
}

#[test]
fn run_cancel_refuses_a_deleted_fork_run_without_head_fields() {
    // A run from a deleted fork reports null head fields. The ownership
    // fence refuses it fail closed, before any write; it is not an invalid
    // response.
    let stub = fixture().env("RUN_NULL_HEAD", "1");
    let out = invoke(&stub, &[]);
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    assert!(out.stdout.contains("run_pr_mismatch"));
    assert!(posts(&stub).is_empty());
}

#[test]
fn run_cancel_refuses_a_stale_expected_head() {
    let stub = fixture();
    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "example/widget",
            "--format",
            "json",
            "run",
            "cancel",
            "42",
            "--pr",
            "7",
            "--expected-head",
            "cccccccccccccccccccccccccccccccccccccccc",
        ],
    );
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    assert!(out.stdout.contains("pr_head_mismatch"));
    assert!(posts(&stub).is_empty());
}

#[test]
fn run_cancel_completed_run_is_a_noop() {
    let stub = fixture()
        .env("RUN_STATUS", "completed")
        .env("RUN_CONCLUSION", "success");
    let out = invoke(&stub, &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = parse_envelope(&out.stdout)["data"].clone();
    assert_eq!(data["outcome"], "already_completed");
    assert_eq!(data["cancel_requested"], false);
    assert_eq!(data["conclusion"], "success");
    assert!(posts(&stub).is_empty());
    // The fences run before the no-op check: a completed run of another PR
    // is refused, not reported.
    let stub = fixture()
        .env("RUN_STATUS", "completed")
        .env("RUN_CONCLUSION", "success")
        .env("RUN_PRS", "[{\"number\": 8}]");
    let out = invoke(&stub, &[]);
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    assert!(out.stdout.contains("run_pr_mismatch"));
    assert!(posts(&stub).is_empty());
}

#[test]
fn run_cancel_selected_identity_is_audited() {
    let stub = fixture();
    let config = stub.tempdir.path().join("config");
    fs::create_dir_all(config.join("forge-cli")).unwrap();
    fs::write(
        config.join("forge-cli/identity.toml"),
        r#"version=1
[credentials.b]
kind='env'
name='FIXTURE_WRITE_B'
[profiles.b]
expected_login='account-b'
credential='b'
commit_name='Example Contributor'
commit_email='contributor@example.invalid'
signing_fingerprint='BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB'
operations=['api_read','api_write']
[principals.writer]
profiles=['b']
[[rules]]
id='writer'
principal='writer'
profile='b'
repo='github.com/example/widget'
"#,
    )
    .unwrap();
    let stub = stub
        .env("XDG_CONFIG_HOME", config.to_string_lossy())
        .env("FORGE_IDENTITY_PRINCIPAL", "writer")
        .env("FIXTURE_WRITE_B", "fixture-b")
        .env("GH_TOKEN", "ambient-canary");
    let out = invoke(&stub, &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let audit = fs::read_to_string(
        stub.tempdir
            .path()
            .join("xdg-state/forge-cli/identity-audit.jsonl"),
    )
    .unwrap();
    assert!(audit.contains("account-b"));
    assert!(audit.contains("api_write"));
    assert!(audit.contains("execution_succeeded"));
    for canary in ["fixture-b", "ambient-canary"] {
        assert!(!out.stdout.contains(canary));
        assert!(!out.stderr.contains(canary));
        assert!(!audit.contains(canary));
    }
    // A policy granting only api_read is refused before any further write.
    let policy_path = config.join("forge-cli/identity.toml");
    let policy = fs::read_to_string(&policy_path).unwrap();
    fs::write(
        &policy_path,
        policy.replace("'api_read','api_write'", "'api_read'"),
    )
    .unwrap();
    let denied = invoke(&stub, &[]);
    assert_eq!(denied.code, 65, "{}", denied.stdout);
    assert_eq!(posts(&stub).lines().count(), 1);
}

#[test]
fn run_cancel_declares_write_effect_and_rejects_invalid_arguments() {
    let stub = fixture();
    let out = run_forge_cli(
        &stub,
        &[
            "operation-effect",
            "--format",
            "json",
            "--",
            "run",
            "cancel",
            "42",
            "--pr",
            "7",
            "--expected-head",
            PR_HEAD,
        ],
    );
    assert_eq!(out.code, 0, "{}", out.stdout);
    let data = parse_envelope(&out.stdout)["data"].clone();
    assert_eq!(data["operation"], "run.cancel");
    assert_eq!(data["effect"], "mutation");
    assert_eq!(data["provider_effect"], "network_write");
    for args in [
        vec![
            "--provider",
            "github",
            "--repo",
            "example/widget",
            "--format",
            "json",
            "run",
            "cancel",
            "0",
            "--pr",
            "7",
            "--expected-head",
            PR_HEAD,
        ],
        vec![
            "--provider",
            "github",
            "--repo",
            "example/widget",
            "--format",
            "json",
            "run",
            "cancel",
            "42",
            "--pr",
            "0",
            "--expected-head",
            PR_HEAD,
        ],
        vec![
            "--provider",
            "github",
            "--repo",
            "example/widget",
            "--format",
            "json",
            "run",
            "cancel",
            "42",
            "--pr",
            "7",
            "--expected-head",
            "abc123",
        ],
    ] {
        let out = run_forge_cli(&stub, &args);
        assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    }
    // A missing --pr is a clap parse error.
    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "example/widget",
            "--format",
            "json",
            "run",
            "cancel",
            "42",
            "--expected-head",
            PR_HEAD,
        ],
    );
    assert_eq!(out.code, 64, "{} {}", out.stdout, out.stderr);
    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "gitlab",
            "--repo",
            "example/widget",
            "--format",
            "json",
            "run",
            "cancel",
            "42",
            "--pr",
            "7",
            "--expected-head",
            PR_HEAD,
        ],
    );
    assert_eq!(out.code, 64, "{} {}", out.stdout, out.stderr);
    assert!(out.stdout.contains("provider_unsupported"));
    assert!(posts(&stub).is_empty());
}

#[test]
fn run_cancel_dry_run_and_single_write() {
    let stub = fixture();
    let out = invoke(&stub, &["--dry-run"]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let plan = parse_envelope(&out.stdout)["data"]["plan"].to_string();
    assert!(plan.contains("POST"), "{}", plan);
    assert!(plan.contains("/runs/42/cancel"), "{}", plan);
    assert!(posts(&stub).is_empty());
    // Dry-run against the current-head run still fails closed.
    let stub = fixture().env("PR_HEAD", RUN_HEAD);
    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "example/widget",
            "--format",
            "json",
            "run",
            "cancel",
            "42",
            "--pr",
            "7",
            "--expected-head",
            RUN_HEAD,
            "--dry-run",
        ],
    );
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    assert!(posts(&stub).is_empty());
    // A failed POST is returned as-is and never replayed.
    let stub = fixture().env("POST_FAIL", "1");
    let out = invoke(&stub, &[]);
    assert_ne!(out.code, 0);
    assert_eq!(posts(&stub).lines().count(), 1);
    // A lagging cancel with a zero receipt budget reports pending after one
    // probe, with exactly one POST.
    let stub = fixture().env("CANCEL_LAG", "1");
    let out = invoke(&stub, &["--receipt-timeout-secs", "0"]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = parse_envelope(&out.stdout)["data"].clone();
    assert_eq!(data["outcome"], "pending");
    assert_eq!(posts(&stub).lines().count(), 1);
}

#[test]
fn run_cancel_records_a_failed_receipt_read_without_failing() {
    // The write already succeeded: a failed receipt read is recorded in the
    // receipt and never fails the command or invites a second write.
    let stub = fixture().env("RECEIPT_FAIL", "1");
    let out = invoke(&stub, &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = parse_envelope(&out.stdout)["data"].clone();
    assert_eq!(data["outcome"], "pending");
    assert_eq!(data["cancel_requested"], true);
    assert_eq!(data["receipt_error"], "backend_error");
    assert_eq!(posts(&stub).lines().count(), 1);
}

#[test]
fn run_cancel_current_head_cancels_a_queued_run_and_comments_the_reason() {
    let stub = fixture()
        .env("PR_HEAD", RUN_HEAD)
        .env("RUN_STATUS", "queued");
    let out = invoke_current_head(&stub, &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    assert_eq!(
        posts(&stub),
        "repos/example/widget/actions/runs/42/cancel\n\
         repos/example/widget/issues/7/comments\n"
    );
    let data = parse_envelope(&out.stdout)["data"].clone();
    assert_eq!(data["outcome"], "cancelled");
    assert_eq!(data["prior_status"], "queued");
    assert_eq!(data["run_head_sha"], RUN_HEAD);
    assert_eq!(data["reason"], "urgent fix needs the runner");
    assert_eq!(
        data["comment_url"],
        "https://github.com/example/widget/pull/7#issuecomment-1"
    );
    let comment = fs::read_to_string(stub.tempdir.path().join("comment")).unwrap();
    assert!(comment.contains("urgent fix needs the runner"), "{comment}");
}

#[test]
fn run_cancel_current_head_refuses_in_progress_unless_forced() {
    let stub = fixture().env("PR_HEAD", RUN_HEAD);
    let out = invoke_current_head(&stub, &[]);
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    assert!(out.stdout.contains("run_in_progress"));
    assert!(posts(&stub).is_empty());
    let out = invoke_current_head(&stub, &["--force-running"]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    assert_eq!(
        parse_envelope(&out.stdout)["data"]["prior_status"],
        "in_progress"
    );
    assert_eq!(posts(&stub).lines().count(), 2);
}

#[test]
fn run_cancel_current_head_flags_are_all_or_nothing_and_leave_default_unchanged() {
    // --current-head without --reason, and --reason or --force-running without
    // --current-head, are clap errors before any provider call.
    let stub = fixture().env("PR_HEAD", RUN_HEAD);
    for extra in [
        vec!["--current-head"],
        vec!["--reason", "why"],
        vec!["--force-running"],
    ] {
        let mut argv = vec![
            "--provider",
            "github",
            "--repo",
            "example/widget",
            "--format",
            "json",
            "run",
            "cancel",
            "42",
            "--pr",
            "7",
            "--expected-head",
            RUN_HEAD,
        ];
        argv.extend(extra);
        assert_eq!(run_forge_cli(&stub, &argv).code, 64);
    }
    // A superseded run is refused under --current-head, with no write.
    let stub = fixture().env("RUN_STATUS", "queued");
    let out = invoke_current_head(&stub, &[]);
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    assert!(out.stdout.contains("pr_head_mismatch"));
    assert!(posts(&stub).is_empty());
    // Default behaviour stays superseded-only and carries no new receipt fields.
    let stub = fixture().env("RUN_STATUS", "queued");
    let out = invoke(&stub, &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = parse_envelope(&out.stdout)["data"].clone();
    for key in ["reason", "comment_url", "comment_error"] {
        assert!(data.get(key).is_none(), "{key}");
    }
    assert_eq!(
        posts(&stub),
        "repos/example/widget/actions/runs/42/cancel\n"
    );
}

#[test]
fn run_cancel_current_head_comments_only_when_the_run_is_cancelled() {
    // The queued run finished successfully between the read and the cancel:
    // the PR must not be told it was cancelled.
    let stub = fixture()
        .env("PR_HEAD", RUN_HEAD)
        .env("RUN_STATUS", "queued")
        .env("POST_CONCLUSION", "success");
    let out = invoke_current_head(&stub, &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = parse_envelope(&out.stdout)["data"].clone();
    assert_eq!(data["outcome"], "completed");
    assert_eq!(data["comment_error"], "run_not_cancelled");
    assert!(data.get("comment_url").is_none());
    assert_eq!(
        posts(&stub),
        "repos/example/widget/actions/runs/42/cancel\n"
    );
    // A cancel still pending after the receipt budget is not announced either.
    let stub = fixture()
        .env("PR_HEAD", RUN_HEAD)
        .env("RUN_STATUS", "queued")
        .env("CANCEL_LAG", "1");
    let out = invoke_current_head(&stub, &["--receipt-timeout-secs", "0"]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = parse_envelope(&out.stdout)["data"].clone();
    assert_eq!(data["outcome"], "pending");
    assert_eq!(data["comment_error"], "cancel_pending");
    assert_eq!(
        posts(&stub),
        "repos/example/widget/actions/runs/42/cancel\n"
    );
}

#[test]
fn run_cancel_current_head_refuses_before_any_write() {
    // The PR head is new and the run is on an older head.
    let stub = fixture().env("RUN_STATUS", "queued");
    let out = invoke_current_head_at(&stub, PR_HEAD, &[]);
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    assert!(out.stdout.contains("run_not_current_head"));
    assert!(posts(&stub).is_empty());
    // A status that is neither queued, waiting nor (forced) in progress.
    let stub = fixture()
        .env("PR_HEAD", RUN_HEAD)
        .env("RUN_STATUS", "requested");
    let out = invoke_current_head(&stub, &["--force-running"]);
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    assert!(out.stdout.contains("run_status_not_cancellable"));
    assert!(posts(&stub).is_empty());
    // A blank reason is refused before any write.
    let stub = fixture()
        .env("PR_HEAD", RUN_HEAD)
        .env("RUN_STATUS", "queued");
    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "example/widget",
            "--format",
            "json",
            "run",
            "cancel",
            "42",
            "--pr",
            "7",
            "--expected-head",
            RUN_HEAD,
            "--current-head",
            "--reason",
            "  ",
        ],
    );
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    assert!(out.stdout.contains("reason_invalid"));
    assert!(posts(&stub).is_empty());
}

#[test]
fn run_cancel_current_head_records_a_failed_comment_without_failing() {
    let stub = fixture()
        .env("PR_HEAD", RUN_HEAD)
        .env("RUN_STATUS", "queued")
        .env("COMMENT_FAIL", "1");
    let out = invoke_current_head(&stub, &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = parse_envelope(&out.stdout)["data"].clone();
    assert_eq!(data["outcome"], "cancelled");
    assert_eq!(data["comment_error"], "backend_error");
    assert!(data.get("comment_url").is_none());
    // The cancel is never replayed after the comment fails.
    assert_eq!(posts(&stub).matches("/cancel").count(), 1);
}

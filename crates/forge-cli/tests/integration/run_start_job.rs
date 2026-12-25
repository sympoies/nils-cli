//! Hermetic GitLab manual-job start: fencing, one start request, refusals, and receipts.
use super::support::{CmdOutput, StubEnv, parse_envelope, run_forge_cli};
use pretty_assertions::assert_eq;
use std::fs;

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER_HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const START: &str = "POST projects/example%2Fwidget/jobs/7/play";
/// Answers like `glab api`: the status line and headers first with `--include`, the
/// provider message and `(HTTP <status>)` on stderr, and exit 1 for a failed request.
const STUB: &str = r#"#!/usr/bin/env python3
import json, os, sys
from urllib.parse import urlsplit, parse_qs
args = sys.argv[1:]
target = next(a for a in args if a.startswith('projects/'))
post = 'POST' in args
root = os.environ['FIXTURE_ROOT']
with open(root + '/calls', 'a') as f: f.write(('POST ' if post else 'GET ') + target + '\n')
url = urlsplit(target)
path = url.path[len('projects/example%2Fwidget/'):]
page = int(parse_qs(url.query).get('page', ['1'])[0])
posted = os.path.exists(root + '/posted')
SHA = 'a' * 40
REASON = {200: 'OK', 400: 'Bad Request', 403: 'Forbidden', 409: 'Conflict', 429: 'Too Many Requests', 502: 'Bad Gateway'}
def answer(status, body, message=None):
    if '--include' in args: sys.stdout.write('HTTP/2.0 %d %s\r\nContent-Type: application/json\r\n\r\n' % (status, REASON[status]))
    sys.stdout.write(body if isinstance(body, str) else json.dumps(body))
    if status >= 400:
        sys.stderr.write('glab: %s (HTTP %d)\n' % (message, status)); sys.exit(1)
    sys.exit(0)
def refuse(status, message): answer(status, {'message': message}, message)
def job(id, name, status='manual'):
    return {'id': id, 'name': name, 'status': status, 'stage': 'deploy', 'created_at': '2026-01-02T03:04:05.678Z', 'pipeline': {'id': 42, 'sha': SHA}, 'web_url': 'https://gitlab.example.com/example/widget/-/jobs/%d' % id}
state = os.environ.get('JOB_STATUS', 'manual')
if post:
    with open(root + '/posted', 'a') as f: f.write(target + '\n')
    mode = os.environ.get('START', 'ok')
    if mode == 'ok': answer(200, job(7, 'deploy-uat', 'pending'))
    if mode == 'other-job': answer(200, job(9, 'deploy-uat', 'pending'))
    if mode == 'forbidden': refuse(403, '403 Forbidden')
    if mode == 'unplayable': refuse(400, '400 Bad request - Unplayable Job')
    if mode == 'conflict': refuse(409, '409 Conflict')
    if mode == 'limited': refuse(429, 'API rate limit exceeded')
    if mode == 'gateway': refuse(502, '502 Bad Gateway')
    if mode == 'unreadable': answer(200, '<html>')
    if mode == 'lost': sys.stderr.write('Post "https://gitlab.example.com/api/v4/": EOF\n'); sys.exit(1)
if path == 'pipelines/42':
    answer(200, {'id': 42, 'sha': SHA, 'ref': 'main', 'web_url': 'https://gitlab.example.com/example/widget/-/pipelines/42'})
if path == 'pipelines/42/jobs':
    if page == 1: answer(200, [job(1000 + i, 'unit %d/100' % i, 'success') for i in range(100)])
    if page == 2:
        last = [job(7, 'deploy-uat', state), job(6, 'deploy-uat-extra')]
        if os.environ.get('TWIN'): last.append(job(8, 'deploy-uat'))
        answer(200, last)
if path in ('jobs/7', 'jobs/9'):
    if posted and os.environ.get('READBACK_FAIL'): refuse(502, '502 Bad Gateway')
    now = os.environ.get('AFTER', 'running') if posted else os.environ.get('REREAD_STATUS', state)
    answer(200, job(int(path[5:]), 'deploy-uat', now))
if path == 'deployments':
    if os.environ.get('DEPLOYMENTS_FAIL'): refuse(403, '403 Forbidden')
    if page == 1: answer(200, [{'id': 500 + i, 'environment': {'name': 'production'}, 'deployable': None if i == 0 else {'id': 2000 + i}} for i in range(100)])
    answer(200, [] if os.environ.get('NO_ENVIRONMENT') else [{'id': 31, 'environment': {'name': 'uat'}, 'deployable': {'id': 7}}])
if path == 'deployments/31':
    answer(200, {'id': 31, 'pending_approval_count': int(os.environ.get('PENDING_APPROVALS', '0'))})
sys.stderr.write('unexpected fixture request: ' + target); sys.exit(9)
"#;

fn fixture() -> StubEnv {
    let stub = StubEnv::new().glab_stub(STUB);
    let root = stub.tempdir.path().to_string_lossy().into_owned();
    stub.env("FIXTURE_ROOT", root)
}
fn invoke_on(stub: &StubEnv, provider: &str, args: &[&str]) -> CmdOutput {
    let mut argv = vec![
        "--provider",
        provider,
        "--repo",
        "example/widget",
        "--format",
        "json",
        "run",
        "start-job",
        "42",
    ];
    argv.extend_from_slice(args);
    run_forge_cli(stub, &argv)
}
fn start(stub: &StubEnv) -> CmdOutput {
    invoke_on(
        stub,
        "gitlab",
        &["--job-name", "deploy-uat", "--expected-head", HEAD],
    )
}
fn calls(stub: &StubEnv) -> Vec<String> {
    fs::read_to_string(stub.tempdir.path().join("calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}
fn starts(stub: &StubEnv) -> usize {
    calls(stub).iter().filter(|c| c.starts_with("POST")).count()
}
fn data(out: &CmdOutput) -> serde_json::Value {
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    parse_envelope(&out.stdout)["data"].clone()
}
/// The error of a refused invocation, after checking its exit code and kind.
fn refusal(out: &CmdOutput, code: i32, kind: &str) -> serde_json::Value {
    assert_eq!(out.code, code, "{} {}", out.stdout, out.stderr);
    let error = parse_envelope(&out.stdout)["error"].clone();
    assert_eq!(error["code"], kind, "{error}");
    error
}

#[test]
fn run_start_job_starts_the_named_job_once_and_reads_it_back() {
    let stub = fixture();
    let data = data(&start(&stub));
    assert_eq!(data["outcome"], "started");
    assert_eq!(data["prior_status"], "manual");
    assert_eq!(data["status"], "running");
    assert_eq!(data["job_id"], 7);
    assert_eq!(data["started_job_id"], 7);
    assert_eq!(
        data["url"],
        "https://gitlab.example.com/example/widget/-/jobs/7"
    );
    assert_eq!(data["environment"], "uat");
    // The job is read again right before the only write and once after it.
    let calls = calls(&stub);
    assert_eq!(
        calls[calls.len() - 3..],
        [
            "GET projects/example%2Fwidget/jobs/7",
            START,
            "GET projects/example%2Fwidget/jobs/7",
        ]
    );
    assert_eq!(starts(&stub), 1);
}

#[test]
fn run_start_job_dry_run_shows_the_target_without_a_write() {
    let stub = fixture();
    let out = invoke_on(&stub, "gitlab", &["--job-name", "deploy-uat", "--dry-run"]);
    let data = data(&out);
    assert_eq!(data["host"], "gitlab.com");
    assert_eq!(data["project"], "example/widget");
    assert_eq!(data["pipeline_id"], 42);
    assert_eq!(data["ref"], "main");
    assert_eq!(data["head_sha"], HEAD);
    assert_eq!(data["job_name"], "deploy-uat");
    assert_eq!(data["job_id"], 7);
    assert_eq!(data["environment"], "uat");
    assert_eq!(data["environment_status"], "named");
    assert!(data["plan"].to_string().contains("jobs/7/play"), "{data}");
    assert_eq!(starts(&stub), 0);

    // No environment and an unreadable environment are different answers.
    for (key, status) in [
        ("NO_ENVIRONMENT", "none"),
        ("DEPLOYMENTS_FAIL", "unavailable"),
    ] {
        let stub = fixture().env(key, "1");
        let data = self::data(&invoke_on(&stub, "gitlab", &["--job", "7", "--dry-run"]));
        assert_eq!(data["environment"], serde_json::Value::Null);
        assert_eq!(data["environment_status"], status);
        let text = run_forge_cli(
            &stub,
            &[
                "--provider",
                "gitlab",
                "--repo",
                "example/widget",
                "run",
                "start-job",
                "42",
                "--job",
                "7",
                "--dry-run",
            ],
        );
        let line = format!("environment: {status}");
        assert!(text.stdout.contains(&line), "{}", text.stdout);
        assert!(text.stdout.contains(HEAD), "{}", text.stdout);
        assert_eq!(starts(&stub), 0);
    }
}

#[test]
fn run_start_job_requires_the_expected_pipeline_commit() {
    for (extra, kind) in [
        (vec![], "expected_head_required"),
        (vec!["--expected-head", "abc123"], "expected_head_invalid"),
        (
            vec!["--expected-head", OTHER_HEAD],
            "pipeline_head_mismatch",
        ),
        (
            vec!["--expected-head", OTHER_HEAD, "--dry-run"],
            "pipeline_head_mismatch",
        ),
    ] {
        let stub = fixture();
        let args = [&["--job-name", "deploy-uat"][..], &extra[..]].concat();
        refusal(&invoke_on(&stub, "gitlab", &args), 65, kind);
        assert_eq!(starts(&stub), 0);
    }
}

#[test]
fn run_start_job_refuses_a_job_it_cannot_identify_or_start() {
    for (env, selector, kind) in [
        (None, ["--job-name", "deploy"], "job_not_found"),
        (None, ["--job", "99"], "job_not_found"),
        (
            Some(("TWIN", "1")),
            ["--job-name", "deploy-uat"],
            "job_ambiguous",
        ),
        (
            Some(("JOB_STATUS", "success")),
            ["--job", "7"],
            "job_not_manual",
        ),
        // Someone else started the job after it was looked up.
        (
            Some(("REREAD_STATUS", "running")),
            ["--job", "7"],
            "job_not_manual",
        ),
    ] {
        let mut stub = fixture();
        if let Some((key, value)) = env {
            stub = stub.env(key, value);
        }
        let args = [&selector[..], &["--expected-head", HEAD]].concat();
        refusal(&invoke_on(&stub, "gitlab", &args), 65, kind);
        assert_eq!(starts(&stub), 0, "{kind}");
    }
    // An id still selects one of two jobs that share a name.
    let stub = fixture().env("TWIN", "1");
    let out = invoke_on(&stub, "gitlab", &["--job", "7", "--expected-head", HEAD]);
    assert_eq!(data(&out)["job_id"], 7);
}

#[test]
fn run_start_job_reports_a_provider_refusal_as_that_refusal() {
    for (mode, approvals, code, kind, status) in [
        ("forbidden", "0", 65, "job_start_forbidden", 403),
        ("unplayable", "1", 65, "deployment_approval_required", 400),
        ("unplayable", "0", 65, "job_start_refused", 400),
        ("conflict", "0", 65, "job_start_refused", 409),
        ("limited", "0", 69, "backend_rate_limited", 429),
    ] {
        let stub = fixture()
            .env("START", mode)
            .env("PENDING_APPROVALS", approvals);
        let error = refusal(&start(&stub), code, kind);
        assert_eq!(error["details"]["http_status"], status, "{error}");
        assert_eq!(error["details"]["environment"], "uat");
        assert_eq!(error["details"]["job_id"], 7);
        assert_eq!(starts(&stub), 1, "{mode}");
    }
}

#[test]
fn run_start_job_never_repeats_a_start_with_an_unknown_result() {
    for (mode, cause) in [
        ("lost", "backend_error"),
        ("unreadable", "start_job_response_invalid"),
        ("gateway", "http_502"),
    ] {
        // The job moved on: report what was observed, not a confirmed start.
        let stub = fixture().env("START", mode);
        let data = data(&start(&stub));
        assert_eq!(data["outcome"], "observed", "{mode}");
        assert_eq!(data["start_error"], cause);
        assert_eq!(data["status"], "running");
        assert_eq!(data["started_job_id"], serde_json::Value::Null);
        assert_eq!(starts(&stub), 1, "{mode}");
        // Still manual, or not readable: the outcome stays unknown.
        for (key, value, observed) in [
            ("AFTER", "manual", serde_json::json!("manual")),
            ("READBACK_FAIL", "1", serde_json::Value::Null),
        ] {
            let stub = fixture().env("START", mode).env(key, value);
            let error = refusal(&start(&stub), 69, "job_start_unknown");
            assert_eq!(error["details"]["observed_status"], observed);
            assert_eq!(error["details"]["retryable"], false);
            assert_eq!(starts(&stub), 1, "{mode}");
        }
    }
}

#[test]
fn run_start_job_keeps_a_confirmed_start_when_the_receipt_differs() {
    let stub = fixture().env("READBACK_FAIL", "1");
    let receipt = data(&start(&stub));
    assert_eq!(receipt["outcome"], "started");
    assert_eq!(receipt["status"], "pending");
    assert_eq!(receipt["receipt_error"], "backend_error");
    assert_eq!(starts(&stub), 1);
    // GitLab can run the job as a new one; the receipt follows the job it named.
    let stub = fixture().env("START", "other-job");
    let receipt = data(&start(&stub));
    assert_eq!(receipt["job_id"], 7);
    assert_eq!(receipt["started_job_id"], 9);
    assert_eq!(
        receipt["url"],
        "https://gitlab.example.com/example/widget/-/jobs/9"
    );
}

#[test]
fn run_start_job_is_a_gitlab_write_with_one_job_selector() {
    let stub = fixture();
    let valid = ["--job", "7", "--expected-head", HEAD];
    for provider in ["github", "local"] {
        let out = invoke_on(&stub, provider, &valid);
        refusal(&out, 64, "provider_unsupported");
    }
    for selector in [vec![], vec!["--job", "7", "--job-name", "deploy-uat"]] {
        let args = [&selector[..], &["--expected-head", HEAD]].concat();
        assert_eq!(invoke_on(&stub, "gitlab", &args).code, 64);
    }
    assert!(calls(&stub).is_empty());
    let mut effect = vec![
        "operation-effect",
        "--format",
        "json",
        "--",
        "run",
        "start-job",
        "42",
    ];
    effect.extend(valid);
    let data = data(&run_forge_cli(&stub, &effect));
    assert_eq!(data["operation"], "run.start-job");
    assert_eq!(data["effect"], "mutation");
    assert_eq!(data["provider_effect"], "network_write");
}

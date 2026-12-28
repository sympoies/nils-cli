use super::{
    HEAD, OLD, REVIEWER_UUID, StubEnv, assign_handoff, fixture, parse_envelope, writable_ledger,
};
use nils_test_support::rsa_key::rsa_test_key;
use pretty_assertions::assert_eq;
use std::{fs, os::unix::fs::PermissionsExt};

fn app_fixture() -> StubEnv {
    with_app(writable_ledger(fixture(HEAD, &[], vec![]), &[]))
}

pub(super) fn with_app(stub: StubEnv) -> StubEnv {
    let root = stub.tempdir.path();
    let config = root.join("xdg-config/forge-cli");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("identity.toml"),
        format!(
            include_str!("../../fixtures/comment-app.toml.in"),
            std::process::id()
        ),
    )
    .unwrap();
    let key = config.join("app.pem");
    fs::write(&key, &rsa_test_key().pem).unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    // Check only the request body. Never persist the curl configuration or credentials.
    stub.write_stub("curl", r#"#!/usr/bin/env python3
import hashlib, json, os, pathlib, sys
root = pathlib.Path(__file__).parent
config = sys.stdin.read().splitlines()
def reply(data):
    print('HTTP/2 200 OK\r\n\r\n' + json.dumps(data))
    sys.exit(0)
if 'request = "GET"' in config:
    reply({'permissions': {'issues':'write', 'contents':'read', 'pull_requests':'read'}})
body = next(json.loads(json.loads(line.split(' = ', 1)[1])) for line in config if line.startswith('data = '))
read = {'issues':'read', 'contents':'read', 'pull_requests':'read'}
if body == {'permissions':read}:
    scope = 'read'
elif body == {'repositories':['widgets'], 'permissions':{'issues':'write'}}:
    scope = 'comment'
    body['repositories'] = [{'full_name':'acme/widgets'}]
    body['permissions']['metadata'] = 'read'
    if os.getenv('EXCESS_GRANT'):
        body['permissions']['pull_requests'] = 'write'
else:
    sys.exit(92)
with (root / 'exchanges').open('a') as log:
    print(scope, file=log)
reply(dict(body, token=hashlib.sha256((str(root)+scope).encode()).hexdigest(), expires_at='2999-01-01T00:00:00Z'))
"#);
    fs::rename(root.join("gh"), root.join("ledger-gh")).unwrap();
    let path = format!("{}:/usr/bin:/bin", root.display());
    stub.gh_stub(r#"#!/usr/bin/env python3
import hashlib, json, os, pathlib, sys
root = pathlib.Path(__file__).parent
args = sys.argv[1:]
reader = os.environ['GH_TOKEN'] == os.environ['FIXTURE_READER_CREDENTIAL']
if reader:
    with (root / 'reader-calls').open('a') as log:
        print(' '.join(args[:2]), file=log)
if args[:2] == ['api', 'user'] and reader:
    print('{"login":"fixture-reader"}')
elif os.getenv('LIMIT_LEDGER') and 'comments(first:' in ' '.join(args):
    print('API rate limit exceeded', file=sys.stderr)
    sys.exit(1)
elif args[:2] == ['issue', 'view']:
    if not reader:
        print('API rate limit exceeded', file=sys.stderr)
        sys.exit(1)
    print('{"number":7,"url":"https://github.com/acme/widgets/issues/7","state":"OPEN","title":"Example","labels":[],"assignees":[]}')
elif args[:2] == ['api', 'apps/review-app']:
    print('{"id":201}')
elif args[:2] == ['api', 'graphql'] and 'query=query { viewer { login } }' in args:
    print('{"data":{"viewer":{"login":"review-app[bot]"}}}')
elif args[:2] == ['api', 'installation/repositories?per_page=100']:
    print('HTTP/2 200 OK\r\n\r\n{"repositories":[{"full_name":"acme/widgets"}]}')
else:
    post = args[:2] == ['api','repos/acme/widgets/issues/7/comments'] and '--method' in args and args[args.index('--method')+1] == 'POST'
    scope = 'comment' if post else 'read'
    if os.getenv('GH_TOKEN') != hashlib.sha256((str(root)+scope).encode()).hexdigest():
        sys.exit(93)
    if post and os.getenv('LIMIT_COMMENT'):
        print('API rate limit exceeded', file=sys.stderr)
        sys.exit(1)
    os.execv(root / 'ledger-gh', ['gh'] + args)
"#).env("PATH",path).env("AGENT_REVIEWER_SESSION","").env("FORGE_IDENTITY_PRINCIPAL","publisher")
    .env("FIXTURE_READER_CREDENTIAL", "synthetic-reader")
}

fn audit_records(stub: &StubEnv) -> Vec<serde_json::Value> {
    fs::read_to_string(
        stub.tempdir
            .path()
            .join("xdg-state/forge-cli/identity-audit.jsonl"),
    )
    .unwrap()
    .lines()
    .map(|line| serde_json::from_str(line).unwrap())
    .collect()
}

#[test]
fn throttled_app_read_retries_once_as_the_configured_user() {
    let stub = app_fixture();
    let out = super::run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "issue",
            "view",
            "7",
        ],
    );
    let audit = audit_records(&stub);
    let decisions: Vec<_> = audit
        .iter()
        .filter(|r| r["outcome"] == "read_fallback")
        .collect();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["result"], "attempted");
    assert_eq!(decisions[0]["reason"], "backend_rate_limited");
    assert_eq!(decisions[0]["fallback_profile_id"], "reader");
    assert_eq!(out.code, 0);
    assert_eq!(
        fs::read_to_string(stub.tempdir.path().join("reader-calls")).unwrap(),
        "api user\nissue view\n"
    );
}

#[test]
fn app_assignment_uses_separate_read_and_single_repository_comment_tokens() {
    let stub = app_fixture();
    let out = assign_handoff(&stub, REVIEWER_UUID, OLD, "none", false);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let root = stub.tempdir.path();
    let ledger: Vec<String> =
        serde_json::from_str(&fs::read_to_string(root.join("ledger.json")).unwrap()).unwrap();
    assert_eq!(ledger.len(), 1);
    assert_eq!(
        fs::read_to_string(root.join("exchanges")).unwrap(),
        "read\ncomment\n"
    );
    let audit = fs::read_to_string(root.join("xdg-state/forge-cli/identity-audit.jsonl")).unwrap();
    assert!(audit.contains("\"api_read\""));
    assert!(audit.contains("\"comment_write\""));
    assert!(!audit.contains("\"api_write\""));
}

#[test]
fn throttled_app_comment_is_never_queued() {
    let stub = app_fixture().env("LIMIT_COMMENT", "1");
    let out = assign_handoff(&stub, REVIEWER_UUID, OLD, "none", false);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "backend_rate_limited"
    );
    let pending = stub
        .tempdir
        .path()
        .join("xdg-state/forge-cli/write-queue/pending");
    assert!(!pending.exists() || fs::read_dir(pending).unwrap().next().is_none());
    assert!(!stub.tempdir.path().join("reader-calls").exists());
    let audit = audit_records(&stub);
    assert!(
        audit
            .iter()
            .all(|r| r["outcome"] != "read_fallback" && r["principal"] != "reader")
    );
    let failed: Vec<_> = audit
        .iter()
        .filter(|r| r["outcome"] == "execution_failed")
        .collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["principal"], "publisher");
    assert_eq!(failed[0]["operation"], "comment_write");
    assert_eq!(failed[0]["reason"], "backend_rate_limited");
}

#[test]
fn broader_comment_grant_never_reaches_the_provider() {
    let stub = app_fixture().env("EXCESS_GRANT", "1");
    let out = assign_handoff(&stub, REVIEWER_UUID, OLD, "none", false);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "identity_app_token_unavailable"
    );
    assert_eq!(
        fs::read_to_string(stub.tempdir.path().join("ledger.json")).unwrap(),
        "[]"
    );
}

#[test]
fn throttled_inspection_never_tries_the_configured_user() {
    let stub = app_fixture().env("LIMIT_LEDGER", "1");
    let out = super::inspect_handoff(&stub);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "backend_rate_limited"
    );
    assert!(!stub.tempdir.path().join("reader-calls").exists());
}

use super::{
    HEAD, OLD, REVIEWER_UUID, StubEnv, assign_handoff, fixture, parse_envelope, writable_ledger,
};
use nils_test_support::rsa_key::rsa_test_key;
use pretty_assertions::assert_eq;
use std::{fs, os::unix::fs::PermissionsExt};

fn app_fixture() -> StubEnv {
    let stub = writable_ledger(fixture(HEAD, &[], vec![]), &[]);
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
if args[:2] == ['api', 'apps/review-app']:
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

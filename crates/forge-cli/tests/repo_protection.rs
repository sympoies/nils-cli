//! Governed repository protection, exercised only through a fake provider.
#[allow(dead_code)]
#[path = "integration/support.rs"]
mod support;
use serde_json::{Value, json};
use std::fs;
use support::{CmdOutput, StubEnv, parse_envelope, run_forge_cli};

const POLICY: &str = r#"version=1
[credentials.a]
kind='env'
name='FIXTURE_WRITE_A'
[credentials.b]
kind='env'
name='FIXTURE_WRITE_B'
[profiles.a]
expected_login='account-a'
credential='a'
commit_name='Example Contributor A'
commit_email='a@example.invalid'
signing_fingerprint='AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
operations=['api_read','api_write']
[profiles.b]
expected_login='account-b'
credential='b'
commit_name='Example Contributor B'
commit_email='b@example.invalid'
signing_fingerprint='BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB'
operations=['api_read','api_write']
[principals.writer-a]
profiles=['a']
[principals.writer-b]
profiles=['b']
[[rules]]
id='a'
principal='writer-a'
profile='a'
repo='github.com/example/widget'
[[rules]]
id='b'
principal='writer-b'
profile='b'
repo='github.com/example/widget'
"#;

const GH: &str = r#"#!/bin/sh
case "$GH_TOKEN" in
 fixture-a) actor=account-a;;
 fixture-b) actor=account-b;;
 *) actor=ambient;;
esac
if test "$1:$2" = api:user; then printf '{"login":"%s"}' "$actor"; exit 0; fi
printf '%s' "$actor $*" | tr '\n' ' ' >> calls
printf '\n' >> calls
case "$2" in
 rate_limit) echo '{"resources":{"graphql":{"remaining":4900}}}';;
 graphql)
 case "$*" in
    *"query ForgeProtectionList"*) case "$*" in *"cursor=NEXT"*) cat list2;; *) cat list;; esac;;
    *"query ForgeProtectionGet"*) if test -e sent; then cat after; else cat node; fi;;
    *" --input "*)
     cat "$4" > sent
     case "$ACK" in
      lost) exit 1;;
      throttle) echo 'API rate limit exceeded' >&2; exit 1;;
      partial) echo '{"data":{"updateBranchProtectionRule":{"branchProtectionRule":{"id":"RULE"}}},"errors":[{"message":"do not expose"}]}';;
      *) echo '{"data":{"updateBranchProtectionRule":{"branchProtectionRule":{"id":"RULE"}}}}';;
     esac;;
    *"query ForgeProtectionActors"*) cat actors;;
    *) exit 97;;
 esac;;
 repos/example/widget/rulesets\?*) cat pages;;
 repos/example/widget/rulesets/7*)
 if test -n "$DENIED"; then echo "gh: (HTTP $DENIED)" >&2; exit 1; fi
 case "$*" in
 *" --method PUT "*)
    cat "$6" > sent
    case "$ACK" in
      lost) exit 1;;
      throttle) echo 'API rate limit exceeded' >&2; exit 1;;
    esac
    cat after;;
 *)
    if test -e changed-policy; then cp changed-policy "$XDG_CONFIG_HOME/forge-cli/identity.toml"; fi
    if test -e sent; then cat after; else cat current; fi;;
 esac;;
 *) exit 98;;
esac
"#;

fn with_protection() -> String {
    POLICY.replace("'api_write'", "'api_write','protection_write'")
}

fn fixture(policy: &str, principal: &str) -> StubEnv {
    let stub = StubEnv::new().gh_stub(GH);
    let config = stub.tempdir.path().join("xdg-config/forge-cli");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("identity.toml"), policy).unwrap();
    stub.env("FORGE_IDENTITY_PRINCIPAL", principal)
        .env("FIXTURE_WRITE_A", "fixture-a")
        .env("FIXTURE_WRITE_B", "fixture-b")
        .env("GH_TOKEN", "ambient")
}
fn invoke(stub: &StubEnv, args: &[&str]) -> CmdOutput {
    let mut full = vec![
        "--provider",
        "github",
        "--repo",
        "example/widget",
        "--format",
        "json",
        "repo",
    ];
    full.extend_from_slice(args);
    let out = run_forge_cli(stub, &full);
    assert!(!format!("{}{}", out.stdout, out.stderr).contains("fixture-a"));
    out
}
fn calls(stub: &StubEnv) -> String {
    fs::read_to_string(stub.tempdir.path().join("calls")).unwrap_or_default()
}
fn current() -> Value {
    json!({"id":7,"source_type":"Repository","source":"example/widget","name":"checks","target":"branch","enforcement":"active","bypass_actors":[],"conditions":{"ref_name":{"include":["~DEFAULT_BRANCH"],"exclude":[]}},"rules":[{"type":"deletion"}]})
}

#[test]
fn protection_grant_does_not_authorize_issue_writes() {
    let stub = fixture(
        &POLICY.replace("'api_write'", "'protection_write'"),
        "writer-a",
    );
    let run = |args: &[&str]| {
        let mut full = vec![
            "--provider",
            "github",
            "--repo",
            "example/widget",
            "--format",
            "json",
        ];
        full.extend_from_slice(args);
        run_forge_cli(&stub, &full)
    };
    let explain = run(&["identity", "explain", "--operation", "protection-write"]);
    assert_eq!(explain.code, 0, "{explain:?}");
    assert_eq!(
        parse_envelope(&explain.stdout)["data"]["selection"]["operation"],
        "protection_write"
    );
    let out = run(&["issue", "comment", "1", "--body", "example"]);
    assert!(out.stdout.contains("identity_operation_denied"), "{out:?}");
    assert_ne!(out.code, 0);
    assert!(calls(&stub).is_empty());
}

#[test]
fn ruleset_missing_scope_never_calls_provider() {
    let stub = fixture(
        &POLICY.replace("'api_read','api_write'", "'api_write'"),
        "writer-a",
    );
    let out = invoke(&stub, &["ruleset", "get", "7"]);
    assert!(out.stdout.contains("identity_operation_denied"));
    assert_ne!(out.code, 0);
    assert!(calls(&stub).is_empty());
}
#[test]
fn ruleset_read_requires_identity_and_never_treats_denial_as_empty() {
    let bare = StubEnv::new().gh_stub(GH);
    assert!(
        invoke(&bare, &["ruleset", "list"])
            .stdout
            .contains("identity_required")
    );
    assert!(calls(&bare).is_empty());
    for status in ["403", "404"] {
        let stub = fixture(POLICY, "writer-a").env("DENIED", status);
        let out = invoke(&stub, &["ruleset", "get", "7"]);
        assert_ne!(out.code, 0);
        assert!(out.stdout.contains("protection_unknown"), "{out:?}");
    }
}
#[test]
fn rulesets_list_pages_and_get_preserve_source_and_digest() {
    let stub = fixture(POLICY, "writer-a");
    let path = stub.tempdir.path();
    fs::write(
        path.join("pages"),
        json!([[current()],[{"id":8,"source_type":"Organization","source":"example"}]]).to_string(),
    )
    .unwrap();
    let out = invoke(&stub, &["ruleset", "list"]);
    assert_eq!(out.code, 0, "{out:?}");
    let list = parse_envelope(&out.stdout);
    assert_eq!(list["schema_version"], "cli.forge-cli.repo.ruleset.list.v1");
    assert_eq!(list["data"]["rulesets"][1]["source_type"], "Organization");
    assert!(calls(&stub).contains("--paginate --slurp"));
    let mut rule = current();
    let mut digests = vec![];
    for stamp in ["first", "second"] {
        rule["updated_at"] = json!(stamp);
        fs::write(path.join("current"), rule.to_string()).unwrap();
        let out = invoke(&stub, &["ruleset", "get", "7"]);
        assert_eq!(out.code, 0, "{out:?}");
        let get = parse_envelope(&out.stdout);
        assert_eq!(get["schema_version"], "cli.forge-cli.repo.ruleset.get.v1");
        assert_eq!(get["data"]["ruleset"], rule);
        digests.push(get["data"]["digest"].as_str().unwrap().to_owned());
    }
    assert_eq!(digests[0].len(), 64);
    assert_eq!(digests[0], digests[1]);
    assert!(
        calls(&stub)
            .lines()
            .all(|l| l.starts_with("account-a api repos/example/widget/rulesets"))
    );
}

#[test]
fn ruleset_refuses_other_providers_and_wrong_targets() {
    let stub = fixture(POLICY, "writer-a");
    for provider in ["gitlab", "local"] {
        let out = run_forge_cli(
            &stub,
            &[
                "--provider",
                provider,
                "--repo",
                if provider == "local" {
                    "local:widget"
                } else {
                    "example/widget"
                },
                "--format",
                "json",
                "repo",
                "ruleset",
                "list",
            ],
        );
        assert_ne!(out.code, 0);
        assert!(out.stdout.contains("provider_unsupported"), "{out:?}");
    }
    assert!(calls(&stub).is_empty());
    for (key, value) in [("id", json!(8)), ("source", json!("other/widget"))] {
        let mut rule = current();
        rule[key] = value;
        fs::write(stub.tempdir.path().join("current"), rule.to_string()).unwrap();
        let out = invoke(&stub, &["ruleset", "get", "7"]);
        assert_ne!(out.code, 0);
        assert!(out.stdout.contains("protection_unknown"), "{out:?}");
    }
}

#[path = "repo_protection/replace.rs"]
mod replace;

#[path = "repo_protection/branch.rs"]
mod branch;

#[path = "repo_protection/branch_replace.rs"]
mod branch_replace;

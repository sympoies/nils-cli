//! Optional caller label recorded in identity audit records (sympoies/nils-cli#4229).
//! Each case is a separate `forge-cli` process talking to a `gh` shim.
use nils_test_support::bin::resolve;
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

const POLICY: &str = r#"version = 1

[credentials.account-a]
kind = "env"
name = "FIXTURE_ACCOUNT_A_CREDENTIAL"

[profiles.account-a]
expected_login = "account-a"
credential = "account-a"
commit_name = "Example Contributor"
commit_email = "contributor@example.invalid"
signing_fingerprint = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
operations = ["api_read", "api_write", "git_read", "git_push", "commit"]

[principals.one]
profiles = ["account-a"]

[[rules]]
id = "one-widget"
principal = "one"
repo = "github.com/sandbox/widget"
profile = "account-a"
"#;
const GH: &str = r#"#!/bin/sh
echo "$1" >> "$FIXTURE_CALL_LOG"
case "$1:$2" in
 api:user) printf '{"login":"account-a"}'; exit 0;;
 api:rate_limit) printf '{"resources":{"graphql":{"limit":5000,"remaining":4999,"reset":1700000000}}}'; exit 0;;
esac
printf '{"number":1,"url":"https://github.com/sandbox/widget/issues/1","state":"OPEN","title":"t","body":"b","labels":[],"assignees":[]}'
"#;

struct Fixture {
    home: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join("forge-cli")).unwrap();
        fs::write(home.path().join("forge-cli/identity.toml"), POLICY).unwrap();
        let gh = home.path().join("gh");
        fs::write(&gh, GH).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        Self { home }
    }

    fn run(&self, flag: Option<&str>, env: Option<&str>) -> Output {
        self.run_os(flag, env.map(std::ffi::OsStr::new))
    }

    fn run_os(&self, flag: Option<&str>, env: Option<&std::ffi::OsStr>) -> Output {
        let mut c = Command::new(resolve("forge-cli"));
        c.args(["--format", "json", "--repo", "sandbox/widget"]);
        if let Some(flag) = flag {
            c.args(["--caller-site", flag]);
        }
        c.args(["issue", "view", "1"])
            .env_remove("FORGE_CALLER_SITE")
            .env("HOME", self.home.path())
            .env("XDG_CONFIG_HOME", self.home.path())
            .env("XDG_STATE_HOME", self.home.path().join("state"))
            .env("FORGE_IDENTITY_PRINCIPAL", "one")
            .env("FORGE_CLI_GH_BIN", self.home.path().join("gh"))
            .env("FIXTURE_ACCOUNT_A_CREDENTIAL", "fixture-token")
            .env("FIXTURE_CALL_LOG", self.home.path().join("calls"));
        if let Some(env) = env {
            c.env("FORGE_CALLER_SITE", env);
        }
        c.output().unwrap()
    }

    fn audit(&self) -> Vec<Value> {
        fs::read_to_string(
            self.home
                .path()
                .join("state/forge-cli/identity-audit.jsonl"),
        )
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
    }

    fn provider_calls(&self) -> String {
        fs::read_to_string(self.home.path().join("calls")).unwrap_or_default()
    }
}

fn assert_ok(out: &Output) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn assert_labelled(f: &Fixture, label: Option<&str>) {
    let records = f.audit();
    assert!(!records.is_empty());
    for record in records {
        assert_eq!(record["principal"], "one");
        assert_eq!(record["command"], "issue view");
        assert_eq!(
            record["caller_site"],
            label.map_or(Value::Null, Value::from)
        );
    }
}

#[test]
fn env_label_is_recorded_with_the_principal() {
    let f = Fixture::new();
    assert_ok(&f.run(None, Some("nightly.sync:1")));
    assert_labelled(&f, Some("nightly.sync:1"));
}

#[test]
fn flag_label_is_recorded() {
    let f = Fixture::new();
    assert_ok(&f.run(Some("triage-bot"), None));
    assert_labelled(&f, Some("triage-bot"));
}

#[test]
fn flag_wins_over_env() {
    let f = Fixture::new();
    assert_ok(&f.run(Some("from-flag"), Some("from-env")));
    assert_labelled(&f, Some("from-flag"));
}

#[test]
fn absent_label_is_recorded_as_null_and_keeps_other_fields() {
    let f = Fixture::new();
    assert_ok(&f.run(None, None));
    assert_labelled(&f, None);
    let first = &f.audit()[0];
    assert_eq!(first["schema_version"], "forge.identity.audit.v1");
    assert_eq!(first["operation"], "api_read");
}

#[test]
fn invalid_label_is_refused_before_any_provider_call() {
    for (flag, env) in [(Some("Bad Label"), None), (None, Some("a/b"))] {
        let f = Fixture::new();
        let out = f.run(flag, env);
        assert_eq!(out.status.code(), Some(65));
        let body: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(body["error"]["code"], "caller_site_invalid");
        assert_eq!(f.provider_calls(), "");
        assert_eq!(f.audit().len(), 0);
    }
}

#[test]
fn non_utf8_env_label_is_refused_before_any_provider_call() {
    use std::os::unix::ffi::OsStrExt;
    let f = Fixture::new();
    let out = f.run_os(None, Some(std::ffi::OsStr::from_bytes(b"bad\xff")));
    assert_eq!(out.status.code(), Some(65));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "caller_site_invalid");
    assert_eq!(f.provider_calls(), "");
    assert_eq!(f.audit().len(), 0);
}

#[test]
fn usage_summary_reports_the_label_the_writer_recorded() {
    let f = Fixture::new();
    assert_ok(&f.run(Some("triage-bot"), None));
    assert_ok(&f.run(None, None));
    let out = Command::new(resolve("forge-cli"))
        .args(["--format", "json", "identity", "usage"])
        .env("HOME", f.home.path())
        .env("XDG_STATE_HOME", f.home.path().join("state"))
        .env_remove("FORGE_CALLER_SITE")
        .output()
        .unwrap();
    assert_ok(&out);
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let groups = body["data"]["groups"].as_array().unwrap();
    let sites: Vec<_> = groups.iter().map(|g| g["caller_site"].clone()).collect();
    assert_eq!(sites, [Value::Null, Value::from("triage-bot")]);
    assert!(
        groups
            .iter()
            .all(|g| g["principal"] == "one" && g["calls"].as_u64().unwrap() >= 1)
    );
}

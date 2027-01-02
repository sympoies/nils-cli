//! Cross-process reuse of actor verification and the GraphQL rate-limit reading
//! (sympoies/nils-cli#4236). Each invocation is a separate `forge-cli` process
//! talking to a counting `gh` shim.
use nils_test_support::bin::resolve;
use pretty_assertions::assert_eq;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CANARY: &str = "FIXTURE_CACHE_CANARY_NEVER_STORED_57";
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
[principals.two]
profiles = ["account-a"]

[[rules]]
id = "one-widget"
principal = "one"
repo = "github.com/sandbox/widget"
profile = "account-a"
[[rules]]
id = "two-widget"
principal = "two"
repo = "github.com/sandbox/widget"
profile = "account-a"
"#;
const GH: &str = r#"#!/bin/sh
# With FIXTURE_MEET, an actor check waits up to 2 seconds for a second one to run beside it.
meet() {
 : > "$FIXTURE_MEET/at.$$"; n=0
 until test -e "$FIXTURE_MEET/met" || test $n -ge 20; do
  set -- "$FIXTURE_MEET"/at.*; test $# -lt 2 || : > "$FIXTURE_MEET/met"; n=$((n+1)); sleep 0.1
 done
 rm "$FIXTURE_MEET/at.$$"
}
case "$1:$2" in
 api:user) test -z "$FIXTURE_SLOW" || sleep 1; test -z "$FIXTURE_MEET" || meet; echo user >> "$FIXTURE_CALL_LOG"; printf '{"login":"account-a"}'; exit 0;;
 api:rate_limit) echo rate_limit >> "$FIXTURE_CALL_LOG"; printf '{"resources":{"graphql":{"limit":5000,"remaining":%s,"reset":1700000000}}}' "${FIXTURE_REMAINING:-4999}"; exit 0;;
esac
echo call >> "$FIXTURE_CALL_LOG"
if test -n "$FIXTURE_REJECT"; then echo "gh: Bad credentials (HTTP 401)" >&2; exit 1; fi
if test -n "$FIXTURE_THROTTLE_ONCE" && ! test -e "$FIXTURE_THROTTLE_ONCE"; then
 : > "$FIXTURE_THROTTLE_ONCE"; echo "GraphQL: API rate limit exceeded for user ID 1" >&2; exit 1
fi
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

    fn run(&self, principal: &str, token: &str, extra_env: &[(&str, &str)]) -> Output {
        let mut c = Command::new(resolve("forge-cli"));
        c.args([
            "--format",
            "json",
            "--repo",
            "sandbox/widget",
            "issue",
            "view",
            "1",
        ])
        .env("HOME", self.home.path())
        .env("XDG_CONFIG_HOME", self.home.path())
        .env("XDG_STATE_HOME", self.home.path().join("state"))
        .env("FORGE_IDENTITY_PRINCIPAL", principal)
        .env("FORGE_CLI_GH_BIN", self.home.path().join("gh"))
        .env("FORGE_CLI_RATE_LIMIT_GATE", "on")
        .env("FIXTURE_ACCOUNT_A_CREDENTIAL", token)
        .env("FIXTURE_CALL_LOG", self.home.path().join("calls"));
        for (key, value) in extra_env {
            c.env(key, value);
        }
        c.output().unwrap()
    }

    fn count(&self, name: &str) -> usize {
        fs::read_to_string(self.home.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .filter(|line| *line == name)
            .count()
    }

    fn state(&self) -> PathBuf {
        self.home.path().join("state/forge-cli")
    }

    fn audit(&self) -> String {
        fs::read_to_string(self.state().join("identity-audit.jsonl")).unwrap()
    }
}

fn ok(out: &Output) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn assert_calls(out: &Output, rest: usize, graphql: usize) {
    let envelope: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        envelope["provider_calls"],
        serde_json::json!({"rest":rest,"graphql":graphql,"not_modified":0})
    );
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

#[test]
fn sequential_processes_share_one_actor_check_and_one_rate_limit_reading() {
    let f = Fixture::new();
    for rest in [2, 0, 0] {
        let out = f.run("one", CANARY, &[]);
        ok(&out);
        assert_calls(&out, rest, 1);
    }
    assert_eq!(f.count("user"), 1);
    assert_eq!(f.count("rate_limit"), 1);
    assert_eq!(f.count("call"), 3);
    // Only the first authorization was verified; every later one, in this and in
    // the following processes, is recorded as reusing it.
    let audit = f.audit();
    let cached: Vec<bool> = audit
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter_map(|record| record["actor_verification"]["cached"].as_bool())
        .collect();
    assert_eq!(cached, [false, true, true, true]);
}

#[test]
fn cache_is_owner_only_and_holds_no_credential() {
    let f = Fixture::new();
    let out = f.run("one", CANARY, &[]);
    ok(&out);
    let cache = f.state().join("cache");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&cache), 0o700);
    let cached = files(&cache);
    assert!(!cached.is_empty());
    for path in files(&f.home.path().join("state")) {
        let bytes = fs::read(&path).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(CANARY),
            "{path:?} holds the credential"
        );
        if path.starts_with(&cache) {
            assert_eq!(mode(&path), 0o600, "{path:?}");
        }
    }
    assert!(!String::from_utf8_lossy(&out.stdout).contains(CANARY));
    assert!(!String::from_utf8_lossy(&out.stderr).contains(CANARY));
}

#[test]
fn a_changed_credential_or_principal_verifies_again() {
    let f = Fixture::new();
    ok(&f.run("one", CANARY, &[]));
    ok(&f.run("one", "FIXTURE_OTHER_CREDENTIAL", &[]));
    assert_eq!(f.count("user"), 2);
    ok(&f.run("two", CANARY, &[]));
    assert_eq!(f.count("user"), 3);
    ok(&f.run("two", CANARY, &[]));
    assert_eq!(f.count("user"), 3);
}

#[test]
fn a_rejected_credential_drops_the_cached_verification() {
    let f = Fixture::new();
    ok(&f.run("one", CANARY, &[]));
    let rejected = f.run("one", CANARY, &[("FIXTURE_REJECT", "1")]);
    assert_ne!(rejected.status.code(), Some(0));
    assert_eq!(f.count("user"), 1);
    ok(&f.run("one", CANARY, &[]));
    assert_eq!(f.count("user"), 2);
}

#[test]
fn a_rate_limited_response_drops_the_cached_reading() {
    let f = Fixture::new();
    ok(&f.run("one", CANARY, &[]));
    assert_eq!(f.count("rate_limit"), 1);
    let throttle = f.home.path().join("throttled");
    let retried = f.run(
        "one",
        CANARY,
        &[
            ("FIXTURE_THROTTLE_ONCE", throttle.to_str().unwrap()),
            ("FORGE_CLI_RATE_LIMIT_POLL_SECS", "1"),
        ],
    );
    ok(&retried);
    assert_calls(&retried, 1, 2);
    // The throttled call invalidated the reading, so the retry measured again.
    assert_eq!(f.count("rate_limit"), 2);
    ok(&f.run("one", CANARY, &[]));
    assert_eq!(f.count("rate_limit"), 2);
}

#[test]
fn concurrent_processes_verify_the_actor_once() {
    let f = Fixture::new();
    let outputs: Vec<Output> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| f.run("one", CANARY, &[("FIXTURE_SLOW", "1")])))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    outputs.iter().for_each(ok);
    assert_eq!(f.count("user"), 1);
}

#[test]
fn different_identities_verify_side_by_side() {
    let f = Fixture::new();
    let meet = f.home.path().join("meet");
    fs::create_dir(&meet).unwrap();
    // Four identities: they cannot all fall in the same one of the 256 locks.
    let outputs: Vec<Output> = std::thread::scope(|scope| {
        let handles: Vec<_> = [
            ("one", CANARY),
            ("two", CANARY),
            ("one", "FIXTURE_OTHER_CREDENTIAL"),
            ("two", "FIXTURE_OTHER_CREDENTIAL"),
        ]
        .into_iter()
        .map(|(principal, token)| {
            let env = [("FIXTURE_MEET", meet.to_str().unwrap())];
            let f = &f;
            scope.spawn(move || f.run(principal, token, &env))
        })
        .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    outputs.iter().for_each(ok);
    assert_eq!(f.count("user"), 4);
    assert!(
        meet.join("met").exists(),
        "every actor check waited for the one before it"
    );
}

#[test]
fn a_throttled_reading_is_never_shared() {
    let f = Fixture::new();
    let throttled = [
        ("FIXTURE_REMAINING", "10"),
        ("FORGE_CLI_RATE_LIMIT_MAX_WAIT_SECS", "0"),
    ];
    ok(&f.run("one", CANARY, &throttled));
    ok(&f.run("one", CANARY, &throttled));
    assert_eq!(f.count("rate_limit"), 2);
    assert!(!files(&f.state().join("cache")).iter().any(|path| {
        path.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("rate-")
    }));
}

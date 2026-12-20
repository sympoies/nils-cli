//! A rate-limited `api_read` is retried once as the principal's configured read
//! fallback; a write never is. Each invocation is a separate `forge-cli` process talking
//! to a `gh` shim that logs which credential served every call.
use nils_test_support::bin::resolve;
use pretty_assertions::assert_eq;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

const PRIMARY: &str = "FIXTURE_PRIMARY_TOKEN_91";
const READER: &str = "FIXTURE_READER_TOKEN_92";
const POLICY: &str = r#"version = 1

[credentials.primary]
kind = "env"
name = "FIXTURE_PRIMARY_CREDENTIAL"
[credentials.reader]
kind = "env"
name = "FIXTURE_READER_CREDENTIAL"

[profiles.primary]
expected_login = "primary-login"
credential = "primary"
commit_name = "Example Primary"
commit_email = "primary@example.invalid"
signing_fingerprint = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
operations = ["api_read", "api_write", "git_read", "git_push", "commit"]
[profiles.reader]
expected_login = "reader-login"
credential = "reader"
commit_name = "Example Reader"
commit_email = "reader@example.invalid"
signing_fingerprint = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB"
operations = ["api_read"]

[principals.worker]
profiles = ["primary"]
FALLBACK
[principals.reader]
profiles = ["reader"]

[[rules]]
id = "worker-widget"
principal = "worker"
repo = "github.com/sandbox/widget"
profile = "primary"
[[rules]]
id = "reader-READERREPO"
principal = "reader"
repo = "github.com/sandbox/READERREPO"
profile = "reader"
"#;
/// Throttles the credential classes named in `FIXTURE_LIMITED`, once for those also
/// named in `FIXTURE_LIMITED_ONCE`.
const GH: &str = r#"#!/bin/sh
case "$GH_TOKEN" in
 FIXTURE_PRIMARY*) class=primary; login=primary-login;;
 FIXTURE_READER*) class=reader; login=reader-login;;
 *) class=unknown; login=unknown;;
esac
test -z "$FIXTURE_ACTOR" || login=$FIXTURE_ACTOR
case "$1:$2" in
 api:user) printf '{"login":"%s"}' "$login"; exit 0;;
 api:rate_limit) printf '{"resources":{"core":{"limit":5000,"remaining":0,"reset":%s},"graphql":{"limit":5000,"remaining":4999,"reset":%s}}}' "${FIXTURE_RESET:-1700000000}" "${FIXTURE_RESET:-1700000000}"; exit 0;;
esac
echo "$class" >> "$FIXTURE_CALL_LOG"
echo "$*" >> "$FIXTURE_CALL_LOG.argv"
test -z "$FIXTURE_SLOW" || sleep "$FIXTURE_SLOW"
test -z "$FIXTURE_LOCK_AUDIT" || chmod 0400 "$FIXTURE_LOCK_AUDIT"
case ",$FIXTURE_LIMITED," in
 *",$class,"*)
  if test -n "$FIXTURE_LIMITED_ONCE" && test -e "$FIXTURE_LIMITED_ONCE.$class"; then :; else
   test -z "$FIXTURE_LIMITED_ONCE" || : > "$FIXTURE_LIMITED_ONCE.$class"
   echo "GraphQL: API rate limit exceeded for user ID 1" >&2; exit 1
  fi;;
esac
printf '{"number":1,"url":"https://github.com/sandbox/widget/issues/1","state":"OPEN","title":"t","body":"b","labels":[],"assignees":[]}'
"#;

pub(crate) struct Fixture {
    pub(crate) home: tempfile::TempDir,
}

impl Fixture {
    pub(crate) fn new(fallback: bool, reader_repo: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join("forge-cli")).unwrap();
        let policy = POLICY
            .replace(
                "FALLBACK\n",
                if fallback {
                    "read_fallback = \"reader\"\n"
                } else {
                    ""
                },
            )
            .replace("READERREPO", reader_repo);
        fs::write(home.path().join("forge-cli/identity.toml"), policy).unwrap();
        let gh = home.path().join("gh");
        fs::write(&gh, GH).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        Self { home }
    }

    pub(crate) fn command(
        &self,
        limited: &str,
        args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> Command {
        let mut c = Command::new(resolve("forge-cli"));
        c.args(["--format", "json", "--repo", "sandbox/widget"])
            .args(args)
            .env("HOME", self.home.path())
            .env("XDG_CONFIG_HOME", self.home.path())
            .env("XDG_STATE_HOME", self.home.path().join("state"))
            .env("FORGE_IDENTITY_PRINCIPAL", "worker")
            .env("FORGE_CLI_GH_BIN", self.home.path().join("gh"))
            .env("FORGE_CLI_RATE_LIMIT_GATE", "on")
            .env("FORGE_CLI_RATE_LIMIT_POLL_SECS", "1")
            .env("FIXTURE_PRIMARY_CREDENTIAL", PRIMARY)
            .env("FIXTURE_READER_CREDENTIAL", READER)
            .env("FIXTURE_LIMITED", limited)
            .env("FIXTURE_CALL_LOG", self.home.path().join("calls"));
        for (key, value) in extra_env {
            c.env(key, value);
        }
        c
    }

    pub(crate) fn run(&self, limited: &str, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        self.command(limited, args, extra_env).output().unwrap()
    }

    /// The argument vectors of the calls that reached the shim, one per line.
    pub(crate) fn argvs(&self) -> Vec<String> {
        fs::read_to_string(self.home.path().join("calls.argv"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    pub(crate) fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.home.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    pub(crate) fn audit(&self) -> Vec<serde_json::Value> {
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

    /// Authorization and fallback decisions, without the per-call execution records.
    fn outcomes(&self) -> Vec<(String, String)> {
        self.audit()
            .iter()
            .filter(|r| matches!(r["outcome"].as_str(), Some("authorized" | "read_fallback")))
            .map(|r| {
                (
                    r["principal"].as_str().unwrap_or_default().to_string(),
                    r["outcome"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }
}

const ISSUE_VIEW: &[&str] = &["issue", "view", "1"];
const REST_READ: &[&str] = &[
    "--provider",
    "github",
    "security",
    "alerts",
    "view",
    "7",
    "--kind",
    "code-scanning",
    "--ref",
    "refs/pull/42/head",
    "--commit",
    "0123456789abcdef0123456789abcdef01234567",
];

pub(crate) fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn a_limited_read_retries_once_as_the_fallback_and_both_are_audited() {
    let f = Fixture::new(true, "widget");
    let out = f.run("primary", ISSUE_VIEW, &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(f.calls(), ["primary", "reader"]);
    // The preflight probe and the call itself are both authorized as the primary.
    let mut outcomes = f.outcomes();
    outcomes.dedup();
    assert_eq!(
        outcomes,
        [
            ("worker".to_string(), "authorized".to_string()),
            ("worker".to_string(), "read_fallback".to_string()),
            ("reader".to_string(), "authorized".to_string()),
        ]
    );
    let audit = f.audit();
    let record = audit
        .iter()
        .find(|r| r["outcome"] == "read_fallback")
        .unwrap();
    assert_eq!(record["fallback_principal"], "reader");
    assert_eq!(record["profile_id"], "primary");
    assert_eq!(record["fallback_profile_id"], "reader");
    assert_eq!(record["reason"], "backend_rate_limited");
    assert_eq!(record["result"], "attempted");
    let audit =
        fs::read_to_string(f.home.path().join("state/forge-cli/identity-audit.jsonl")).unwrap();
    assert!(!audit.contains(PRIMARY) && !audit.contains(READER));
}

#[test]
fn a_limited_fallback_returns_the_original_error_after_one_retry() {
    let f = Fixture::new(true, "widget");
    let out = f.run("primary,reader", ISSUE_VIEW, &[]);
    assert_eq!(out.status.code(), Some(69), "{}", text(&out));
    assert!(
        text(&out).contains("backend_rate_limited"),
        "{}",
        text(&out)
    );
    assert_eq!(f.calls(), ["primary", "reader"]);
    let results: Vec<_> = f
        .audit()
        .iter()
        .filter(|r| r["outcome"] == "read_fallback")
        .map(|r| r["result"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(results, ["attempted", "fallback_limited"]);
}

#[test]
fn without_a_fallback_a_rest_read_returns_the_error_after_one_call() {
    let f = Fixture::new(false, "widget");
    let out = f.run("primary", REST_READ, &[]);
    assert_eq!(out.status.code(), Some(69), "{}", text(&out));
    assert!(
        text(&out).contains("backend_rate_limited"),
        "{}",
        text(&out)
    );
    assert_eq!(f.calls(), ["primary"]);
    assert!(f.audit().iter().all(|r| r["outcome"] != "read_fallback"));
}

#[test]
fn a_limited_rest_read_also_retries_once_as_the_fallback() {
    let f = Fixture::new(true, "widget");
    // The shim's body is not an alert, so the command may still fail afterwards; what
    // matters is which credentials were used and how the decision was recorded.
    f.run("primary", REST_READ, &[]);
    assert_eq!(f.calls(), ["primary", "reader"]);
    let results: Vec<_> = f
        .audit()
        .iter()
        .filter(|r| r["outcome"] == "read_fallback")
        .map(|r| r["result"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(results, ["attempted"]);
}

#[test]
fn without_a_fallback_a_graphql_read_keeps_its_single_same_credential_retry() {
    let f = Fixture::new(false, "widget");
    let once = f.home.path().join("once");
    let out = f.run(
        "primary",
        ISSUE_VIEW,
        &[("FIXTURE_LIMITED_ONCE", once.to_str().unwrap())],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(f.calls(), ["primary", "primary"]);
}

#[test]
fn a_fallback_with_no_rule_for_the_target_is_skipped_and_the_original_error_returned() {
    let f = Fixture::new(true, "elsewhere");
    let out = f.run("primary", ISSUE_VIEW, &[]);
    assert_eq!(out.status.code(), Some(69), "{}", text(&out));
    assert!(
        text(&out).contains("backend_rate_limited"),
        "{}",
        text(&out)
    );
    assert_eq!(f.calls(), ["primary"]);
    let record = f
        .audit()
        .into_iter()
        .find(|r| r["outcome"] == "read_fallback")
        .unwrap();
    assert_eq!(record["result"], "skipped_unresolved");
}

#[test]
fn a_write_never_uses_the_read_fallback_and_is_queued() {
    let f = Fixture::new(true, "widget");
    let out = f.run(
        "primary",
        &["issue", "comment", "1", "--body", "hello"],
        &[],
    );
    assert_eq!(out.status.code(), Some(69), "{}", text(&out));
    assert_eq!(error_json(&out)["error"]["code"], "write_queued");
    assert_eq!(f.calls(), ["primary"]);
    assert!(f.audit().iter().all(|r| r["outcome"] != "read_fallback"));
    assert!(f.audit().iter().all(|r| r["principal"] != "reader"));
}

pub(crate) fn queue_files(f: &Fixture, dir: &str) -> Vec<std::path::PathBuf> {
    let mut files: Vec<_> =
        fs::read_dir(f.home.path().join("state/forge-cli/write-queue").join(dir))
            .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default();
    files.sort();
    files
}

pub(crate) fn error_json(out: &Output) -> serde_json::Value {
    let text = text(out);
    let start = text.find('{').expect("json envelope");
    serde_json::from_str::<serde_json::Value>(&text[start..])
        .or_else(|_| {
            serde_json::Deserializer::from_str(&text[start..])
                .into_iter()
                .next()
                .unwrap()
        })
        .unwrap()
}

#[test]
fn a_limited_write_is_queued_with_its_arguments_actor_and_a_job_id() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new(false, "widget");
    let out = f.run(
        "primary",
        &["issue", "comment", "1", "--body", "hello"],
        &[],
    );
    assert_eq!(out.status.code(), Some(69), "{}", text(&out));
    let envelope = error_json(&out);
    assert_eq!(envelope["error"]["code"], "write_queued", "{envelope}");
    let job_id = envelope["error"]["details"]["job_id"].as_str().unwrap();
    assert_eq!(envelope["error"]["details"]["not_before"], 1_700_000_000);
    // Neither retried in place nor sent twice.
    assert_eq!(f.calls(), ["primary"]);

    let jobs = queue_files(&f, "pending");
    assert_eq!(jobs.len(), 1);
    let raw = fs::read_to_string(&jobs[0]).unwrap();
    assert_eq!(
        fs::metadata(&jobs[0]).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!raw.contains(PRIMARY) && !raw.contains(READER), "{raw}");
    let job: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(job["id"], job_id);
    assert_eq!(job["principal"], "worker");
    assert_eq!(job["operation"], "api_write");
    assert_eq!(job["repo"], "sandbox/widget");
    assert!(job["argv"].to_string().contains("hello"), "{raw}");

    let queued: Vec<_> = f
        .audit()
        .into_iter()
        .filter(|r| r["outcome"] == "write_queued")
        .collect();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["job_id"], job_id);
    assert_eq!(queued[0]["principal"], "worker");
    assert_eq!(queued[0]["reason"], "backend_rate_limited");
}

#[test]
fn queueing_the_same_write_again_names_the_same_single_job() {
    let f = Fixture::new(false, "widget");
    let args = ["issue", "comment", "1", "--body", "hello"];
    let first = error_json(&f.run("primary", &args, &[]));
    let second = error_json(&f.run("primary", &args, &[]));
    assert_eq!(
        first["error"]["details"]["job_id"],
        second["error"]["details"]["job_id"]
    );
    assert_eq!(queue_files(&f, "pending").len(), 1);
}

#[test]
fn a_write_that_cannot_be_queued_keeps_the_original_error_and_its_provider_detail() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new(false, "widget");
    // A queue directory that is not private is refused, so nothing is queued.
    let queue = f.home.path().join("state/forge-cli/write-queue");
    fs::create_dir_all(&queue).unwrap();
    fs::set_permissions(&queue, fs::Permissions::from_mode(0o755)).unwrap();
    let out = f.run(
        "primary",
        &["issue", "comment", "1", "--body", "hello"],
        &[],
    );
    assert_eq!(out.status.code(), Some(69), "{}", text(&out));
    let envelope = error_json(&out);
    assert_eq!(
        envelope["error"]["code"], "backend_rate_limited",
        "{envelope}"
    );
    assert_eq!(envelope["error"]["details"]["queue"], "unavailable");
    assert!(
        envelope["error"]["details"]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("rate limit exceeded")),
        "{envelope}"
    );
    assert!(f.audit().iter().all(|r| r["outcome"] != "write_queued"));
}

#[test]
fn a_limited_read_inside_a_write_command_is_not_queued() {
    let f = Fixture::new(false, "widget");
    // `comment edit` is a write command whose first call is a GET preflight.
    let out = f.run("primary", &["comment", "edit", "5", "--body", "hello"], &[]);
    assert_eq!(out.status.code(), Some(69), "{}", text(&out));
    assert_eq!(error_json(&out)["error"]["code"], "backend_rate_limited");
    assert_eq!(f.calls(), ["primary"]);
    assert!(queue_files(&f, "pending").is_empty());
    assert!(f.audit().iter().all(|r| r["outcome"] != "write_queued"));
}

use nils_common::forge_identity::{self as identity, Operation, Policy, Target};
use nils_common::git;
use nils_test_support::git::{git as raw_git, init_repo_main};
use nils_test_support::{EnvGuard, GlobalStateLock, StubBinDir, prepend_path};
use pretty_assertions::assert_eq;
use std::{ffi::OsStr, fs, process::Command};

const HOST: &str = "code.example.invalid";
const PROJECT: &str = "group/sub/project";
const SSH: &str = "git@code.example.invalid:group/sub/project.git";
const HTTPS: &str = "https://code.example.invalid/group/sub/project.git";
const POLICY: &str = include_str!("../fixtures/identity/policy.toml");
const SESSION: &str = "kind='glab_session'\nhost='code.example.invalid'";

fn policy(credential: &str) -> String {
    POLICY
        .replace(
            "version = 1",
            "version = 1\ngitlab_hosts=['code.example.invalid']",
        )
        .replace(
            "kind = \"env\"\nname = \"FIXTURE_ACCOUNT_A_CREDENTIAL\"",
            credential,
        )
        .replace(
            "github.com/sandbox/widget",
            "code.example.invalid/group/sub/project",
        )
}

struct Fixture {
    home: tempfile::TempDir,
    bins: StubBinDir,
    _env: Vec<EnvGuard>,
    lock: GlobalStateLock,
}

impl Fixture {
    fn new() -> Self {
        let lock = GlobalStateLock::new();
        let home = tempfile::tempdir().unwrap();
        let bins = StubBinDir::new();
        fs::create_dir(home.path().join("forge-cli")).unwrap();
        fs::write(home.path().join("forge-cli/identity.toml"), policy(SESSION)).unwrap();
        let root = home.path().to_str().unwrap();
        let mut env = vec![
            EnvGuard::set(&lock, "XDG_CONFIG_HOME", root),
            EnvGuard::set(&lock, "XDG_STATE_HOME", root),
            EnvGuard::set(&lock, "FORGE_IDENTITY_PRINCIPAL", "contributor"),
            EnvGuard::set(&lock, "FIXTURE_CALLS", &format!("{root}/calls")),
            EnvGuard::remove(&lock, "FIXTURE_RESPONSE"),
            EnvGuard::remove(&lock, "FIXTURE_ACCOUNT_A_CREDENTIAL"),
            prepend_path(&lock, bins.path()),
        ];
        for key in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GH_ENTERPRISE_TOKEN",
            "OAUTH_TOKEN",
            "GITLAB_TOKEN",
            "GITLAB_ACCESS_TOKEN",
            "GLAB_TOKEN",
            "GITLAB_HOST",
            "GITLAB_URI",
            "GL_HOST",
            "CI_JOB_TOKEN",
            "GLAB_API_HOST",
        ] {
            env.push(EnvGuard::set(&lock, key, "ambient.invalid"));
        }
        bins.write_exe("gh", "#!/bin/sh\necho gh >> \"$FIXTURE_CALLS\"\nexit 1\n");
        bins.write_exe("glab", r#"#!/bin/sh
echo session >> "$FIXTURE_CALLS"
test "$*" = 'config get token --host code.example.invalid' || exit 1
test -z "$GH_TOKEN$GITHUB_TOKEN$GH_ENTERPRISE_TOKEN$OAUTH_TOKEN$GITLAB_TOKEN$GITLAB_ACCESS_TOKEN$GLAB_TOKEN$GITLAB_HOST$GITLAB_URI$GL_HOST$CI_JOB_TOKEN$GLAB_API_HOST" || exit 2
echo synthetic-session
"#);
        bins.write_exe("curl", r#"#!/bin/sh
echo probe >> "$FIXTURE_CALLS"
test "$1" = -q || exit 1
test -z "$GH_TOKEN$GITHUB_TOKEN$GH_ENTERPRISE_TOKEN$OAUTH_TOKEN$GITLAB_TOKEN$GITLAB_ACCESS_TOKEN$GLAB_TOKEN$CI_JOB_TOKEN" || exit 2
case " $* " in *synthetic*|*--location*|*" -L "*) exit 3;; esac
for arg in '--proto =https' '--max-redirs 0' '--header @-' '--include' '--max-time' 'https://code.example.invalid/api/v4/user'; do
  case " $* " in *" $arg "*) ;; *) exit 4;; esac
done
expected=synthetic-session
if grep -qx helper "$FIXTURE_CALLS"; then expected=synthetic-helper; fi
test "$(cat)" = "Authorization: Bearer $expected" || exit 5
case "$FIXTURE_RESPONSE" in
  mismatch) body='{"username":"different"}';;
  missing) body='{"login":"account-a"}';;
  invalid) body='synthetic-session';;
  redirect) printf 'HTTP/2 302\r\nLocation: https://other.invalid\r\n\r\n'; exit 0;;
  expired) printf 'HTTP/2 401\r\n\r\nsynthetic-session'; exit 0;;
  lost) exit 52;;
  overflow) head -c 9000000 /dev/zero; exit 0;;
  *) body='{"username":"account-a"}';;
esac
printf 'HTTP/2 200\r\n\r\n%s' "$body"
"#);
        Self {
            home,
            bins,
            _env: env,
            lock,
        }
    }
    fn calls(&self) -> String {
        fs::read_to_string(self.home.path().join("calls")).unwrap_or_default()
    }
    fn audit(&self) -> String {
        let text =
            fs::read_to_string(self.home.path().join("forge-cli/identity-audit.jsonl")).unwrap();
        assert!(!text.contains("synthetic-") && !text.contains("other.invalid"));
        text
    }
    fn authorize(&self) -> identity::Result<identity::Authorization> {
        identity::load()?.unwrap().authorize(
            &Target::new_gitlab(HOST, PROJECT)?,
            None,
            Operation::ApiWrite,
            OsStr::new("glab"),
        )
    }
}

#[test]
fn gitlab_verifies_the_pinned_transport_credential() {
    for url in [
        SSH,
        "ssh://git@code.example.invalid/group/sub/project.git",
        HTTPS,
    ] {
        let repo = init_repo_main();
        raw_git(repo.path(), &["remote", "add", "origin", url]);
        let f = Fixture::new();
        let real = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        let real = String::from_utf8(real.stdout).unwrap();
        let global = f.home.path().join("global");
        let _global = EnvGuard::set(&f.lock, "GIT_CONFIG_GLOBAL", global.to_str().unwrap());
        raw_git(
            repo.path(),
            &[
                "config",
                "--file",
                global.to_str().unwrap(),
                "credential.helper",
                "!f() { cat >/dev/null; echo helper >> \"$FIXTURE_CALLS\"; printf 'username=oauth2\\npassword=synthetic-helper\\n'; }; f",
            ],
        );
        f.bins.write_exe("git", &format!(r#"#!/bin/sh
case "$1" in
  fetch|push)
    test "$( '{git}' remote get-url origin )" = 'https://code.example.invalid/group/sub/project.git' || exit 90
    result=$(printf 'protocol=https\nhost=code.example.invalid\npath=group/sub/project.git\n\n' | '{git}' credential fill) || exit 91
    case "$result" in *username=oauth2*password=synthetic-{source}*) ;; *) exit 92;; esac
    echo "$1" >> "$FIXTURE_CALLS"
    echo "$FORGE_IDENTITY_TOKEN";;
  *) exec '{git}' "$@";;
esac
"#,git=real.trim(),source=if url==HTTPS {"helper"} else {"session"}));
        for action in ["fetch", "push"] {
            let result = git::run_output_in(repo.path(), &[action, "origin", "HEAD"]);
            assert!(
                result.is_ok(),
                "expected verified GitLab transport: {:?}",
                result.err()
            );
            let output = result.unwrap();
            assert!(output.status.success(), "{:?}", output.status);
            assert!(!String::from_utf8_lossy(&output.stdout).contains("synthetic-"));
        }
        let source = if url == HTTPS { "helper" } else { "session" };
        assert_eq!(
            f.calls(),
            format!("{source}\nprobe\nfetch\n{source}\npush\n")
        );
        assert_eq!(
            raw_git(repo.path(), &["remote", "get-url", "origin"]).trim(),
            url
        );
        assert!(f.audit().contains("authorized"));
    }
}

#[test]
fn gitlab_requires_a_matching_session_before_lookup() {
    for credential in [
        "kind='env'\nname='FIXTURE_ACCOUNT_A_CREDENTIAL'",
        "kind='gh_user'\nuser='account-a'",
        "kind='glab_session'\nhost='gitlab.com'",
    ] {
        let f = Fixture::new();
        fs::write(
            f.home.path().join("forge-cli/identity.toml"),
            policy(credential),
        )
        .unwrap();
        assert_eq!(
            f.authorize().err().unwrap().code,
            "identity_credential_host_mismatch"
        );
        assert_eq!(f.calls(), "");
    }
    let f = Fixture::new();
    let github = policy(SESSION).replace(
        "code.example.invalid/group/sub/project",
        "github.com/sandbox/widget",
    );
    let target = Target::new("github.com", "sandbox/widget").unwrap();
    assert_eq!(
        Policy::parse(&github)
            .unwrap()
            .resolve("contributor", &target, None, Operation::GitPush)
            .err()
            .unwrap()
            .code,
        "identity_credential_host_mismatch"
    );
    assert_eq!(f.calls(), "");
}

#[test]
fn gitlab_session_requires_a_canonical_configured_host_and_no_user() {
    for spec in [
        "kind='glab_session'",
        "kind='glab_session'\nhost='other.invalid'",
        "kind='glab_session'\nhost='CODE.example.invalid'",
        "kind='glab_session'\nhost='code.example.invalid'\nuser='account-a'",
    ] {
        assert!(Policy::parse(&policy(spec)).is_err());
    }
}

#[test]
fn gitlab_refusals_are_private_and_never_cached() {
    for (response, code, attempts) in [
        ("mismatch", "identity_actor_mismatch", 1),
        ("missing", "identity_actor_mismatch", 1),
        ("invalid", "identity_actor_unavailable", 1),
        ("expired", "identity_credential_missing", 1),
        ("redirect", "identity_actor_unavailable", 1),
        ("overflow", "identity_probe_output_limit", 1),
        ("lost", "identity_actor_unavailable", 3),
    ] {
        let f = Fixture::new();
        let mode = EnvGuard::set(&f.lock, "FIXTURE_RESPONSE", response);
        let error = f.authorize().err().unwrap();
        assert_eq!(error.code, code, "{response}");
        let text = format!("{error:?}");
        assert!(!text.contains("synthetic-") && !text.contains("other.invalid"));
        assert!(f.audit().contains(code));
        assert_eq!(
            f.calls(),
            format!("session\n{}", "probe\n".repeat(attempts))
        );
        drop(mode);
        assert!(f.authorize().is_ok());
        assert_eq!(f.calls().matches("probe").count(), attempts + 1);
    }
}

#[test]
fn gitlab_requires_both_executables_and_honors_the_deadline() {
    let f = Fixture::new();
    let _path = EnvGuard::set(&f.lock, "PATH", &f.bins.path_str());
    fs::remove_file(f.bins.path().join("curl")).unwrap();
    assert_eq!(
        f.authorize().err().unwrap().code,
        "identity_actor_unavailable"
    );
    fs::remove_file(f.bins.path().join("glab")).unwrap();
    assert_eq!(
        f.authorize().err().unwrap().code,
        "identity_credential_missing"
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "Exercise an expired process deadline outside rendering"
    )]
    let deadline = std::time::Instant::now();
    let error = identity::with_probe_deadline(Some(deadline), || f.authorize())
        .err()
        .unwrap();
    assert_eq!(error.code, "identity_probe_timeout");
    assert_eq!(f.calls(), "session\n");
}

#[test]
fn concurrent_gitlab_calls_only_reuse_an_audited_result() {
    let f = Fixture::new();
    let audit = f.home.path().join("forge-cli/identity-audit.jsonl");
    fs::create_dir(&audit).unwrap();
    assert_eq!(
        f.authorize().err().unwrap().code,
        "identity_audit_unavailable"
    );
    fs::remove_dir(&audit).unwrap();
    let policy = identity::load().unwrap().unwrap();
    let target = Target::new_gitlab(HOST, PROJECT).unwrap();
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                start.wait();
                let auth = policy
                    .authorize(&target, None, Operation::ApiWrite, OsStr::new("glab"))
                    .unwrap();
                assert_eq!(auth.actor, "account-a");
            });
        }
    });
    assert_eq!(f.calls().matches("probe").count(), 2);
    assert_eq!(f.audit().lines().count(), 4);
}

#[test]
fn changing_provider_for_the_same_host_requires_a_new_probe() {
    let f = Fixture::new();
    let github = POLICY.replace(
        "github.com/sandbox/widget",
        "code.example.invalid/group/project",
    );
    let path = f.home.path().join("forge-cli/identity.toml");
    fs::write(&path, github).unwrap();
    let _env = EnvGuard::set(&f.lock, "FIXTURE_ACCOUNT_A_CREDENTIAL", "synthetic-session");
    f.bins.write_exe(
        "gh",
        "#!/bin/sh\necho github >> \"$FIXTURE_CALLS\"\necho '{\"login\":\"account-a\"}'\n",
    );
    let target = Target::new(HOST, "group/project").unwrap();
    identity::load()
        .unwrap()
        .unwrap()
        .authorize(&target, None, Operation::ApiRead, OsStr::new("gh"))
        .unwrap();
    fs::write(&path, policy(SESSION).replace(PROJECT, "group/project")).unwrap();
    identity::load()
        .unwrap()
        .unwrap()
        .authorize(&target, None, Operation::ApiRead, OsStr::new("glab"))
        .unwrap();
    assert_eq!(f.calls(), "github\nsession\nprobe\n");
}

//! A read command under a `github_app`-backed principal uses the minted installation
//! token end to end (fake `curl` exchange, fake `gh`, a test-only RSA key), and a write
//! command is refused before any provider call.
use nils_test_support::bin::resolve;
use nils_test_support::rsa_key::rsa_test_key;
use pretty_assertions::assert_eq;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

const TOKEN: &str = "FIXTURE_FORGE_CLI_INSTALLATION_TOKEN_VALUE";

struct Fixture {
    home: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self::with_key(None)
    }

    /// `relative_key` places the key under the policy directory and names it relatively.
    fn with_key(relative_key: Option<&str>) -> Self {
        Self::setup(relative_key, "")
    }

    /// A policy that also carries an org rule for the fixture's organization, so
    /// organization-scoped reads select the App profile through it.
    fn with_org_rule() -> Self {
        Self::setup(
            None,
            "\n[[rules]]\nid = \"background-org\"\nprincipal = \"background\"\norg = \"github.com/sandbox\"\nprofile = \"bg\"\n",
        )
    }

    fn setup(relative_key: Option<&str>, extra_policy: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join("forge-cli")).unwrap();
        let (key, configured) = match relative_key {
            Some(rel) => {
                let key = home.path().join("forge-cli").join(rel);
                fs::create_dir_all(key.parent().unwrap()).unwrap();
                (key, rel.to_owned())
            }
            None => {
                let key = home.path().join("app-key.pem");
                let configured = key.to_str().unwrap().to_owned();
                (key, configured)
            }
        };
        fs::write(&key, &rsa_test_key().pem).unwrap();
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(
            home.path().join("forge-cli/identity.toml"),
            format!(
                "version = 1\n[credentials.bg]\nkind = \"github_app\"\napp_id = 4242\nowner = \"sandbox\"\ninstallation_id = 987\nprivate_key_file = {}\n[profiles.bg]\nexpected_app_id = 4242\napp_slug = \"fixture-app\"\ncredential = \"bg\"\ncommit_name = \"Fixture App\"\ncommit_email = \"fixture-app@example.invalid\"\nsigning_fingerprint = \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\"\noperations = [\"api_read\", \"git_read\"]\n[principals.background]\nprofiles = [\"bg\"]\ndefault_profile = \"bg\"\ndefault_repositories = [\"github.com/sandbox/widget\"]\n{extra_policy}",
                toml::Value::String(configured),
                extra_policy = extra_policy
            ),
        )
        .unwrap();
        let bin = home.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let write = |name: &str, body: &str| {
            let path = bin.join(name);
            fs::write(&path, body).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        };
        write(
            "curl",
            &format!(
                "#!/bin/sh\nprintf 'exchange\\n' >> \"$FIXTURE_DIR/curl-log\"\ncat >/dev/null\nprintf 'HTTP/2 201 Created\\r\\n\\r\\n{{\"token\":\"{TOKEN}\",\"expires_at\":\"2999-01-01T00:00:00Z\",\"permissions\":{{\"contents\":\"read\"}}}}'\n"
            ),
        );
        write(
            "gh",
            r#"#!/bin/sh
printf '%s|%s\n' "$GH_TOKEN" "$*" >> "$FIXTURE_DIR/gh-log"
case "$*" in
  "auth status --hostname github.com") printf 'Logged in to github.com account fixture-app[bot]\n' >&2 ;;
  *--paginate*) printf 'HTTP/2 200 OK\r\n\r\n{"repositories":[{"full_name":"sandbox/widget"}]}' ;;
  *apps/fixture-app*) printf '{"id":4242}' ;;
  *"viewer { login }"*) printf '{"data":{"viewer":{"login":"fixture-app[bot]"}}}' ;;
  *graphql*) printf '{"data":{"repository":{"pullRequest":{"isInMergeQueue":false}}}}' ;;
  "pr view"*) printf '{"number":1,"url":"https://github.com/sandbox/widget/pull/1","state":"OPEN","title":"Example","headRefOid":"abc","headRefName":"feature","baseRefName":"main","isDraft":false,"mergeable":"MERGEABLE"}' ;;
  "pr checks"*) printf '[{"name":"build","bucket":"pass","state":"SUCCESS"}]' ;;
  *orgs/sandbox/repos*) printf '[]' ;;
  *) exit 99 ;;
esac
"#,
        );
        fs::create_dir(home.path().join("fixture")).unwrap();
        Self { home }
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with(args, Some("sandbox/widget"))
    }

    /// A run without `--repo`, for commands whose identity target is an
    /// organization rather than a repository.
    fn run_without_repo(&self, args: &[&str]) -> Output {
        self.run_with(args, None)
    }

    fn run_with(&self, args: &[&str], repo: Option<&str>) -> Output {
        let mut command = Command::new(resolve("forge-cli"));
        command.args(["--format", "json", "--provider", "github"]);
        if let Some(repo) = repo {
            command.args(["--repo", repo]);
        }
        command
            .args(args)
            .current_dir(self.home.path())
            .env("HOME", self.home.path())
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.home.path().join("bin").display()),
            )
            .env("XDG_CACHE_HOME", self.home.path().join("cache"))
            .env("XDG_CONFIG_HOME", self.home.path())
            .env("XDG_STATE_HOME", self.home.path().join("state"))
            .env("FORGE_CLI_GH_BIN", self.home.path().join("bin/gh"))
            .env("FORGE_CLI_RATE_LIMIT_GATE", "off")
            .env("FORGE_IDENTITY_PRINCIPAL", "background")
            .env("FIXTURE_DIR", self.home.path().join("fixture"))
            .output()
            .unwrap()
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.home.path().join("fixture").join(name)).unwrap_or_default()
    }

    fn audit(&self) -> String {
        fs::read_to_string(
            self.home
                .path()
                .join("state/forge-cli/identity-audit.jsonl"),
        )
        .unwrap_or_default()
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn read_only_app_auth_status_uses_the_selected_host() {
    let f = Fixture::new();
    let out = f.run(&["auth", "status"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let envelope: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(envelope["data"]["user"], "fixture-app[bot]");
    // Installation exchange, app, repository coverage and auth status, plus viewer.
    assert_eq!(
        envelope["provider_calls"],
        serde_json::json!({"rest":4,"graphql":1,"not_modified":0})
    );
    assert!(!text(&out).contains(TOKEN));
    assert!(f.audit().contains("\"api_read\""));
}

#[test]
fn pr_view_and_checks_use_the_installation_token_and_a_write_is_refused() {
    let f = Fixture::new();
    for command in [["pr", "view", "1"], ["pr", "checks", "1"]] {
        let out = f.run(&command);
        assert_eq!(out.status.code(), Some(0), "{command:?}: {}", text(&out));
        assert!(!text(&out).contains(TOKEN), "{command:?}");
    }
    // One exchange served both commands; each backend call carried the installation
    // token in its environment, and no argument held it.
    assert_eq!(f.read("curl-log").lines().count(), 1);
    let gh = f.read("gh-log");
    for verb in ["pr view", "pr checks"] {
        let line = gh
            .lines()
            .find(|line| {
                line.split('|')
                    .nth(1)
                    .is_some_and(|args| args.starts_with(verb))
            })
            .unwrap_or_else(|| panic!("no `gh {verb}` call in {gh}"));
        assert!(line.starts_with(&format!("{TOKEN}|")), "{line}");
    }
    assert!(gh.lines().all(|l| l.starts_with(&format!("{TOKEN}|"))));
    assert!(
        !gh.lines()
            .any(|l| l.split('|').nth(1).unwrap().contains(TOKEN))
    );

    // A write through the read-only App is refused before any provider call.
    let calls = (f.read("curl-log"), f.read("gh-log"));
    let out = f.run(&["issue", "comment", "1", "--body", "hello"]);
    assert_ne!(out.status.code(), Some(0));
    assert!(
        text(&out).contains("identity_operation_denied"),
        "{}",
        text(&out)
    );
    assert_eq!((f.read("curl-log"), f.read("gh-log")), calls);
    let refused: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        refused["provider_calls"],
        serde_json::json!({"rest":0,"graphql":0,"not_modified":0})
    );

    let audit = f.audit();
    assert!(audit.contains("fixture-app[bot]"), "{audit}");
    assert!(!audit.contains(TOKEN) && !audit.contains("PRIVATE KEY"));
}

#[test]
fn a_relative_key_path_resolves_against_the_policy_directory_end_to_end() {
    let f = Fixture::with_key(Some("app-keys/monitor.pem"));
    let out = f.run(&["pr", "view", "1"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(f.read("curl-log").lines().count(), 1);
    assert!(f.read("gh-log").starts_with(&format!("{TOKEN}|")));
}

#[test]
fn an_org_read_selects_the_org_rule_app_profile_and_audits_the_org() {
    let f = Fixture::with_org_rule();
    let out = f.run_without_repo(&["repo", "list", "--org", "sandbox", "--limit", "2"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(!text(&out).contains(TOKEN), "{}", text(&out));
    // The org is the identity target: every managed call carries the
    // installation token, and an org-scoped read runs no per-repository
    // coverage probe.
    let gh = f.read("gh-log");
    assert!(
        gh.lines()
            .all(|line| line.starts_with(&format!("{TOKEN}|"))),
        "{gh}"
    );
    assert!(gh.contains("orgs/sandbox/repos"), "{gh}");
    assert!(!gh.contains("--paginate"), "{gh}");
    // The identity audit records the org as the target.
    let audit = f.audit();
    assert!(!audit.is_empty(), "the identity audit is empty");
    for line in audit.lines() {
        let record: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(record["target"]["host"], "github.com", "{line}");
        assert_eq!(record["target"]["repo"], "sandbox/", "{line}");
        assert_eq!(record["profile_id"], "bg", "{line}");
    }
    assert!(audit.contains("fixture-app[bot]"), "{audit}");
    assert!(
        !audit.contains(TOKEN) && !audit.contains("PRIVATE KEY"),
        "{audit}"
    );
}

#[test]
fn an_org_no_profile_covers_is_refused_before_any_provider_call() {
    let f = Fixture::with_org_rule();
    let out = f.run_without_repo(&["repo", "list", "--org", "uncovered"]);
    assert_ne!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        text(&out).contains("identity_org_uncovered"),
        "{}",
        text(&out)
    );
    assert!(f.read("gh-log").is_empty());
    assert!(f.read("curl-log").is_empty());
    assert!(
        f.audit().contains("identity_org_uncovered"),
        "{}",
        f.audit()
    );
}

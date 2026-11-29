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
                "version = 1\n[credentials.bg]\nkind = \"github_app\"\napp_id = 4242\nowner = \"sandbox\"\ninstallation_id = 987\nprivate_key_file = {}\n[profiles.bg]\nexpected_app_id = 4242\napp_slug = \"fixture-app\"\ncredential = \"bg\"\ncommit_name = \"Fixture App\"\ncommit_email = \"fixture-app@example.invalid\"\nsigning_fingerprint = \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\"\noperations = [\"api_read\", \"git_read\"]\n[principals.background]\nprofiles = [\"bg\"]\ndefault_profile = \"bg\"\ndefault_repositories = [\"github.com/sandbox/widget\"]\n",
                toml::Value::String(configured)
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
  *--paginate*) printf 'HTTP/2 200 OK\r\n\r\n{"repositories":[{"full_name":"sandbox/widget"}]}' ;;
  *apps/fixture-app*) printf '{"id":4242}' ;;
  *"viewer { login }"*) printf '{"data":{"viewer":{"login":"fixture-app[bot]"}}}' ;;
  *graphql*) printf '{"data":{"repository":{"pullRequest":{"isInMergeQueue":false}}}}' ;;
  "pr view"*) printf '{"number":1,"url":"https://github.com/sandbox/widget/pull/1","state":"OPEN","title":"Example","headRefOid":"abc","headRefName":"feature","baseRefName":"main","isDraft":false,"mergeable":"MERGEABLE"}' ;;
  "pr checks"*) printf '[{"name":"build","bucket":"pass","state":"SUCCESS"}]' ;;
  *) exit 99 ;;
esac
"#,
        );
        fs::create_dir(home.path().join("fixture")).unwrap();
        Self { home }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(resolve("forge-cli"))
            .args([
                "--format",
                "json",
                "--provider",
                "github",
                "--repo",
                "sandbox/widget",
            ])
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

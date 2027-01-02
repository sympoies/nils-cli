//! `github_app` credentials: policy validation, JWT/exchange/cache behavior, refusal
//! and redaction, against a fake `curl` provider, a fake `gh`, and a test-only RSA key.
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use nils_common::forge_identity::{self as identity, LoadedPolicy, Operation, Policy, Target};
use nils_test_support::git::{git as raw_git, init_repo_main};
use nils_test_support::{EnvGuard, GlobalStateLock, StubBinDir, prepend_path};
use pretty_assertions::assert_eq;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output};
use std::{fs, thread};

const APP_ID: u64 = 4242;
const INSTALLATION_ID: u64 = 987;
const TOKEN_ONE: &str = "ghs_FIXTURE_INSTALLATION_TOKEN_ONE";
const TOKEN_TWO: &str = "ghs_FIXTURE_INSTALLATION_TOKEN_TWO";

fn test_key() -> &'static nils_test_support::rsa_key::RsaTestKey {
    nils_test_support::rsa_key::rsa_test_key()
}

fn write_key(dir: &Path, mode: u32) -> PathBuf {
    let path = dir.join("app-key.pem");
    fs::write(&path, &test_key().pem).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    path
}

fn credential_block(key: &Path, extra: &str) -> String {
    format!(
        "[credentials.bg]\nkind = \"github_app\"\napp_id = {APP_ID}\nowner = \"sandbox\"\ninstallation_id = {INSTALLATION_ID}\nprivate_key_file = {}\n{extra}\n",
        toml::Value::String(key.to_str().unwrap().into())
    )
}

fn policy_text(key: &Path, credential_extra: &str, profile_extra: &str) -> String {
    format!(
        "version = 1\n{}\n[profiles.bg]\nexpected_app_id = {APP_ID}\napp_slug = \"fixture-app\"\ncredential = \"bg\"\ncommit_name = \"Fixture App\"\ncommit_email = \"fixture-app@example.invalid\"\nsigning_fingerprint = \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\"\noperations = [\"api_read\", \"git_read\"]\n{profile_extra}\n[principals.background]\nprofiles = [\"bg\"]\ndefault_profile = \"bg\"\ndefault_repositories = [\"github.com/sandbox/widget\", \"github.com/other/widget\", \"gitlab.com/sandbox/widget\"]\n",
        credential_block(key, credential_extra)
    )
}

// ---- Policy validation -------------------------------------------------------

#[test]
fn a_well_formed_github_app_credential_is_accepted_and_defaults_to_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let key = write_key(dir.path(), 0o600);
    Policy::parse(&policy_text(&key, "", "")).unwrap();
    let narrowed = policy_text(&key, "operations = [\"api_read\"]", "").replace(
        "operations = [\"api_read\", \"git_read\"]",
        "operations = [\"api_read\"]",
    );
    Policy::parse(&narrowed).unwrap();
}

#[test]
fn invalid_github_app_credentials_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let key = write_key(dir.path(), 0o600);
    let good = policy_text(&key, "", "");
    let refused = |text: &str| {
        assert_eq!(
            Policy::parse(text).unwrap_err().code,
            "identity_policy_invalid"
        )
    };

    let app_line = format!("kind = \"github_app\"\napp_id = {APP_ID}\n");
    refused(&good.replace(&app_line, "kind = \"github_app\"\n"));
    refused(&good.replace(&app_line, "kind = \"github_app\"\napp_id = 0\n"));
    refused(&good.replace(&format!("installation_id = {INSTALLATION_ID}\n"), ""));
    refused(&good.replace(
        &format!("installation_id = {INSTALLATION_ID}"),
        "installation_id = 0",
    ));
    refused(&good.replace("owner = \"sandbox\"\n", ""));
    refused(&good.replace("owner = \"sandbox\"", "owner = \"bad owner\""));
    // No environment key source and no inline key.
    refused(&good.replace("private_key_file = ", "private_key_env = \"X\"\nignored = "));
    // A parent-relative path.
    refused(&good.replace(
        key.to_str().unwrap(),
        &format!("{}/../app-key.pem", dir.path().display()),
    ));
}

#[test]
fn key_file_problems_refuse_the_selection_but_not_the_policy() {
    let dir = tempfile::tempdir().unwrap();
    let key = write_key(dir.path(), 0o600);
    let link = dir.path().join("link.pem");
    symlink(&key, &link).unwrap();
    let missing = dir.path().join("missing.pem");
    let target = Target::new("github.com", "sandbox/widget").unwrap();
    let other = Target::new("github.com", "sandbox/plain").unwrap();
    let mut broken: Vec<(String, PathBuf)> = vec![
        ("missing".into(), missing),
        ("directory".into(), dir.path().to_path_buf()),
        ("symlink".into(), link),
    ];
    for mode in [0o640, 0o604, 0o644, 0o660, 0o200] {
        let path = dir.path().join(format!("mode-{mode:o}.pem"));
        fs::write(&path, &test_key().pem).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        broken.push((format!("mode {mode:o}"), path));
    }
    for (what, path) in broken {
        // A second principal on an unrelated credential keeps working on a host
        // where the App key is missing or unusable.
        let text =
            policy_text(&path, "", "").replace("[principals.background]", &plain_principal());
        let policy = Policy::parse(&text).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(
            policy
                .resolve("background", &target, None, Operation::ApiRead)
                .unwrap_err()
                .code,
            "identity_app_key_unusable",
            "{what}"
        );
        assert_eq!(
            policy
                .resolve("plain", &other, None, Operation::ApiRead)
                .unwrap()
                .profile_id,
            "plain",
            "{what}"
        );
    }
    // A usable key selects normally.
    let policy = Policy::parse(&policy_text(&key, "", "")).unwrap();
    assert!(
        policy
            .resolve("background", &target, None, Operation::ApiRead)
            .is_ok()
    );
}

fn plain_principal() -> String {
    "[credentials.plain]\nkind = \"env\"\nname = \"FIXTURE_PLAIN_CREDENTIAL\"\n[profiles.plain]\nexpected_login = \"plain-user\"\ncredential = \"plain\"\ncommit_name = \"Plain\"\ncommit_email = \"plain@example.invalid\"\nsigning_fingerprint = \"BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB\"\noperations = [\"api_read\"]\n[principals.plain]\nprofiles = [\"plain\"]\ndefault_profile = \"plain\"\ndefault_repositories = [\"github.com/sandbox/plain\"]\n[principals.background]".to_owned()
}

#[test]
fn comment_write_requires_an_opted_in_app_credential_and_profile() {
    let dir = tempfile::tempdir().unwrap();
    let key = write_key(dir.path(), 0o600);
    let ops = r#"operations = ["api_read", "git_read", "comment_write"]"#;
    let profile = |extra| {
        policy_text(&key, extra, "").replace(r#"operations = ["api_read", "git_read"]"#, ops)
    };
    let policy = Policy::parse(&profile(ops));
    assert!(policy.is_ok(), "opted-in App must load");
    let target = Target::new("github.com", "sandbox/widget").unwrap();
    for op in [Operation::GitPush, Operation::Commit, Operation::ApiWrite] {
        assert_eq!(
            policy
                .as_ref()
                .unwrap()
                .resolve("background", &target, None, op)
                .unwrap_err()
                .code,
            "identity_operation_denied"
        );
    }
    let invalid = |text: String| {
        assert_eq!(
            Policy::parse(&text).err().unwrap().code,
            "identity_policy_invalid"
        )
    };
    invalid(profile(""));
    let users = include_str!("../fixtures/identity/policy.toml");
    for name in ["account-a", "account-b"] {
        let start = users.find(&format!("[profiles.{name}]")).unwrap();
        invalid(format!(
            "{}{}",
            &users[..start],
            users[start..].replacen("\"api_write\"", "\"comment_write\"", 1)
        ));
    }
}

#[test]
fn an_app_read_can_fall_back_to_a_configured_user() {
    let dir = tempfile::tempdir().unwrap();
    let key = write_key(dir.path(), 0o600);
    let text = policy_text(&key, "", "")
        .replace("[principals.background]", &plain_principal())
        .replace("sandbox/plain", "sandbox/widget")
        .replace(
            "[principals.background]",
            "[principals.background]\nread_fallback = \"plain\"",
        );
    let policy = Policy::parse(&text).unwrap();
    let target = Target::new("github.com", "sandbox/widget").unwrap();
    assert!(
        policy
            .resolve("plain", &target, None, Operation::ApiRead)
            .is_ok()
    );
    let fallback = policy
        .resolve_read_fallback("background", &target, None)
        .expect("a distinct user credential should serve the App read");
    assert_eq!(fallback.principal, "plain");
    assert_eq!(fallback.profile_id, "plain");
    assert_eq!(fallback.operation, Operation::ApiRead);
}

#[test]
fn github_app_operations_refuse_general_writes() {
    let dir = tempfile::tempdir().unwrap();
    let key = write_key(dir.path(), 0o600);
    let refused = |text: String| {
        assert_eq!(
            Policy::parse(&text).unwrap_err().code,
            "identity_policy_invalid"
        )
    };
    for write in ["api_write", "protection_write", "git_push", "commit"] {
        refused(policy_text(
            &key,
            &format!("operations = [\"api_read\", \"{write}\"]"),
            "",
        ));
    }
    refused(policy_text(&key, "operations = []", ""));
    refused(policy_text(
        &key,
        "operations = [\"api_read\", \"api_read\"]",
        "",
    ));
    // A profile may not grant an operation its credential does not allow.
    let widened = policy_text(&key, "", "").replace(
        "operations = [\"api_read\", \"git_read\"]",
        "operations = [\"api_read\", \"api_write\"]",
    );
    refused(widened);
    let narrowed = policy_text(&key, "operations = [\"api_read\"]", "");
    refused(narrowed);
}

#[test]
fn a_github_app_profile_must_be_the_credentials_app() {
    let dir = tempfile::tempdir().unwrap();
    let key = write_key(dir.path(), 0o600);
    let good = policy_text(&key, "", "");
    let refused = |text: String| {
        assert_eq!(
            Policy::parse(&text).unwrap_err().code,
            "identity_policy_invalid"
        )
    };
    refused(good.replace(
        &format!("expected_app_id = {APP_ID}"),
        &format!("expected_app_id = {}", APP_ID + 1),
    ));
    refused(good.replace(
        &format!("expected_app_id = {APP_ID}\napp_slug = \"fixture-app\""),
        "expected_login = \"someone\"",
    ));
}

// ---- Resolution --------------------------------------------------------------

#[test]
fn a_github_app_refuses_foreign_owners_host_scopes_other_providers_and_writes_at_resolve() {
    let dir = tempfile::tempdir().unwrap();
    let key = write_key(dir.path(), 0o600);
    let policy = Policy::parse(&policy_text(&key, "", "")).unwrap();
    let resolve = |target: &Target, op| {
        policy
            .resolve("background", target, None, op)
            .map(|selection| selection.profile_id)
            .map_err(|error| error.code)
    };
    let own = Target::new("github.com", "sandbox/widget").unwrap();
    assert_eq!(resolve(&own, Operation::ApiRead), Ok("bg".to_owned()));
    assert_eq!(resolve(&own, Operation::GitRead), Ok("bg".to_owned()));
    assert_eq!(
        resolve(
            &Target::new("github.com", "other/widget").unwrap(),
            Operation::ApiRead
        ),
        Err("identity_app_owner_mismatch")
    );
    assert_eq!(
        resolve(
            &Target::cross_repository("github.com").unwrap(),
            Operation::ApiRead
        ),
        Err("identity_app_owner_mismatch")
    );
    assert_eq!(
        resolve(
            &Target::new_gitlab("gitlab.com", "sandbox/widget").unwrap(),
            Operation::ApiRead
        ),
        Err("identity_app_host_mismatch")
    );
    for write in [Operation::ApiWrite, Operation::GitPush, Operation::Commit] {
        assert_eq!(resolve(&own, write), Err("identity_operation_denied"));
    }
}

#[test]
fn org_scoped_reads_select_the_org_rule_profile_per_org() {
    let dir = tempfile::tempdir().unwrap();
    let key = write_key(dir.path(), 0o600);
    // One App profile per organization: each organization's rule selects its
    // own App, and the App owner check treats the organization as the owner.
    let base = policy_text(&key, "", "")
        .replace("profiles = [\"bg\"]", "profiles = [\"bg\", \"example-bg\"]");
    let two_orgs = format!(
        "{base}\n[credentials.example-bg]\nkind = \"github_app\"\napp_id = {APP_ID}\nowner = \"example\"\ninstallation_id = {INSTALLATION_ID}\nprivate_key_file = {}\n[profiles.example-bg]\nexpected_app_id = {APP_ID}\napp_slug = \"fixture-app-example\"\ncredential = \"example-bg\"\ncommit_name = \"Fixture App Example\"\ncommit_email = \"fixture-app-example@example.invalid\"\nsigning_fingerprint = \"BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB\"\noperations = [\"api_read\", \"git_read\"]\n[[rules]]\nid = \"background-org-sandbox\"\nprincipal = \"background\"\norg = \"github.com/sandbox\"\nprofile = \"bg\"\n[[rules]]\nid = \"background-org-example\"\nprincipal = \"background\"\norg = \"github.com/example\"\nprofile = \"example-bg\"\n",
        toml::Value::String(key.to_str().unwrap().into())
    );
    let p = Policy::parse(&two_orgs).unwrap();
    let resolve = |target: &Target, op| {
        p.resolve("background", target, None, op)
            .map(|selection| selection.profile_id)
            .map_err(|error| error.code)
    };
    // The organization owns the identity target: each organization's read
    // selects the profile its own rule declares, whatever the query's case.
    for (org, profile) in [
        (Target::organization("github.com", "sandbox").unwrap(), "bg"),
        (Target::organization("github.com", "SANDBOX").unwrap(), "bg"),
        (
            Target::organization("github.com", "example").unwrap(),
            "example-bg",
        ),
    ] {
        assert_eq!(resolve(&org, Operation::ApiRead), Ok(profile.to_owned()));
    }
    // Organization-level writes still refuse an App profile.
    assert_eq!(
        resolve(
            &Target::organization("github.com", "sandbox").unwrap(),
            Operation::ApiWrite
        ),
        Err("identity_org_app_unsupported")
    );
    // An organization no profile covers fails with a typed error naming the
    // organization, not a repository-shaped one.
    let uncovered = p
        .resolve(
            "background",
            &Target::organization("github.com", "uncovered").unwrap(),
            None,
            Operation::ApiRead,
        )
        .unwrap_err();
    assert_eq!(uncovered.code, "identity_org_uncovered");
    assert!(uncovered.to_string().contains("github.com/uncovered"));
}

#[test]
fn org_scope_app_owner_check_uses_the_org_as_owner() {
    let dir = tempfile::tempdir().unwrap();
    let key = write_key(dir.path(), 0o600);
    // An org rule selecting an App owned by another organization: the App
    // owner check refuses, because the organization is the owner.
    let text = format!(
        "{}\n[[rules]]\nid = \"background-other-org\"\nprincipal = \"background\"\norg = \"github.com/other\"\nprofile = \"bg\"\n",
        policy_text(&key, "", "")
    );
    let p = Policy::parse(&text).unwrap();
    let error = p
        .resolve(
            "background",
            &Target::organization("github.com", "other").unwrap(),
            None,
            Operation::ApiRead,
        )
        .unwrap_err();
    assert_eq!(error.code, "identity_app_owner_mismatch");
}

// ---- Fake provider harness ---------------------------------------------------

struct Harness {
    home: tempfile::TempDir,
    bins: StubBinDir,
    policy: LoadedPolicy,
    // Guards drop in declaration order: restore the environment before releasing the lock.
    _env: Vec<EnvGuard>,
    lock: GlobalStateLock,
}

fn timestamp_in(seconds: i64) -> String {
    jiff::Timestamp::from_second(jiff::Timestamp::now().as_second() + seconds)
        .unwrap()
        .to_string()
}

fn minted(token: &str, expires_in: i64) -> String {
    format!(
        "HTTP/2 201 Created\r\nX-GitHub-Request-Id: AB12:34\r\n\r\n{{\"token\":\"{token}\",\"expires_at\":\"{}\",\"permissions\":{{\"contents\":\"read\",\"issues\":\"read\"}}}}",
        timestamp_in(expires_in)
    )
}

impl Harness {
    fn new() -> Self {
        Self::with_policy(|key| policy_text(key, "", ""))
    }

    fn with_policy(policy: impl FnOnce(&Path) -> String) -> Self {
        let lock = GlobalStateLock::new();
        let home = tempfile::tempdir().unwrap();
        let key = write_key(home.path(), 0o600);
        fs::create_dir_all(home.path().join("forge-cli")).unwrap();
        fs::write(home.path().join("forge-cli/identity.toml"), policy(&key)).unwrap();
        fs::create_dir_all(home.path().join("fixture")).unwrap();
        let bins = StubBinDir::new();
        bins.write_exe(
            "curl",
            r#"#!/bin/sh
d="$FIXTURE_DIR"
n=$(cat "$d/curl-count" 2>/dev/null || echo 0)
n=$((n + 1))
printf '%s' "$n" > "$d/curl-count"
cat > "$d/curl-stdin-$n"
printf '%s\n' "$@" > "$d/curl-argv-$n"
env > "$d/curl-env-$n"
sleep "${FIXTURE_CURL_DELAY:-0}"
if [ -f "$d/curl-flood" ]; then head -c 8388609 /dev/zero; exit 0; fi
if [ -f "$d/curl-fail" ]; then
  printf 'FIXTURE_CHILD_STDERR %s\n' "$(cat "$d/curl-stdin-$n")" >&2
  exit 7
fi
if [ -f "$d/curl-response-$n" ]; then cat "$d/curl-response-$n"; else cat "$d/curl-response"; fi
"#,
        );
        bins.write_exe(
            "gh",
            r#"#!/bin/sh
d="$FIXTURE_DIR"
printf '%s|%s\n' "$GH_TOKEN" "$*" >> "$d/gh-log"
if [ -f "$d/gh-reject-$GH_TOKEN" ]; then
  printf 'HTTP/2 401 Unauthorized\r\n\r\n{"message":"Bad credentials"}'
  exit 1
fi
case "$*" in
  *--paginate*) printf 'HTTP/2 200 OK\r\n\r\n{"repositories":[{"full_name":"sandbox/widget"}]}' ;;
  *apps/fixture-app*) printf '{"id":4242}' ;;
  *graphql*) printf '{"data":{"viewer":{"login":"fixture-app[bot]"}}}' ;;
  *) exit 9 ;;
esac
"#,
        );
        let env = vec![
            EnvGuard::set(&lock, "XDG_CONFIG_HOME", home.path().to_str().unwrap()),
            EnvGuard::set(
                &lock,
                "XDG_STATE_HOME",
                home.path().join("state").to_str().unwrap(),
            ),
            EnvGuard::set(&lock, "FORGE_IDENTITY_PRINCIPAL", "background"),
            EnvGuard::set(
                &lock,
                "FIXTURE_DIR",
                home.path().join("fixture").to_str().unwrap(),
            ),
            EnvGuard::remove(&lock, "FIXTURE_CURL_DELAY"),
            prepend_path(&lock, bins.path()),
        ];
        let policy = identity::load().unwrap().unwrap();
        let harness = Self {
            home,
            bins,
            policy,
            _env: env,
            lock,
        };
        harness.respond(&minted(TOKEN_ONE, 3600));
        harness
    }

    fn fixture(&self, name: &str) -> PathBuf {
        self.home.path().join("fixture").join(name)
    }

    fn respond(&self, response: &str) {
        fs::write(self.fixture("curl-response"), response).unwrap();
    }

    fn respond_nth(&self, n: usize, response: &str) {
        fs::write(self.fixture(&format!("curl-response-{n}")), response).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.fixture(name)).unwrap_or_default()
    }

    fn curl_calls(&self) -> usize {
        self.read("curl-count").trim().parse().unwrap_or(0)
    }

    fn gh_log(&self) -> String {
        self.read("gh-log")
    }

    fn authorize_op(&self, repo: &str, op: Operation) -> identity::Result<identity::Authorization> {
        self.policy.authorize(
            &Target::new("github.com", repo).unwrap(),
            None,
            op,
            self.bins.path().join("gh").as_os_str(),
        )
    }

    fn authorize(&self) -> identity::Result<identity::Authorization> {
        self.authorize_op("sandbox/widget", Operation::ApiRead)
    }

    fn token_of(auth: &identity::Authorization) -> String {
        let mut command = Command::new("true");
        auth.apply_api(&mut command);
        command
            .get_envs()
            .find(|(key, _)| *key == "GH_TOKEN")
            .and_then(|(_, value)| value)
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    fn cache_dir(&self) -> PathBuf {
        self.home.path().join("state/forge-cli/app-tokens")
    }

    fn everything_written(&self) -> String {
        let mut text = String::new();
        let mut stack = vec![self.home.path().join("state")];
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            } else if let Ok(content) = fs::read_to_string(&path) {
                text.push_str(&content);
                text.push('\n');
            }
        }
        text
    }
}

fn failed(stderr: &str) -> Output {
    use std::os::unix::process::ExitStatusExt;
    Output {
        status: ExitStatus::from_raw(1 << 8),
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

// ---- Acceptance: mint, exchange, reach the backend ---------------------------

#[test]
fn a_read_authorization_mints_an_installation_token_and_hands_it_to_gh_by_environment() {
    let h = Harness::new();
    let auth = h.authorize().unwrap();
    assert_eq!(auth.actor, "fixture-app[bot]");
    assert_eq!(Harness::token_of(&auth), TOKEN_ONE);
    assert_eq!(h.curl_calls(), 1);

    // The exchange targets the configured installation.
    let config = h.read("curl-stdin-1");
    assert!(
        config.contains(&format!(
            "https://api.github.com/app/installations/{INSTALLATION_ID}/access_tokens"
        )),
        "{config}"
    );
    assert!(config.contains("POST"), "{config}");

    // The JWT is a valid RS256 token for the App, with skew-tolerant claims.
    let jwt = config
        .split("Authorization: Bearer ")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap()
        .to_owned();
    assert_eq!(decode_header(&jwt).unwrap().alg, Algorithm::RS256);
    let mut validation = Validation::new(Algorithm::RS256);
    validation.validate_aud = false;
    validation.set_required_spec_claims(&["exp", "iss"]);
    let claims = decode::<serde_json::Value>(
        &jwt,
        &DecodingKey::from_rsa_der(&test_key().public_der),
        &validation,
    )
    .unwrap()
    .claims;
    assert_eq!(claims["iss"], APP_ID.to_string());
    let now = jiff::Timestamp::now().as_second();
    let (iat, exp) = (
        claims["iat"].as_i64().unwrap(),
        claims["exp"].as_i64().unwrap(),
    );
    assert!((now - 61..=now - 59).contains(&iat), "iat {iat} now {now}");
    assert_eq!(exp - iat, 600);
    assert!(exp - now <= 10 * 60);

    // Neither the JWT nor the installation token reaches an argument vector or
    // the environment of the exchange; gh gets the installation token by environment only.
    for secret in [jwt.as_str(), TOKEN_ONE] {
        assert!(!h.read("curl-argv-1").contains(secret));
        assert!(!h.read("curl-env-1").contains(secret));
    }
    assert!(
        h.gh_log()
            .lines()
            .all(|line| line.starts_with(&format!("{TOKEN_ONE}|")))
    );
    assert!(!h.gh_log().contains(&jwt));
    assert!(
        !h.gh_log()
            .lines()
            .any(|line| line.split('|').nth(1).unwrap().contains(TOKEN_ONE))
    );
}

#[test]
fn the_installation_token_is_cached_in_an_owner_only_file_and_reused_until_near_expiry() {
    let h = Harness::new();
    for _ in 0..3 {
        assert_eq!(Harness::token_of(&h.authorize().unwrap()), TOKEN_ONE);
    }
    assert_eq!(h.curl_calls(), 1);

    let dir_mode = fs::metadata(h.cache_dir()).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);
    let entries: Vec<_> = fs::read_dir(h.cache_dir())
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    let name = entries[0].file_name().to_string_lossy().into_owned();
    assert!(
        !name.contains(&APP_ID.to_string()) && !name.contains("sandbox"),
        "{name}"
    );
    let cached = fs::read_to_string(entries[0].path()).unwrap();
    assert!(cached.contains(TOKEN_ONE));
    assert!(!cached.contains("PRIVATE KEY"));
}

#[test]
fn a_token_inside_the_expiry_margin_is_refreshed() {
    let h = Harness::new();
    // The first token has four minutes left, inside the five-minute margin.
    h.respond_nth(1, &minted(TOKEN_ONE, 240));
    h.respond_nth(2, &minted(TOKEN_TWO, 3600));
    assert_eq!(Harness::token_of(&h.authorize().unwrap()), TOKEN_ONE);
    assert_eq!(Harness::token_of(&h.authorize().unwrap()), TOKEN_TWO);
    assert_eq!(h.curl_calls(), 2);
    assert_eq!(Harness::token_of(&h.authorize().unwrap()), TOKEN_TWO);
    assert_eq!(h.curl_calls(), 2);
}

#[test]
fn a_rejected_cached_token_is_re_minted_once() {
    let h = Harness::new();
    h.respond_nth(2, &minted(TOKEN_TWO, 3600));
    let first = h.authorize().unwrap();
    // The provider revokes the token; a managed call reports the rejection, which
    // drops the in-process verification so the next authorization probes again.
    fs::write(h.fixture(&format!("gh-reject-{TOKEN_ONE}")), "").unwrap();
    first.observe_output(&failed("gh: Bad credentials (HTTP 401)"));
    let second = h.authorize().unwrap();
    assert_eq!(Harness::token_of(&second), TOKEN_TWO);
    assert_eq!(h.curl_calls(), 2);

    // A freshly minted token that is also rejected is not retried again.
    drop(h);
    let h = Harness::new();
    fs::write(h.fixture(&format!("gh-reject-{TOKEN_ONE}")), "").unwrap();
    let error = h.authorize().err().unwrap();
    assert_eq!(error.code, "identity_actor_unavailable");
    assert_eq!(h.curl_calls(), 1);
}

#[test]
fn concurrent_processes_share_one_mint() {
    let h = Harness::new();
    let _delay = EnvGuard::set(&h.lock, "FIXTURE_CURL_DELAY", "0.4");
    thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| Harness::token_of(&h.authorize().unwrap())))
            .collect();
        for worker in workers {
            assert_eq!(worker.join().unwrap(), TOKEN_ONE);
        }
    });
    assert_eq!(h.curl_calls(), 1);
}

#[test]
fn exchange_failures_are_typed_and_carry_no_child_output() {
    let h = Harness::new();
    // A rejected App configuration is not retryable.
    h.respond("HTTP/2 401 Unauthorized\r\n\r\n{\"message\":\"FIXTURE_PROVIDER_BODY\"}");
    let error = h.authorize().err().unwrap();
    assert_eq!(error.code, "identity_app_token_unavailable");
    let details = error.details.clone().unwrap();
    assert_eq!(details["retryable"], false);
    assert_eq!(details["cause"]["http_status"], 401);
    assert!(!format!("{error} {error:?}").contains("FIXTURE_PROVIDER_BODY"));

    // A server error is retryable.
    h.respond("HTTP/2 503 Service Unavailable\r\n\r\n{}");
    let error = h.authorize().err().unwrap();
    assert_eq!(error.details.unwrap()["retryable"], true);

    // A transport failure never repeats the configuration it was given.
    fs::write(h.fixture("curl-fail"), "").unwrap();
    let error = h.authorize().err().unwrap();
    assert_eq!(error.code, "identity_app_token_unavailable");
    assert!(!format!("{error} {error:?}").contains("FIXTURE_CHILD_STDERR"));
    assert!(!format!("{error} {error:?}").contains("Bearer"));

    // Nothing was cached for any of these, and nothing secret was written anywhere.
    let written = h.everything_written();
    assert!(!written.contains("Bearer") && !written.contains("PRIVATE KEY"));
    assert!(!written.contains(&test_key().pem));
}

#[test]
fn a_rate_limited_exchange_names_the_app_principal() {
    let h = Harness::new();
    let reset = jiff::Timestamp::now().as_second() + 600;
    h.respond(&format!(
        "HTTP/2 403 Forbidden\r\nX-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: {reset}\r\n\r\n{{\"message\":\"API rate limit exceeded\"}}"
    ));
    let error = h.authorize().err().unwrap();
    assert_eq!(error.code, "github_rate_limited");
    let text = error.to_string();
    assert!(text.contains("fixture-app"), "{text}");
}

// ---- Refusals before any provider call ----------------------------------------

#[test]
fn disallowed_operations_and_foreign_owners_refuse_before_any_provider_call() {
    let h = Harness::new();
    for (repo, op, code) in [
        (
            "sandbox/widget",
            Operation::ApiWrite,
            "identity_operation_denied",
        ),
        (
            "sandbox/widget",
            Operation::GitPush,
            "identity_operation_denied",
        ),
        (
            "sandbox/widget",
            Operation::Commit,
            "identity_operation_denied",
        ),
        (
            "other/widget",
            Operation::ApiRead,
            "identity_app_owner_mismatch",
        ),
    ] {
        assert_eq!(
            h.authorize_op(repo, op).err().unwrap().code,
            code,
            "{repo} {op:?}"
        );
    }
    assert_eq!(h.curl_calls(), 0);
    assert_eq!(h.gh_log(), "");
    assert!(!h.cache_dir().exists());
}

#[test]
fn a_key_file_that_became_readable_by_others_refuses_without_a_provider_call() {
    let h = Harness::new();
    let key = h.home.path().join("app-key.pem");
    fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
    let error = h.authorize().err().unwrap();
    assert_eq!(error.code, "identity_app_key_unusable");
    assert_eq!(h.curl_calls(), 0);
    assert!(!format!("{error} {error:?}").contains("PRIVATE KEY"));
}

// ---- Redaction and Git --------------------------------------------------------

#[test]
fn protected_output_is_redacted_of_the_installation_token() {
    let h = Harness::new();
    let auth = h.authorize().unwrap();
    let mut output = Output {
        status: failed("").status,
        stdout: format!("echo {TOKEN_ONE}").into_bytes(),
        stderr: format!("error {TOKEN_ONE}").into_bytes(),
    };
    auth.redact_output(&mut output);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "echo [REDACTED]");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "error [REDACTED]");
    let audit = h.read_audit();
    assert!(!audit.contains(TOKEN_ONE) && !audit.contains("PRIVATE KEY"));
    assert!(audit.contains("fixture-app[bot]"));
}

impl Harness {
    /// The audit records only, read file by file. Never join files into one string:
    /// the token cache entry has no trailing newline and would fuse with the first
    /// audit record depending on directory order.
    fn read_audit(&self) -> String {
        let mut records = Vec::new();
        let mut stack = vec![self.home.path().join("state")];
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            } else if let Ok(content) = fs::read_to_string(&path) {
                records.extend(
                    content
                        .lines()
                        .filter(|line| line.contains("forge.identity.audit"))
                        .map(str::to_owned),
                );
            }
        }
        assert!(!records.is_empty(), "no audit record was written");
        records.join("\n")
    }
}

#[test]
fn an_https_git_read_uses_the_installation_token_instead_of_a_credential_helper() {
    let h = Harness::new();
    let repo = init_repo_main();
    raw_git(
        repo.path(),
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sandbox/widget.git",
        ],
    );
    // `prepare_git` only configures the command; it is never run, so any program will do.
    let mut command = Command::new("true");
    command.current_dir(repo.path());
    let auth = identity::prepare_git(&mut command, Some(repo.path()), &["fetch", "origin"])
        .unwrap()
        .unwrap();
    assert_eq!(auth.actor, "fixture-app[bot]");
    let token = command
        .get_envs()
        .find(|(key, _)| *key == "FORGE_IDENTITY_TOKEN")
        .and_then(|(_, value)| value)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(token, TOKEN_ONE);
    assert_eq!(h.curl_calls(), 1);
    // A push through the read-only profile is refused before any further provider call.
    let mut push = Command::new("true");
    push.current_dir(repo.path());
    let error = identity::prepare_git(&mut push, Some(repo.path()), &["push", "origin", "main"])
        .err()
        .unwrap();
    assert_eq!(error.code, "identity_operation_denied");
    assert_eq!(h.curl_calls(), 1);
}

// ---- Review hardening ----------------------------------------------------------

impl Harness {
    fn cache_entry(&self) -> PathBuf {
        fs::read_dir(self.cache_dir())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|x| x == "json"))
            .expect("a cached token entry")
    }
}

#[test]
fn the_exchange_runs_curl_with_the_hardened_flags_and_a_scrubbed_environment() {
    let h = Harness::new();
    let _env: Vec<_> = [
        "SSLKEYLOGFILE",
        "CURL_CA_BUNDLE",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "CURL_HOME",
    ]
    .into_iter()
    .map(|name| EnvGuard::set(&h.lock, name, "/fixture/inherited"))
    .collect();
    h.authorize().unwrap();
    let argv = h.read("curl-argv-1");
    let args: Vec<_> = argv.lines().collect();
    assert_eq!(
        args,
        [
            "-q",
            "-sS",
            "--include",
            "--max-time",
            "20",
            "--proto",
            "=https",
            "--max-redirs",
            "0",
            "--suppress-connect-headers",
            "--config",
            "-"
        ]
    );
    let env = h.read("curl-env-1");
    for name in [
        "SSLKEYLOGFILE",
        "CURL_CA_BUNDLE",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "CURL_HOME",
    ] {
        assert!(!env.contains(&format!("{name}=")), "{name} reached curl");
    }
}

#[test]
fn a_token_with_write_or_admin_access_is_refused_and_never_cached() {
    for permissions in [
        "{\"contents\":\"write\"}",
        "{\"contents\":\"read\",\"administration\":\"admin\"}",
        "{\"contents\":\"read\",\"issues\":\"write\"}",
        "[]",
        "null",
    ] {
        let h = Harness::new();
        h.respond(&format!(
            "HTTP/2 201 Created\r\n\r\n{{\"token\":\"{TOKEN_ONE}\",\"expires_at\":\"{}\",\"permissions\":{permissions}}}",
            timestamp_in(3600)
        ));
        let error = h.authorize().err().unwrap();
        assert_eq!(
            error.code, "identity_app_token_unavailable",
            "{permissions}"
        );
        assert_eq!(error.details.clone().unwrap()["retryable"], false);
        assert!(!format!("{error:?}").contains(TOKEN_ONE));
        assert!(!h.cache_dir().join("x").exists());
        let cached = fs::read_dir(h.cache_dir())
            .map(|dir| {
                dir.filter(|e| {
                    e.as_ref()
                        .unwrap()
                        .path()
                        .extension()
                        .is_some_and(|x| x == "json")
                })
                .count()
            })
            .unwrap_or(0);
        assert_eq!(cached, 0, "{permissions}");
        assert_eq!(h.gh_log(), "", "no backend call may carry the token");
    }
    // A response without a permissions object cannot be proven read-only either.
    let h = Harness::new();
    h.respond(&format!(
        "HTTP/2 201 Created\r\n\r\n{{\"token\":\"{TOKEN_ONE}\",\"expires_at\":\"{}\"}}",
        timestamp_in(3600)
    ));
    assert_eq!(
        h.authorize().err().unwrap().code,
        "identity_app_token_unavailable"
    );
}

#[test]
fn a_redirect_or_an_oversized_response_is_not_followed_or_cached() {
    let h = Harness::new();
    h.respond("HTTP/2 302 Found\r\nLocation: https://redirect.example.invalid/\r\n\r\n");
    let error = h.authorize().err().unwrap();
    assert_eq!(error.code, "identity_app_token_unavailable");
    let details = error.details.unwrap();
    assert_eq!(details["retryable"], false);
    assert_eq!(details["cause"]["http_status"], 302);
    assert_eq!(h.curl_calls(), 1);
    assert!(!format!("{details}").contains("redirect.example.invalid"));

    fs::write(h.fixture("curl-flood"), "").unwrap();
    assert_eq!(
        h.authorize().err().unwrap().code,
        "identity_probe_output_limit"
    );
    let cached = fs::read_dir(h.cache_dir())
        .map(|dir| {
            dir.filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|x| x == "json")
            })
            .count()
        })
        .unwrap_or(0);
    assert_eq!(cached, 0);
}

fn damage_entry(what: &str, entry: &Path, intact: &str, outside: &Path) {
    match what {
        "garbage" => fs::write(entry, "not json").unwrap(),
        "world readable" => {
            fs::write(entry, intact).unwrap();
            fs::set_permissions(entry, fs::Permissions::from_mode(0o644)).unwrap();
        }
        "token with whitespace" => {
            fs::write(entry, intact.replace(TOKEN_ONE, "bad token\nvalue")).unwrap();
            fs::set_permissions(entry, fs::Permissions::from_mode(0o600)).unwrap();
        }
        "symlink" => {
            fs::write(outside, intact).unwrap();
            fs::set_permissions(outside, fs::Permissions::from_mode(0o600)).unwrap();
            fs::remove_file(entry).unwrap();
            symlink(outside, entry).unwrap();
        }
        other => panic!("unknown damage {other}"),
    }
}

#[test]
fn a_damaged_foreign_or_symlinked_cache_entry_is_replaced_by_a_fresh_mint() {
    let h = Harness::new();
    h.authorize().unwrap();
    assert_eq!(h.curl_calls(), 1);
    let entry = h.cache_entry();
    let intact = fs::read_to_string(&entry).unwrap();
    let outside = h.home.path().join("outside-target");
    let mut expected_calls = 1;
    for what in [
        "garbage",
        "world readable",
        "token with whitespace",
        "symlink",
    ] {
        damage_entry(what, &entry, &intact, &outside);
        assert_eq!(
            Harness::token_of(&h.authorize().unwrap()),
            TOKEN_ONE,
            "{what}"
        );
        expected_calls += 1;
        assert_eq!(
            h.curl_calls(),
            expected_calls,
            "{what} was reused instead of replaced"
        );
        let meta = fs::symlink_metadata(&entry).unwrap();
        assert!(meta.is_file(), "{what}");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600, "{what}");
    }
}

#[test]
fn a_cache_directory_open_to_others_refuses_without_a_provider_call() {
    let h = Harness::new();
    h.authorize().unwrap();
    assert_eq!(h.curl_calls(), 1);
    fs::set_permissions(h.cache_dir(), fs::Permissions::from_mode(0o755)).unwrap();
    let error = h.authorize().err().unwrap();
    assert_eq!(error.code, "identity_app_token_cache_unavailable");
    assert_eq!(h.curl_calls(), 1);
}

#[test]
fn a_credential_serves_only_its_own_host() {
    let dir = tempfile::tempdir().unwrap();
    let key = write_key(dir.path(), 0o600);
    let text = policy_text(&key, "host = \"ghe.example.com\"", "").replace(
        "default_repositories = [",
        "default_repositories = [\"ghe.example.com/sandbox/widget\", ",
    );
    let policy = Policy::parse(&text).unwrap();
    let code = |host: &str| {
        policy
            .resolve(
                "background",
                &Target::new(host, "sandbox/widget").unwrap(),
                None,
                Operation::ApiRead,
            )
            .map(|s| s.profile_id)
            .map_err(|e| e.code)
    };
    assert_eq!(code("ghe.example.com"), Ok("bg".to_owned()));
    assert_eq!(code("github.com"), Err("identity_app_host_mismatch"));
    for bad in [
        "gitlab.com",
        "GHE.example.com",
        "https://ghe.example.com",
        "ghe.example.com:8443",
        "ssh.github.com",
    ] {
        assert_eq!(
            Policy::parse(&policy_text(&key, &format!("host = {bad:?}"), ""))
                .unwrap_err()
                .code,
            "identity_policy_invalid",
            "{bad}"
        );
    }
}

// ---- Relative key paths --------------------------------------------------------

mod relative_key_path {
    use super::{
        EnvGuard, GlobalStateLock, LoadedPolicy, Operation, Path, PermissionsExt, Target, fs,
        identity, policy_text, symlink, test_key,
    };
    use pretty_assertions::assert_eq;

    const REL: &str = "app-keys/bg.pem";

    /// Install a policy naming `configured` as the key, with `place` laying out the policy dir.
    fn load_with(
        configured: &str,
        place: impl FnOnce(&Path),
    ) -> (
        tempfile::TempDir,
        nils_common::forge_identity::Result<Option<LoadedPolicy>>,
    ) {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("forge-cli");
        fs::create_dir_all(dir.join("app-keys")).unwrap();
        place(&dir);
        fs::write(
            dir.join("identity.toml"),
            policy_text(Path::new(configured), "", "")
                .replace("[principals.background]", &super::plain_principal()),
        )
        .unwrap();
        let lock = GlobalStateLock::new();
        let _xdg = EnvGuard::set(&lock, "XDG_CONFIG_HOME", home.path().to_str().unwrap());
        let _principal = EnvGuard::set(&lock, "FORGE_IDENTITY_PRINCIPAL", "background");
        let loaded = identity::load();
        (home, loaded)
    }

    fn selected_code(loaded: &LoadedPolicy) -> Option<&'static str> {
        let target = Target::new("github.com", "sandbox/widget").unwrap();
        loaded
            .policy
            .resolve("background", &target, None, Operation::ApiRead)
            .err()
            .map(|e| e.code)
    }

    fn assert_invalid_unused_key(value: &str) {
        let text = policy_text(Path::new("app.pem"), "", "")
            + &super::credential_block(Path::new(value), "")
                .replace("credentials.bg", "credentials.unused");
        let error = super::Policy::parse(&text).err();
        assert!(error.is_some());
        let error = error.unwrap();
        assert_eq!(error.code, "identity_policy_invalid");
        assert!(
            error
                .to_string()
                .contains("credentials.unused.private_key_file")
        );
    }

    #[test]
    fn empty_key_is_invalid_at_validation() {
        assert_invalid_unused_key("");
    }

    #[test]
    fn dot_key_is_invalid_at_validation() {
        assert_invalid_unused_key(".");
    }

    fn assert_plain_works(loaded: &LoadedPolicy) {
        let other = Target::new("github.com", "sandbox/plain").unwrap();
        assert_eq!(
            loaded
                .policy
                .resolve("plain", &other, None, Operation::ApiRead)
                .unwrap()
                .profile_id,
            "plain"
        );
    }

    #[test]
    fn outside_directory_link_refuses_only_the_selected_app() {
        let (_home, loaded) = load_with("linked/app-key.pem", |dir| {
            let outside = dir.with_file_name("forge-cli-sibling");
            fs::create_dir(&outside).unwrap();
            super::write_key(&outside, 0o600);
            symlink(outside, dir.join("linked")).unwrap();
        });
        let loaded = loaded.unwrap().unwrap();
        assert_plain_works(&loaded);
        let target = Target::new("github.com", "sandbox/widget").unwrap();
        let error = loaded
            .policy
            .resolve("background", &target, None, Operation::ApiRead)
            .err();
        assert!(error.is_some());
        let error = error.unwrap();
        assert_eq!(error.code, "identity_policy_invalid");
        assert_eq!(error.to_string(), "identity_policy_invalid");
    }

    #[test]
    fn replacing_the_policy_directory_cannot_rebase_a_loaded_credential() {
        let (home, loaded) = load_with("app-key.pem", |dir| {
            super::write_key(dir, 0o600);
            super::write_key(dir.parent().unwrap(), 0o600);
        });
        let loaded = loaded.unwrap().unwrap();
        assert_eq!(selected_code(&loaded), None);
        let dir = home.path().join("forge-cli");
        fs::rename(&dir, home.path().join("original")).unwrap();
        symlink(home.path(), dir).unwrap();
        assert_eq!(selected_code(&loaded), Some("identity_policy_invalid"));
    }

    #[test]
    fn signing_rechecks_the_key_directory_after_selection() {
        let harness = super::Harness::with_policy(|key| {
            let keys = key.parent().unwrap().join("forge-cli/keys");
            fs::create_dir(&keys).unwrap();
            super::write_key(&keys, 0o600);
            policy_text(Path::new("keys/app-key.pem"), "", "")
        });
        let first = harness.authorize().unwrap();
        first.observe_output(&super::failed("gh: Bad credentials (HTTP 401)"));
        // The cached token probe runs after selection. Replace the directory before
        // rejecting the token, which triggers signing without another selection.
        harness.bins.write_exe(
            "gh",
            r#"#!/bin/sh
set -eu
cd "$FIXTURE_DIR/../forge-cli"
mv keys original
ln -s .. keys
printf 'HTTP/2 401 Unauthorized\r\n\r\n{}'
exit 1
"#,
        );
        let error = harness.authorize().err().unwrap();
        assert_eq!(error.to_string(), "identity_policy_invalid");
        assert_eq!(harness.curl_calls(), 1);
    }

    #[test]
    fn linked_policy_and_in_tree_key_directories_allow_signing() {
        let harness = super::Harness::with_policy(|key| {
            let home = key.parent().unwrap();
            let policy = home.join("policy");
            fs::rename(home.join("forge-cli"), &policy).unwrap();
            symlink(&policy, home.join("forge-cli")).unwrap();
            fs::create_dir(policy.join("keys")).unwrap();
            fs::rename(key, policy.join("keys/app-key.pem")).unwrap();
            symlink("keys", policy.join("linked")).unwrap();
            policy_text(Path::new("linked/app-key.pem"), "", "")
        });
        harness.authorize().unwrap();
        assert_eq!(harness.curl_calls(), 1);
    }

    #[test]
    fn absolute_key_through_a_directory_link_outside_the_policy_still_signs() {
        let harness = super::Harness::with_policy(|key| {
            let link = key.parent().unwrap().join("forge-cli/linked");
            symlink(key.parent().unwrap(), &link).unwrap();
            policy_text(&link.join("app-key.pem"), "", "")
        });
        harness.authorize().unwrap();
        assert_eq!(harness.curl_calls(), 1);
    }

    #[test]
    fn missing_relative_key_or_directory_only_refuses_the_app() {
        for path in [REL, "missing/bg.pem"] {
            let (_home, loaded) = load_with(path, |_| {});
            let loaded = loaded.unwrap().unwrap();
            assert_eq!(selected_code(&loaded), Some("identity_app_key_unusable"));
            assert_plain_works(&loaded);
        }
    }

    #[test]
    fn a_relative_key_is_accepted_and_checked_at_the_resolved_path() {
        let (_home, loaded) = load_with(REL, |dir| {
            let key = dir.join(REL);
            fs::write(&key, &test_key().pem).unwrap();
            fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
        });
        assert_eq!(selected_code(&loaded.unwrap().unwrap()), None);
    }

    #[test]
    fn a_relative_key_with_group_access_or_a_symlink_is_unusable() {
        let (_home, loose) = load_with(REL, |dir| {
            let key = dir.join(REL);
            fs::write(&key, &test_key().pem).unwrap();
            fs::set_permissions(&key, fs::Permissions::from_mode(0o640)).unwrap();
        });
        assert_eq!(
            selected_code(&loose.unwrap().unwrap()),
            Some("identity_app_key_unusable")
        );
        let (_home, linked) = load_with(REL, |dir| {
            let real = dir.join("real.pem");
            fs::write(&real, &test_key().pem).unwrap();
            fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
            symlink(&real, dir.join(REL)).unwrap();
        });
        assert_eq!(
            selected_code(&linked.unwrap().unwrap()),
            Some("identity_app_key_unusable")
        );
    }

    #[test]
    fn a_relative_key_that_leaves_the_policy_directory_is_refused() {
        for escaping in ["../app-key.pem", "app-keys/../../app-key.pem"] {
            let (_home, loaded) = load_with(escaping, |_| {});
            assert_eq!(
                loaded.err().map(|e| e.code),
                Some("identity_policy_invalid"),
                "{escaping}"
            );
        }
    }
}

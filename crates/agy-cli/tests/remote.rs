//! `auth remote export|pull` and the file-store switch, with fixture tokens in
//! temp HOMEs and a fake `ssh` that runs the remote command locally as the
//! authority. No real account or token is touched.
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Stdio},
};
use tempfile::TempDir;

const ACCESS: &str = "fixture-access-token";
const REFRESH: &str = "fixture-refresh-token";
const EXTRA: &str = "fixture-extra-secret";

struct Env {
    dir: TempDir,
}

fn script(path: &std::path::Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        fs::create_dir_all(p.join("bin")).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_agy-cli"), p.join("bin/agy-cli")).unwrap();
        // Drops the SSH option and host, then runs the remote command as the authority.
        script(
            &p.join("bin/ssh"),
            "#!/bin/sh\nshift 3\n[ -n \"$FAKE_EXPORT\" ] && exec cat \"$FAKE_EXPORT\"\nHOME=\"$AUTHORITY_HOME\" \"$@\"\nrc=$?\n[ -n \"$TOUCH_ON_EXIT\" ] && printf concurrent > \"$TOUCH_ON_EXIT\"\nexit $rc\n",
        );
        script(
            &p.join("bin/agy"),
            "#!/bin/sh\nprintf '%s' \"$AGY_CLI_FORCE_FILE_TOKEN_STORAGE\" > \"$HOME/storage-env\"\ncase \"$1\" in --version) echo 1.5.30 ;; usage) [ -f \"$HOME/refreshed\" ] && cp \"$HOME/refreshed\" \"$HOME/.gemini/antigravity-cli/antigravity-oauth-token\"; echo '{}' ;; esac\n",
        );
        fs::create_dir_all(p.join("fresh")).unwrap();
        for home in ["authority", "replica"] {
            fs::create_dir_all(p.join(home).join(".gemini/antigravity-cli")).unwrap();
        }
        Self { dir }
    }

    fn token(&self, home: &str) -> PathBuf {
        self.dir
            .path()
            .join(home)
            .join(".gemini/antigravity-cli/antigravity-oauth-token")
    }

    fn login(&self, home: &str, value: &Value) {
        fs::write(self.token(home), serde_json::to_vec(value).unwrap()).unwrap();
    }

    fn run(&self, home: &str, args: &[&str]) -> (i32, String, String) {
        self.run_env(home, args, &[])
    }

    fn run_env(&self, home: &str, args: &[&str], extra: &[(&str, &str)]) -> (i32, String, String) {
        let out = self.command(home, args, extra).output().unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    /// The same run with stdout attached to a pseudo-terminal.
    ///
    /// A PTY is the only faithful way to observe the export guard:
    /// `is_terminal` is a property of the descriptor the process inherits, so
    /// neither a pipe nor a redirected file reproduces the mistyped redirect
    /// the guard protects against.
    fn run_on_terminal(
        &self,
        home: &str,
        args: &[&str],
        extra: &[(&str, &str)],
    ) -> (i32, String, String) {
        let run = nils_test_support::pty::run_on_terminal(self.command(home, args, extra));
        (run.code, run.terminal, run.stderr)
    }

    fn command(&self, home: &str, args: &[&str], extra: &[(&str, &str)]) -> Command {
        let p = self.dir.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_agy-cli"));
        command
            .env_clear()
            .envs(extra.iter().copied())
            .env("PATH", format!("{}:/usr/bin:/bin", p.join("bin").display()))
            .env("HOME", p.join(home))
            .env("AUTHORITY_HOME", p.join("authority"))
            .env("AGY_CLI_BIN", p.join("bin/agy"))
            .args(args)
            .stdin(Stdio::null())
            // Explicit so the PTY runner has a stderr to capture; `.output()`
            // pipes both streams either way.
            .stderr(Stdio::piped());
        command
    }
}

fn authority_login() -> Value {
    json!({
        "token": {
            "access_token": ACCESS,
            "token_type": "Bearer",
            "refresh_token": REFRESH,
            "expiry": "2099-01-01T00:00:00Z",
            "expires_in": 3599,
            "unlisted": EXTRA,
        },
        "auth_method": "oauth",
        "id_token_email": "user@example.invalid",
        "unlisted": EXTRA,
    })
}

#[test]
fn export_emits_an_access_only_payload() {
    let env = Env::new();
    env.login("authority", &authority_login());
    let (code, stdout, _) = env.run("authority", &["auth", "remote", "export", "--access-only"]);
    assert_eq!(code, 0);
    assert!(!stdout.contains(REFRESH) && !stdout.contains(EXTRA));
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        payload,
        json!({
            "token": {
                "access_token": ACCESS,
                "token_type": "Bearer",
                "expiry": "2099-01-01T00:00:00Z",
                "expires_in": 3599,
            },
            "auth_method": "oauth",
            "id_token_email": "user@example.invalid",
        })
    );
}

#[test]
fn export_refuses_without_access_only_or_a_usable_login() {
    let env = Env::new();
    env.login("authority", &authority_login());
    let (code, stdout, _) = env.run("authority", &["auth", "remote", "export"]);
    assert_eq!((code, stdout.as_str()), (64, ""));

    fs::remove_file(env.token("authority")).unwrap();
    let (code, stdout, _) = env.run("authority", &["auth", "remote", "export", "--access-only"]);
    assert_eq!((code, stdout.as_str()), (1, ""));

    env.login("authority", &json!({"token": {"refresh_token": REFRESH}}));
    let (code, stdout, stderr) =
        env.run("authority", &["auth", "remote", "export", "--access-only"]);
    assert_eq!((code, stdout.as_str()), (1, ""));
    assert!(!stderr.contains(REFRESH));
}

#[test]
fn pull_installs_the_access_only_login_atomically_without_printing_values() {
    let env = Env::new();
    env.login("authority", &authority_login());
    env.login(
        "replica",
        &json!({"token": {"access_token": "fixture-old"}}),
    );
    let args = [
        "auth",
        "remote",
        "pull",
        "--ssh",
        "authority",
        "--access-only",
        "--write-active",
    ];
    let (code, stdout, stderr) = env.run("replica", &args);
    assert_eq!(code, 0, "{stderr}");
    for secret in [ACCESS, REFRESH, EXTRA, "fixture-old"] {
        assert!(!stdout.contains(secret) && !stderr.contains(secret));
    }

    let path = env.token("replica");
    let installed: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(installed["token"]["access_token"], ACCESS);
    assert!(installed["token"].get("refresh_token").is_none());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // The atomic replace leaves no temporary file behind.
    let names: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");

    let mut json_args = args.to_vec();
    json_args.extend(["--format", "json"]);
    let (code, stdout, _) = env.run("replica", &json_args);
    assert_eq!(code, 0);
    let value: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["result"]["has_refresh_token"], false);
    assert_eq!(value["result"]["expires_at"], "2099-01-01T00:00:00Z");
    assert!(!stdout.contains(ACCESS));
}

#[test]
fn pull_requires_its_flags_a_valid_host_and_an_access_token() {
    let env = Env::new();
    env.login("authority", &authority_login());
    let pull = |extra: &[&str]| {
        let mut args = vec!["auth", "remote", "pull", "--ssh", "authority"];
        args.extend(extra);
        env.run("replica", &args)
    };
    assert_eq!(pull(&["--write-active"]).0, 64);
    assert_eq!(pull(&["--access-only"]).0, 64);
    let (code, ..) = env.run(
        "replica",
        &[
            "auth",
            "remote",
            "pull",
            "--ssh",
            "-oProxyCommand=bad",
            "--access-only",
            "--write-active",
        ],
    );
    assert_eq!(code, 64);
    assert!(!env.token("replica").exists());

    env.login("authority", &json!({"token": {"refresh_token": REFRESH}}));
    let (code, ..) = pull(&["--access-only", "--write-active"]);
    assert_eq!(code, 1);
    assert!(!env.token("replica").exists());
}

#[test]
fn agy_runs_with_the_file_token_store_forced() {
    let env = Env::new();
    // Without the forced file store agy would use the login Keychain on macOS.
    let (code, ..) = env.run("replica", &["auth", "status"]);
    assert_eq!(code, 0);
    assert_eq!(
        fs::read_to_string(env.dir.path().join("replica/storage-env")).unwrap(),
        "1"
    );
}

#[test]
fn export_refreshes_an_expired_login_first_or_refuses_it() {
    let env = Env::new();
    let mut expired = authority_login();
    expired["token"]["expiry"] = json!("2020-01-01T00:00:00Z");
    expired["token"]["access_token"] = json!("fixture-expired-access");
    env.login("authority", &expired);

    // agy cannot refresh: nothing stale is handed out.
    let (code, stdout, stderr) =
        env.run("authority", &["auth", "remote", "export", "--access-only"]);
    assert_eq!((code, stdout.as_str()), (1, ""));
    assert!(!stderr.contains("fixture-expired-access"));

    // A near-expiry token (inside the default margin) is refused the same way.
    expired["token"]["expiry"] =
        json!((jiff::Timestamp::now() + std::time::Duration::from_secs(60)).to_string());
    env.login("authority", &expired);
    let (code, stdout, _) = env.run("authority", &["auth", "remote", "export", "--access-only"]);
    assert_eq!((code, stdout.as_str()), (1, ""));
    // A smaller margin accepts it without running agy.
    let (code, ..) = env.run(
        "authority",
        &[
            "auth",
            "remote",
            "export",
            "--access-only",
            "--margin",
            "10",
        ],
    );
    assert_eq!(code, 0);

    // The fake agy refreshes the live login when it runs `usage`.
    fs::write(
        env.dir.path().join("authority/refreshed"),
        serde_json::to_vec(&authority_login()).unwrap(),
    )
    .unwrap();
    let (code, stdout, _) = env.run("authority", &["auth", "remote", "export", "--access-only"]);
    assert_eq!(code, 0);
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(payload["token"]["access_token"], ACCESS);
    assert!(!stdout.contains(REFRESH));
}

#[test]
fn export_accepts_a_token_agy_would_not_renew_yet() {
    let env = Env::new();
    let mut login = authority_login();
    // agy renews only inside about 300 s; at 400 s a refusal would be spurious.
    login["token"]["expiry"] =
        json!((jiff::Timestamp::now() + std::time::Duration::from_secs(400)).to_string());
    env.login("authority", &login);
    let (code, stdout, _) = env.run("authority", &["auth", "remote", "export", "--access-only"]);
    assert_eq!(code, 0);
    assert!(stdout.contains(ACCESS));
}

const PULL: [&str; 7] = [
    "auth",
    "remote",
    "pull",
    "--ssh",
    "authority",
    "--access-only",
    "--write-active",
];

#[test]
fn export_keeps_only_scalar_fields_and_a_parsed_expiry() {
    let env = Env::new();
    let mut login = authority_login();
    login["unified"] = json!({"nested": REFRESH});
    login["auth_method"] = json!({"refresh_token": REFRESH});
    login["id_token_email"] = json!(5);
    login["token"]["expiry"] = json!("2099-01-01T01:00:00+01:00");
    env.login("authority", &login);
    let (code, stdout, _) = env.run("authority", &["auth", "remote", "export", "--access-only"]);
    assert_eq!(code, 0);
    assert!(!stdout.contains(REFRESH));
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    assert!(payload.get("auth_method").is_none() && payload.get("id_token_email").is_none());
    assert!(payload.get("unified").is_none());
    assert_eq!(payload["token"]["expiry"], "2099-01-01T00:00:00Z");

    login["token"]["expiry"] = json!("marker-not-a-date");
    env.login("authority", &login);
    let (code, stdout, stderr) =
        env.run("authority", &["auth", "remote", "export", "--access-only"]);
    assert_eq!((code, stdout.as_str()), (1, ""));
    assert!(!stderr.contains("marker-not-a-date"));
}

#[test]
fn pull_sanitizes_a_hostile_remote_payload() {
    let env = Env::new();
    let fake = env.dir.path().join("fake-export");
    let mut hostile = authority_login();
    hostile["unified"] = json!({"nested": REFRESH});
    hostile["auth_method"] = json!({"refresh_token": REFRESH});
    hostile["token"]["expiry"] = json!("marker-not-a-date");
    fs::write(&fake, serde_json::to_vec(&hostile).unwrap()).unwrap();
    let extra = [("FAKE_EXPORT", fake.to_str().unwrap())];
    let (code, stdout, stderr) = env.run_env(
        "replica",
        &[PULL.as_slice(), &["--format", "json"]].concat(),
        &extra,
    );
    assert_eq!(code, 1);
    assert!(!format!("{stdout}{stderr}").contains("marker-not-a-date"));
    assert!(!env.token("replica").exists());

    hostile["token"]["expiry"] = json!("2099-01-01T01:00:00+01:00");
    fs::write(&fake, serde_json::to_vec(&hostile).unwrap()).unwrap();
    let (code, stdout, _) = env.run_env(
        "replica",
        &[PULL.as_slice(), &["--format", "json"]].concat(),
        &extra,
    );
    assert_eq!(code, 0);
    let installed = fs::read_to_string(env.token("replica")).unwrap();
    assert!(!installed.contains(REFRESH) && !installed.contains("auth_method"));
    let value: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["result"]["expires_at"], "2099-01-01T00:00:00Z");
}

#[test]
fn pull_refuses_to_replace_a_login_that_changed_during_the_fetch() {
    let env = Env::new();
    env.login("authority", &authority_login());
    env.login(
        "replica",
        &json!({"token": {"access_token": "fixture-old"}}),
    );
    let token = env.token("replica");
    let extra = [("TOUCH_ON_EXIT", token.to_str().unwrap())];
    let (code, stdout, _) = env.run_env(
        "replica",
        &[PULL.as_slice(), &["--format", "json"]].concat(),
        &extra,
    );
    assert_eq!(code, 1);
    let value: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["error"]["code"], "login-changed-during-pull");
    assert_eq!(fs::read_to_string(&token).unwrap(), "concurrent");
}

#[test]
fn pull_keeps_the_token_directory_private() {
    let env = Env::new();
    env.login("authority", &authority_login());
    let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

    // A missing token directory is created private.
    assert_eq!(env.run("fresh", &PULL).0, 0);
    assert_eq!(mode(env.token("fresh").parent().unwrap()), 0o700);

    // An existing permissive token directory is tightened.
    let dir = env.token("replica").parent().unwrap().to_path_buf();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(env.run("replica", &PULL).0, 0);
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&env.token("replica")), 0o600);
}

fn saved_pair(env: &Env) {
    for name in ["empty", "ready"] {
        let mut login = authority_login();
        login["token"]["access_token"] = json!(name);
        env.login("authority", &login);
        assert_eq!(env.run("authority", &["auth", "save", name]).0, 0);
    }
    for home in ["authority", "replica"] {
        env.login(home, &authority_login());
    }
}

#[test]
fn named_transport_is_exact_private_and_leaves_both_defaults_alone() {
    let env = Env::new();
    saved_pair(&env);
    let root = env.dir.path().join("bindings");
    let args = [
        "auth",
        "remote",
        "pull",
        "--ssh",
        "authority",
        "--access-only",
        "--name",
        "ready",
        "--into",
        root.to_str().unwrap(),
        "--format",
        "json",
    ];
    let (code, stdout, _) = env.run("replica", &args);
    assert_eq!(code, 0);
    let receipt: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(receipt["result"]["name"], "ready");
    assert_eq!(receipt["result"]["has_refresh_token"], false);
    let path = env.token("bindings/ready");
    let installed = fs::read(&path).unwrap();
    let value: Value = serde_json::from_slice(&installed).unwrap();
    assert!(value["token"]["access_token"] == "ready");
    assert!(value["token"].get("refresh_token").is_none());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let fake = env.dir.path().join("wrong");
    let mut wrong = authority_login();
    wrong["name"] = json!("empty");
    fs::write(&fake, serde_json::to_vec(&wrong).unwrap()).unwrap();
    let (code, out, err) =
        env.run_env("replica", &args, &[("FAKE_EXPORT", fake.to_str().unwrap())]);
    assert_ne!(code, 0);
    assert!(!format!("{out}{err}").contains(REFRESH));
    assert!(fs::read(path).unwrap() == installed);
    for home in ["authority", "replica"] {
        assert!(
            fs::read(env.token(home)).unwrap() == serde_json::to_vec(&authority_login()).unwrap()
        );
    }
}

#[test]
fn named_refresh_commits_only_a_successful_renewal() {
    let env = Env::new();
    let mut due = authority_login();
    due["token"]["expiry"] = json!("2000-01-01T00:00:00Z");
    env.login("authority", &due);
    assert_eq!(env.run("authority", &["auth", "save", "due"]).0, 0);
    env.login("authority", &authority_login());
    let path = env
        .dir
        .path()
        .join("authority/.config/agy_secrets/due.json");
    let before = fs::read(&path).unwrap();
    let args = [
        "auth",
        "remote",
        "export",
        "--access-only",
        "--name",
        "due",
        "--margin",
        "60",
    ];
    let (code, out, _) = env.run("authority", &args);
    assert_ne!(code, 0);
    assert!(out.is_empty() && fs::read(&path).unwrap() == before);
    let fresh = env.dir.path().join("fresh/renewed");
    fs::write(&fresh, serde_json::to_vec(&authority_login()).unwrap()).unwrap();
    script(
        &env.dir.path().join("bin/agy"),
        "#!/bin/sh\ncp \"$NEW_LOGIN\" \"$HOME/.gemini/antigravity-cli/antigravity-oauth-token\"\n",
    );
    let (code, out, _) = env.run_env(
        "authority",
        &args,
        &[("NEW_LOGIN", fresh.to_str().unwrap())],
    );
    assert_eq!(code, 0);
    assert!(!out.contains(REFRESH));
    assert!(fs::read(&path).unwrap() != before);
    assert_eq!(env.run("authority", &args).0, 0);
}

#[test]
fn named_probe_requires_a_matching_empty_week_for_a_disabled_five_hour_limit() {
    let env = Env::new();
    saved_pair(&env);
    script(
        &env.dir.path().join("bin/agy"),
        r#"#!/bin/sh
printf '%s\n' "$FAKE_USAGE"
"#,
    );
    let probe = |response: &str| {
        let raw = json!({ "response": response }).to_string();
        let (code, stdout, _) = env.run_env(
            "authority",
            &["diag", "rate-limits", "--name", "ready", "--format", "json"],
            &[("FAKE_USAGE", &raw)],
        );
        (code, serde_json::from_str::<Value>(&stdout).unwrap())
    };
    let disabled = "A\tFive Hour Limit Remaining\tdisabled\t";
    let weekly = "A\tWeekly Limit Remaining\t0%\t";
    let (code, data) = probe(&format!("{weekly}\n{disabled}"));
    assert_eq!(code, 0);
    assert_eq!(data["result"]["exhausted"], true);

    for response in [
        format!("B\tWeekly Limit Remaining\t0%\t\n{disabled}"),
        format!("A\tWeekly Limit Remaining\t20%\t\n{disabled}"),
        format!("{weekly}\n{disabled}\nA\tUnexpected\t0%\t"),
    ] {
        let (code, data) = probe(&response);
        assert_eq!(code, 1);
        assert_eq!(data["error"]["code"], "named-usage-unavailable");
        assert!(data.get("result").is_none());
    }
}

#[test]
fn named_probe_uses_only_the_requested_access_without_refresh() {
    let env = Env::new();
    saved_pair(&env);
    script(
        &env.dir.path().join("bin/agy"),
        r#"#!/bin/sh
file="$HOME/.gemini/antigravity-cli/antigravity-oauth-token"
grep -q refresh_token "$file" && exit 1
if grep -q empty "$file"; then left=0; elif grep -q ready "$file"; then left=70; else exit 1; fi
printf '{"windows":[{"label":"daily","used_percent":%s,"remaining_percent":%s}]}' "$((100-left))" "$left"
"#,
    );
    let probe = |name: &str| {
        env.run(
            "authority",
            &["diag", "rate-limits", "--name", name, "--format", "json"],
        )
    };
    for (name, exhausted) in [("empty", true), ("ready", false)] {
        let (code, out, _) = probe(name);
        assert_eq!(code, 0);
        let value: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["schema_version"], "agy-cli.diag.named-rate-limits.v1");
        assert_eq!(value["result"]["name"], name);
        assert_eq!(value["result"]["exhausted"], exhausted);
    }
    assert_ne!(probe("missing").0, 0);
}

fn pull_named<'a>(root: &'a str, name: &'a str) -> [&'a str; 12] {
    [
        "auth",
        "remote",
        "pull",
        "--ssh",
        "authority",
        "--access-only",
        "--name",
        name,
        "--into",
        root,
        "--format",
        "json",
    ]
}

#[test]
fn named_renewal_is_refused_unless_identity_and_validity_hold() {
    let env = Env::new();
    let mut due = authority_login();
    due["token"]["expiry"] = json!("2000-01-01T00:00:00Z");
    env.login("authority", &due);
    assert_eq!(env.run("authority", &["auth", "save", "due"]).0, 0);
    let path = env
        .dir
        .path()
        .join("authority/.config/agy_secrets/due.json");
    let before = fs::read(&path).unwrap();
    script(
        &env.dir.path().join("bin/agy"),
        "#!/bin/sh\ncp \"$NEW_LOGIN\" \"$HOME/.gemini/antigravity-cli/antigravity-oauth-token\"\n",
    );
    let args = [
        "auth",
        "remote",
        "export",
        "--access-only",
        "--name",
        "due",
        "--margin",
        "60",
    ];
    let mut other = authority_login();
    other["id_token_email"] = json!("other@example.invalid");
    let mut stale = authority_login();
    stale["token"]["expiry"] = json!("2000-01-02T00:00:00Z");
    for (label, renewed) in [("identity", other), ("validity", stale)] {
        let file = env.dir.path().join(format!("fresh/{label}"));
        fs::write(&file, serde_json::to_vec(&renewed).unwrap()).unwrap();
        let (code, out, _) =
            env.run_env("authority", &args, &[("NEW_LOGIN", file.to_str().unwrap())]);
        assert_ne!(code, 0, "{label} mismatch must refuse");
        assert!(out.is_empty(), "{label}");
        assert!(fs::read(&path).unwrap() == before, "{label}");
    }
}

#[test]
fn named_probe_fails_on_an_expired_profile_or_an_unrecognized_window() {
    let env = Env::new();
    let mut expired = authority_login();
    expired["token"]["expiry"] = json!("2000-01-01T00:00:00Z");
    env.login("authority", &expired);
    assert_eq!(env.run("authority", &["auth", "save", "expired"]).0, 0);
    env.login("authority", &authority_login());
    assert_eq!(env.run("authority", &["auth", "save", "partial"]).0, 0);
    script(
        &env.dir.path().join("bin/agy"),
        r#"#!/bin/sh
if grep -q 2000-01-01 "$HOME/.gemini/antigravity-cli/antigravity-oauth-token"; then
  printf '{"windows":[{"label":"daily","used_percent":10,"remaining_percent":90}]}'
else
  printf '{"windows":[{"label":"daily","used_percent":10,"remaining_percent":90},{"label":"weekly"}]}'
fi
"#,
    );
    for name in ["expired", "partial"] {
        let (code, out, _) = env.run(
            "authority",
            &["diag", "rate-limits", "--name", name, "--format", "json"],
        );
        assert_ne!(code, 0, "{name} must fail the check");
        assert!(!out.contains("\"exhausted\""), "{name}");
    }
}

#[test]
fn named_pull_refuses_hostile_names_and_destinations() {
    let env = Env::new();
    let p = env.dir.path();
    env.login("replica", &authority_login());
    let live = fs::read(env.token("replica")).unwrap();
    let fake = p.join("hostile");
    let export = |name: &str| {
        let mut value = authority_login();
        value["name"] = json!(name);
        fs::write(&fake, serde_json::to_vec(&value).unwrap()).unwrap();
    };
    let fake_env = [("FAKE_EXPORT", fake.to_str().unwrap())];
    let root = p.join("bindings");
    let root_str = root.to_str().unwrap();
    for name in ["../escape", "ready.json", "a/b"] {
        export(name);
        let (code, _, _) = env.run_env("replica", &pull_named(root_str, name), &fake_env);
        assert_ne!(code, 0, "{name}");
    }
    assert!(!p.join("escape").exists() && !root.join("ready.json").exists());
    // A symlinked DIR/NAME is not followed.
    let outside = p.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
    export("linked");
    let (code, _, _) = env.run_env("replica", &pull_named(root_str, "linked"), &fake_env);
    assert_ne!(code, 0);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    // DIR/NAME equal to the caller's HOME would replace its live login.
    export("replica");
    let (code, _, _) = env.run_env(
        "replica",
        &pull_named(p.to_str().unwrap(), "replica"),
        &fake_env,
    );
    assert_ne!(code, 0);
    assert!(fs::read(env.token("replica")).unwrap() == live);
}

/// The refusal is the guard, not some other failure: exit `64` is the usage
/// exit this command returns for it, and stderr has to name the escape hatch so
/// an operator who means the terminal knows what to pass.
///
/// This runs before `assert_no_payload`, so a regressed guard fails here first
/// and this message is the one that reaches the log. It therefore withholds the
/// captured stdout, which is where the payload goes, and reports only its length.
/// stderr stays: it carries the refusal hint and no credential, so it is what
/// makes a wrong exit code diagnosable.
fn assert_refusal(code: i32, terminal: &str, stderr: &str) {
    assert_eq!(
        code,
        64,
        "expected the usage exit, got {code}; captured {} bytes of stdout, \
         withheld; stderr: {stderr}",
        terminal.len()
    );
    assert!(
        stderr.contains("agy-remote-export:"),
        "stderr does not name the command: {stderr}"
    );
    assert!(
        stderr.contains("--allow-tty"),
        "stderr does not name the escape hatch: {stderr}"
    );
}

/// Neither stream may carry the payload, in any of its shapes.
///
/// A failure names the stream and the position of the offending secret, but never
/// the secret's value and never the captured stream itself. This assertion is the
/// guard against a credential reaching a log, and a test log is public; echoing
/// what it caught would write the leak it exists to prevent.
fn assert_no_payload(terminal: &str, stderr: &str, secrets: &[&str]) {
    for (stream, text) in [("stdout", terminal), ("stderr", stderr)] {
        for (index, secret) in secrets.iter().enumerate() {
            assert!(
                !text.contains(secret),
                "{stream} holds secret #{index} of {}; captured {} bytes, withheld",
                secrets.len(),
                text.len()
            );
        }
        assert!(
            !text.contains("access_token"),
            "{stream} holds the payload key; captured {} bytes, withheld",
            text.len()
        );
    }
}

#[test]
fn export_refuses_a_terminal_stdout() {
    let env = Env::new();
    env.login("authority", &authority_login());

    let (code, terminal, stderr) = env.run_on_terminal(
        "authority",
        &["auth", "remote", "export", "--access-only"],
        &[],
    );

    assert_refusal(code, &terminal, &stderr);
    assert_no_payload(&terminal, &stderr, &[ACCESS, REFRESH, EXTRA]);
}

#[test]
fn export_allow_tty_prints_the_payload_to_a_terminal() {
    let env = Env::new();
    env.login("authority", &authority_login());

    let (code, terminal, stderr) = env.run_on_terminal(
        "authority",
        &["auth", "remote", "export", "--access-only", "--allow-tty"],
        &[],
    );

    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(
        terminal.contains(ACCESS),
        "the payload is absent from the terminal; captured {} bytes, withheld",
        terminal.len()
    );
    assert!(
        !terminal.contains(REFRESH),
        "the terminal carries the refresh token; captured {} bytes, withheld",
        terminal.len()
    );
}

/// A refused export must not refresh the live login. The fake agy would
/// install `refreshed` over the live token, so an unchanged token file proves
/// the guard ran before the refresh rather than after it.
#[test]
fn export_refusal_leaves_an_expiring_live_login_unrefreshed() {
    let env = Env::new();
    let mut expiring = authority_login();
    expiring["token"]["expiry"] = json!("2020-01-01T00:00:00Z");
    expiring["token"]["access_token"] = json!("fixture-expiring-access");
    env.login("authority", &expiring);
    fs::write(
        env.dir.path().join("authority/refreshed"),
        serde_json::to_vec(&authority_login()).unwrap(),
    )
    .unwrap();
    let before = fs::read(env.token("authority")).unwrap();

    let (code, terminal, stderr) = env.run_on_terminal(
        "authority",
        &["auth", "remote", "export", "--access-only"],
        &[],
    );

    assert_refusal(code, &terminal, &stderr);
    assert_no_payload(
        &terminal,
        &stderr,
        &[ACCESS, REFRESH, "fixture-expiring-access"],
    );
    assert!(
        fs::read(env.token("authority")).unwrap() == before,
        "the refused export rewrote the live credential file"
    );
}

/// The named path renews and persists a due login, so the guard has to run
/// before `named::export` reaches that renewal.
#[test]
fn export_refusal_leaves_a_due_named_login_unrenewed() {
    let env = Env::new();
    let mut due = authority_login();
    due["token"]["expiry"] = json!("2000-01-01T00:00:00Z");
    env.login("authority", &due);
    assert_eq!(env.run("authority", &["auth", "save", "due"]).0, 0);
    env.login("authority", &authority_login());
    let path = env
        .dir
        .path()
        .join("authority/.config/agy_secrets/due.json");
    let before = fs::read(&path).unwrap();
    let renewed = env.dir.path().join("fresh/renewed");
    fs::write(&renewed, serde_json::to_vec(&authority_login()).unwrap()).unwrap();
    script(
        &env.dir.path().join("bin/agy"),
        "#!/bin/sh\ncp \"$NEW_LOGIN\" \"$HOME/.gemini/antigravity-cli/antigravity-oauth-token\"\n",
    );

    let (code, terminal, stderr) = env.run_on_terminal(
        "authority",
        &[
            "auth",
            "remote",
            "export",
            "--access-only",
            "--name",
            "due",
            "--margin",
            "60",
        ],
        &[("NEW_LOGIN", renewed.to_str().unwrap())],
    );

    assert_refusal(code, &terminal, &stderr);
    assert_no_payload(&terminal, &stderr, &[ACCESS, REFRESH]);
    assert!(
        fs::read(&path).unwrap() == before,
        "the refused export renewed the named login on disk"
    );
}

/// Synthetic provider shape. An absolute expiry serves without a duration.
fn unified_login() -> Value {
    let mut login = authority_login();
    let object = login.as_object_mut().unwrap();
    object.remove("unlisted");
    let token = object["token"].as_object_mut().unwrap();
    token.remove("expires_in");
    token.remove("unlisted");
    object.insert("unified".into(), json!(true));
    assert!(object.len() == 4 && object["token"].as_object().unwrap().len() == 4);
    login
}

fn parent_marker(file: &std::path::Path) -> PathBuf {
    file.parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("antigravity-unified-session")
}

#[test]
#[cfg(target_os = "linux")]
fn managed_export_uses_the_inner_marker_even_with_a_caller_override() {
    let env = Env::new();
    let file = env.token("authority");
    let inner = file.with_file_name("antigravity-oauth-token-unified-session");
    let parent = parent_marker(&file);
    env.login("authority", &authority_login());
    let unified = file.with_file_name("antigravity-oauth-token-unified");
    fs::write(&unified, serde_json::to_vec(&unified_login()).unwrap()).unwrap();
    let before = [fs::read(&file).unwrap(), fs::read(&unified).unwrap()];
    for (outer, local) in [(false, false), (false, true), (true, false), (true, true)] {
        for (path, present) in [(&parent, outer), (&inner, local)] {
            if present {
                fs::write(path, []).unwrap();
            } else if path.exists() {
                fs::remove_file(path).unwrap();
            }
        }
        for vars in [
            &[][..],
            &[("SSH_CONNECTION", "set"), ("AGY_UNIFIED_LOGIN", "false")][..],
        ] {
            let (code, output, _) = env.run_env(
                "authority",
                &["auth", "remote", "export", "--access-only"],
                vars,
            );
            assert_eq!(code, 0);
            let value: Value = serde_json::from_str(&output).unwrap();
            assert_eq!(value["login_format"] == "unified", local);
            assert!(parent.exists() == outer && inner.exists() == local);
        }
    }
    assert!(before == [fs::read(&file).unwrap(), fs::read(&unified).unwrap()]);
}

#[test]
#[cfg(target_os = "linux")]
fn original_pull_clears_both_markers_without_touching_the_inactive_login() {
    let env = Env::new();
    env.login("authority", &authority_login());
    env.login("replica", &unified_login());
    let file = env.token("replica");
    let unified = select_unified(&file);
    let before = fs::read(&unified).unwrap();
    let parent = parent_marker(&file);
    assert_eq!(env.run("replica", &PULL).0, 0);
    assert!(file.is_file() && fs::read(unified).unwrap() == before);
    assert!(
        !file
            .with_file_name("antigravity-oauth-token-unified-session")
            .exists()
    );
    assert!(!parent.exists());
}

#[test]
fn explicit_save_cannot_replace_a_renewable_profile_with_a_replica() {
    let env = Env::new();
    let name = std::process::id().to_string();
    env.login("replica", &authority_login());
    assert_eq!(env.run("replica", &["auth", "save", &name]).0, 0);
    let saved = env
        .dir
        .path()
        .join("replica/.config/agy_secrets")
        .join(format!("{name}.json"));
    let before = fs::read(&saved).unwrap();
    let mut replica = authority_login();
    replica["token"]
        .as_object_mut()
        .unwrap()
        .remove("refresh_token");
    env.login("replica", &replica);
    let (code, _, _) = env.run("replica", &["auth", "save", &name, "--yes"]);
    assert!(fs::read(saved).unwrap() == before);
    assert_eq!(code, 1);
}

#[test]
fn unidentified_replica_warning_does_not_recommend_overwriting() {
    let env = Env::new();
    let name = std::process::id().to_string();
    env.login("replica", &authority_login());
    assert_eq!(env.run("replica", &["auth", "save", &name]).0, 0);
    env.login("authority", &authority_login());
    assert_eq!(env.run("replica", &PULL).0, 0);
    let (code, _, warning) = env.run("replica", &["auth", "use", &name]);
    assert_eq!(code, 0);
    assert!(warning.contains(".previous-login.json") && !warning.contains("auth save"));
}

fn select_unified(path: &std::path::Path) -> PathBuf {
    let unified = path.with_file_name("antigravity-oauth-token-unified");
    fs::rename(path, &unified).unwrap();
    fs::write(parent_marker(path), []).unwrap();
    fs::write(
        path.with_file_name("antigravity-oauth-token-unified-session"),
        [],
    )
    .unwrap();
    unified
}

#[test]
fn unified_export_and_both_install_destinations_preserve_only_access() {
    let env = Env::new();
    let source = unified_login();
    env.login("authority", &source);
    let authority = env.token("authority");
    select_unified(&authority);
    let args = ["auth", "remote", "export", "--access-only"];
    let (code, stdout, _) = env.run("authority", &args);
    assert_eq!(code, 0);
    assert!(!stdout.contains(REFRESH) && !stdout.contains(EXTRA));
    let export: Value = serde_json::from_str(&stdout).unwrap();
    assert!(export["unified"] == true && export["auth_method"] == source["auth_method"]);
    assert!(export["token"].get("expires_in").is_none());
    env.login("replica", &source);
    assert_eq!(env.run("replica", &PULL).0, 0);
    let verify = |file: PathBuf| {
        if cfg!(target_os = "linux") {
            assert!(parent_marker(&file).is_file());
        }
        let unified = file.with_file_name("antigravity-oauth-token-unified");
        assert!(
            file.with_file_name("antigravity-oauth-token-unified-session")
                .is_file()
        );
        assert_eq!(
            fs::metadata(&unified).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let value: Value = serde_json::from_slice(&fs::read(unified).unwrap()).unwrap();
        assert!(
            value["token"]["access_token"] == ACCESS
                && value["token"].get("refresh_token").is_none()
        );
        assert!(value.get("login_format").is_none());
        assert!(value["unified"] == true && value["token"].get("expires_in").is_none());
        assert!(
            value["auth_method"] == source["auth_method"]
                && value["id_token_email"] == source["id_token_email"]
        );
    };
    verify(env.token("replica"));
    assert_eq!(env.run("authority", &["auth", "save", "slot"]).0, 0);
    let root = env.dir.path().join("bindings");
    assert_eq!(
        env.run("replica", &pull_named(root.to_str().unwrap(), "slot"))
            .0,
        0
    );
    verify(env.token("bindings/slot"));

    fs::remove_file(parent_marker(&authority)).unwrap();
    fs::remove_file(authority.with_file_name("antigravity-oauth-token-unified-session")).unwrap();
    env.login("authority", &authority_login());
    assert_eq!(env.run("replica", &PULL).0, 0);
    assert!(
        !env.token("replica")
            .with_file_name("antigravity-oauth-token-unified-session")
            .exists()
    );
}

#[test]
fn missing_selected_file_allows_retry_of_an_interrupted_first_unified_pull() {
    let env = Env::new();
    env.login("authority", &unified_login());
    select_unified(&env.token("authority"));
    let original = env.token("replica");
    let unified = original.with_file_name("antigravity-oauth-token-unified");
    let marker = original.with_file_name("antigravity-oauth-token-unified-session");
    fs::write(&unified, std::process::id().to_be_bytes()).unwrap();
    let (code, stdout, stderr) = env.run("replica", &["auth", "remote", "export", "--access-only"]);
    assert_ne!(code, 0);
    assert!(stdout.is_empty() && stderr.contains("unsupported-login-format"));
    assert_eq!(env.run("replica", &PULL).0, 0);
    assert!(marker.is_file() && !original.exists());
    let installed: Value = serde_json::from_slice(&fs::read(unified).unwrap()).unwrap();
    assert!(installed["token"]["access_token"] == ACCESS);
    assert!(installed["token"].get("refresh_token").is_none());
}

#[test]
fn missing_selected_file_does_not_hide_a_marker_change_during_pull() {
    let env = Env::new();
    env.login("authority", &authority_login());
    let original = env.token("replica");
    let marker = original.with_file_name("antigravity-oauth-token-unified-session");
    let (code, stdout, _) = env.run_env(
        "replica",
        &[PULL.as_slice(), &["--format", "json"]].concat(),
        &[("TOUCH_ON_EXIT", marker.to_str().unwrap())],
    );
    assert_eq!(code, 1);
    let result: Value = serde_json::from_str(&stdout).unwrap();
    assert!(result["error"]["code"] == "login-changed-during-pull");
    assert!(marker.is_file() && !original.exists());
}

#[test]
fn unified_fetch_detects_a_selection_change_with_identical_bytes() {
    let env = Env::new();
    for home in ["authority", "replica"] {
        env.login(home, &authority_login());
    }
    let path = env.token("replica");
    fs::copy(
        &path,
        path.with_file_name("antigravity-oauth-token-unified"),
    )
    .unwrap();
    let marker = path.with_file_name("antigravity-oauth-token-unified-session");
    let (code, stdout, _) = env.run_env(
        "replica",
        &[
            "auth",
            "remote",
            "pull",
            "--ssh",
            "authority",
            "--access-only",
            "--write-active",
            "--format",
            "json",
        ],
        &[("TOUCH_ON_EXIT", marker.to_str().unwrap())],
    );
    assert_eq!(code, 1);
    let result: Value = serde_json::from_str(&stdout).unwrap();
    assert!(result["error"]["code"] == "login-changed-during-pull");
}

#[test]
fn unified_live_and_named_renewal_use_only_the_selected_file() {
    let env = Env::new();
    let mut login = unified_login();
    login["token"]["expiry"] = json!("2000-01-01T00:00:00Z");
    env.login("authority", &login);
    let unified = select_unified(&env.token("authority"));
    assert_eq!(env.run("authority", &["auth", "save", "slot"]).0, 0);
    fs::remove_file(parent_marker(&unified)).unwrap();
    let mut result = login.clone();
    result["token"]["expiry"] = json!("2099-01-01T00:00:00Z");
    let response = env.dir.path().join("fresh/result");
    // A loopback-only fake provider serves the local renewal response. Its
    // client sends no login data, and writes only to the selected path.
    script(
        &env.dir.path().join("bin/agy"),
        r#"#!/usr/bin/env python3
import os, socket, pathlib
home = pathlib.Path(os.environ["HOME"])
file = home / ".gemini/antigravity-cli/antigravity-oauth-token-unified"
assert os.environ.get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE") == "1"
assert "AGY_UNIFIED_LOGIN" not in os.environ
assert home.is_absolute() and file.is_file() and file.with_name(file.name+"-session").is_file()
with socket.create_server(("127.0.0.1", 0)) as local:
    with socket.create_connection(local.getsockname(), timeout=3) as client:
        with local.accept()[0] as server:
            server.sendall(pathlib.Path(os.environ["RESPONSE"]).read_bytes())
        file.write_bytes(client.makefile("rb").read())
"#,
    );
    let args = [
        "auth",
        "remote",
        "export",
        "--access-only",
        "--name",
        "slot",
    ];
    let live = ["auth", "remote", "export", "--access-only"];
    let mut changed = result.clone();
    changed["id_token_email"] = json!(std::process::id().to_string());
    let mut missing_flag = result.clone();
    missing_flag.as_object_mut().unwrap().remove("unified");
    for invalid in [&changed, &missing_flag] {
        fs::write(&response, serde_json::to_vec(invalid).unwrap()).unwrap();
        for command in [&args[..], &live[..]] {
            let (code, out, _) = env.run_env(
                "authority",
                command,
                &[("RESPONSE", response.to_str().unwrap())],
            );
            assert!(code != 0 && out.is_empty());
        }
        fs::write(&unified, serde_json::to_vec(&login).unwrap()).unwrap();
    }
    fs::write(&response, serde_json::to_vec(&result).unwrap()).unwrap();
    let refresh = |args: &[&str]| {
        let mut vars = vec![("RESPONSE", response.to_str().unwrap())];
        if cfg!(target_os = "linux") {
            vars.extend([("SSH_CONNECTION", "set"), ("AGY_UNIFIED_LOGIN", "false")]);
        }
        let (code, out, _) = env.run_env("authority", args, &vars);
        assert_eq!(code, 0);
        assert!(!out.contains(REFRESH));
        let access: Value = serde_json::from_str(&out).unwrap();
        assert!(access["unified"] == true && access["token"].get("expires_in").is_none());
    };
    refresh(&args);
    assert!(fs::read(&unified).unwrap() == serde_json::to_vec(&login).unwrap());
    assert_eq!(env.run("authority", &args).0, 0);
    refresh(&live);
    assert!(fs::read(&unified).unwrap() == serde_json::to_vec(&result).unwrap());
    fs::remove_file(&unified).unwrap();
    fs::remove_file(
        env.token("authority")
            .with_file_name("antigravity-oauth-token-unified-session"),
    )
    .unwrap();
    assert_eq!(env.run("authority", &["auth", "use", "slot"]).0, 0);
    assert!(fs::read(unified).unwrap() == serde_json::to_vec(&result).unwrap());
}

#[test]
fn unified_pull_rejects_untrusted_layout_metadata_before_installing() {
    let env = Env::new();
    let file = env.dir.path().join("hostile");
    for tag in [Value::Null, json!("../escape"), json!({"file": "unified"})] {
        let mut login = authority_login();
        login["login_format"] = tag;
        fs::write(&file, serde_json::to_vec(&login).unwrap()).unwrap();
        let (code, out, err) =
            env.run_env("replica", &PULL, &[("FAKE_EXPORT", file.to_str().unwrap())]);
        assert_ne!(code, 0);
        assert!(!out.contains(ACCESS) && !err.contains(REFRESH));
        assert!(!env.token("replica").exists());
    }
}

#[test]
fn switch_from_access_only_replica_preserves_a_saved_unified_login() {
    check_replica_switch(true);
}

#[test]
fn switch_from_access_only_replica_preserves_a_saved_original_login() {
    check_replica_switch(false);
}

fn check_replica_switch(unified: bool) {
    let env = Env::new();
    let source = if unified {
        unified_login()
    } else {
        authority_login()
    };
    // The stub confirms the same synthetic identity at save and switch.
    script(
        &env.dir.path().join("bin/agy"),
        r#"#!/bin/sh
case "$1" in
  --version) echo 1.6.4 ;;
  login) printf 'Signed in as %s (synthetic).\n' "$TEST_IDENTITY" ;;
  usage) echo '{}' ;;
esac
"#,
    );
    let identity = source["id_token_email"].as_str().unwrap();
    let run = |args: &[&str]| env.run_env("replica", args, &[("TEST_IDENTITY", identity)]);
    env.login("replica", &json!({"other":true}));
    assert_eq!(env.run("replica", &["auth", "save", "other"]).0, 0);
    for home in ["authority", "replica"] {
        env.login(home, &source);
        if unified {
            select_unified(&env.token(home));
        }
    }
    assert_eq!(run(&["auth", "save", "slot"]).0, 0);
    let saved = env.dir.path().join("replica/.config/agy_secrets/slot.json");
    let before = fs::read(&saved).unwrap();
    let original = env.token("replica");
    let selected = if unified {
        original.with_file_name("antigravity-oauth-token-unified")
    } else {
        original
    };
    let renewable = fs::read(&selected).unwrap();
    assert!(
        source["token"]["refresh_token"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    assert_eq!(env.run("replica", &PULL).0, 0);
    let access: Value = serde_json::from_slice(&fs::read(&selected).unwrap()).unwrap();
    assert!(access["token"].get("refresh_token").is_none());
    let (code, out, _) = run(&["auth", "current", "--format", "json"]);
    assert_eq!(code, 0);
    let current: Value = serde_json::from_str(&out).unwrap();
    assert!(current["result"]["match_mode"] == "identity");
    let (code, _, warning) = run(&["auth", "use", "other"]);
    assert!(code == 0 && !warning.contains("auth save"));
    assert!(fs::read(&saved).unwrap() == before);
    assert_eq!(run(&["auth", "use", "slot"]).0, 0);
    assert!(fs::read(&selected).unwrap() == renewable);

    // A genuine renewal with the same identity still needs to sync back.
    let mut renewed = source.clone();
    renewed["token"]["expiry"] = json!("2099-01-02T00:00:00Z");
    let bytes = serde_json::to_vec(&renewed).unwrap();
    fs::write(&selected, &bytes).unwrap();
    assert_eq!(run(&["auth", "use", "other"]).0, 0);
    assert_eq!(run(&["auth", "use", "slot"]).0, 0);
    assert!(fs::read(&selected).unwrap() == bytes);
}

#[test]
fn unified_saved_profile_transfers_to_a_second_home_and_restores_the_original() {
    let env = Env::new();
    let saved = |home: &str| env.dir.path().join(home).join(".config/agy_secrets");
    let original = authority_login();
    let source = unified_login();
    let previous = env.token("replica");
    env.login("replica", &original);
    let inactive = previous.with_file_name("antigravity-oauth-token-unified");
    fs::write(&inactive, serde_json::to_vec(&source).unwrap()).unwrap();
    let original_bytes = fs::read(&previous).unwrap();
    let dormant_bytes = fs::read(&inactive).unwrap();
    assert_eq!(env.run("replica", &["auth", "save", "local"]).0, 0);
    let existing = saved("replica").join("local.json");
    let before = fs::read(&existing).unwrap();
    assert!(fs::read(&inactive).unwrap() == dormant_bytes);
    env.login("authority", &source);
    let unified = select_unified(&env.token("authority"));
    assert_eq!(env.run("authority", &["auth", "save", "incoming"]).0, 0);
    let from = saved("authority").join("incoming.json");
    let to = saved("replica").join("incoming.json");
    fs::copy(&from, &to).unwrap();
    let current = |key: &str| {
        let (status, out, _) = env.run("replica", &["auth", "current", "--format", "json"]);
        assert_eq!(status, 0);
        let data: Value = serde_json::from_str(&out).unwrap();
        assert!(data["result"]["matched_secret"] == key);
    };
    current("local.json");
    assert_eq!(env.run("replica", &["auth", "use", "incoming"]).0, 0);
    current("incoming.json");
    let marker = previous.with_file_name("antigravity-oauth-token-unified-session");
    assert!(marker.is_file() && fs::read(&inactive).unwrap() == fs::read(&unified).unwrap());
    assert_eq!(env.run("replica", &["auth", "use", "local"]).0, 0);
    current("local.json");
    assert!(!marker.exists() && fs::read(&previous).unwrap() == original_bytes);
    assert!(fs::read(inactive).unwrap() == dormant_bytes);
    assert!(
        fs::read(existing).unwrap() == before && fs::read(from).unwrap() == fs::read(to).unwrap()
    );
}

#[cfg(target_os = "linux")]
mod split_login {
    use super::{
        Env, PULL, Value, authority_login, fs, json, parent_marker, script, select_unified,
        unified_login,
    };
    use pretty_assertions::assert_eq;

    fn assert_refused(result: (i32, String, String)) {
        let (code, output, _) = result;
        assert!(code == 1);
        let error = &serde_json::from_str::<Value>(&output).unwrap()["error"];
        assert!(error["code"] == "unsaved-caller-login");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("agy-cli auth save <name>")
        );
    }

    fn check_switch(parent_only: bool, managed_present: bool) {
        let env = Env::new();
        let original = env.token("replica");
        let unified = original.with_file_name("antigravity-oauth-token-unified");
        let parent = parent_marker(&original);
        let inner = original.with_file_name("antigravity-oauth-token-unified-session");
        let (caller, managed) = if parent_only {
            fs::write(&parent, []).unwrap();
            (&unified, &original)
        } else {
            fs::write(&inner, []).unwrap();
            (&original, &unified)
        };
        let id = std::process::id();
        let target = id.to_string();
        let keep = format!("{id}0");
        let run = |args: &[&str]| env.run("replica", args);
        fs::write(caller, id.to_be_bytes()).unwrap();
        assert_eq!(run(&["auth", "save", &target]).0, 0);
        let profiles = env.dir.path().join("replica/.config/agy_secrets");
        let saved = profiles.join(format!("{target}.json"));
        let previous = profiles.join(".previous-login.json");
        let before = fs::read(&saved).unwrap();
        let renewable = |n: u32| json!({"token":{"refresh_token":n.to_string()}}).to_string();
        let live = renewable(id);
        fs::write(caller, &live).unwrap();
        if managed_present {
            fs::write(managed, renewable(id + 1)).unwrap();
        }
        let prior = fs::read(managed).ok();
        let switch = || run(&["auth", "use", &target, "--format", "json"]);
        assert_refused(switch());
        assert!(fs::read_to_string(caller).unwrap() == live && fs::read(managed).ok() == prior);
        assert!(parent.exists() == parent_only && inner.exists() != parent_only);
        assert!(fs::read(saved).unwrap() == before && !previous.exists());

        assert_eq!(run(&["auth", "save", &keep]).0, 0);
        let (code, _, warning) = switch();
        assert_eq!(code, 0);
        assert!(fs::read(caller).unwrap() == id.to_be_bytes());
        assert!(parent.exists() == parent_only && inner.exists() == parent_only);
        assert!(previous.exists() == managed_present);
        assert!(warning.contains("previous managed login") == managed_present);
        assert_eq!(run(&["auth", "use", &keep]).0, 0);
        assert!(fs::read_to_string(caller).unwrap() == live);
    }

    #[test]
    fn parent_only_protects_unified_login() {
        check_switch(true, true);
    }

    #[test]
    fn inner_only_protects_original_login() {
        check_switch(false, true);
    }

    #[test]
    fn missing_managed_login_still_protects_caller() {
        check_switch(true, false);
    }

    #[test]
    fn active_pull_requires_a_saved_caller_login() {
        let env = Env::new();
        env.login("authority", &unified_login());
        select_unified(&env.token("authority"));
        let original = env.token("replica");
        let caller = original.with_file_name("antigravity-oauth-token-unified");
        let inner = original.with_file_name("antigravity-oauth-token-unified-session");
        fs::write(parent_marker(&original), []).unwrap();
        let id = std::process::id().to_string();
        fs::write(&caller, &id).unwrap();
        let pull = || {
            env.run(
                "replica",
                &[PULL.as_slice(), &["--format", "json"]].concat(),
            )
        };
        assert_refused(pull());
        assert!(fs::read_to_string(&caller).unwrap() == id && !original.exists());
        assert!(parent_marker(&original).exists() && !inner.exists());
        assert_eq!(env.run("replica", &["auth", "save", &id]).0, 0);
        assert_eq!(pull().0, 0);
        assert!(inner.exists() && fs::read_to_string(caller).unwrap() != id);
    }

    #[test]
    fn access_only_identity_match_cannot_protect_a_renewable_login() {
        let env = Env::new();
        let id = std::process::id().to_string();
        let identity = authority_login()["id_token_email"]
            .as_str()
            .unwrap()
            .to_owned();
        script(
            &env.dir.path().join("bin/agy"),
            "#!/bin/sh\nprintf 'Signed in as %s (synthetic).\\n' \"$TEST_IDENTITY\"\n",
        );
        let run = |args: &[&str]| env.run_env("replica", args, &[("TEST_IDENTITY", &identity)]);
        let original = env.token("replica");
        let inner = original.with_file_name("antigravity-oauth-token-unified-session");
        fs::write(&inner, []).unwrap();
        fs::write(&original, &id).unwrap();
        assert_eq!(run(&["auth", "save", &id]).0, 0);
        env.login("replica", &authority_login());
        let before = fs::read(&original).unwrap();
        let switch = || run(&["auth", "use", &id, "--format", "json"]);
        assert_refused(switch());
        assert!(fs::read(&original).unwrap() == before && inner.exists());
        assert_eq!(run(&["auth", "save", &id, "--yes"]).0, 0);
        let mut renewed = authority_login();
        renewed["token"]["expiry"] = json!("2099-01-02T00:00:00Z");
        env.login("replica", &renewed);
        assert_eq!(switch().0, 0);
        assert!(!inner.exists());
    }
}

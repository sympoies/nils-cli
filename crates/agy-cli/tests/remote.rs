//! `auth remote export|pull` and the file-store switch, with fixture tokens in
//! temp HOMEs and a fake `ssh` that runs the remote command locally as the
//! authority. No real account or token is touched.
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};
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
        // Drops the host and runs the remote command as the authority.
        script(
            &p.join("bin/ssh"),
            "#!/bin/sh\nshift\nHOME=\"$AUTHORITY_HOME\" exec \"$@\"\n",
        );
        script(
            &p.join("bin/agy"),
            "#!/bin/sh\nprintf '%s' \"$AGY_CLI_FORCE_FILE_TOKEN_STORAGE\" > \"$HOME/storage-env\"\ncase \"$1\" in --version) echo 1.5.30 ;; usage) [ -f \"$HOME/refreshed\" ] && cp \"$HOME/refreshed\" \"$HOME/.gemini/antigravity-cli/antigravity-oauth-token\"; echo '{}' ;; esac\n",
        );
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
        let p = self.dir.path();
        let out = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", p.join("bin").display()))
            .env("HOME", p.join(home))
            .env("AUTHORITY_HOME", p.join("authority"))
            .env("AGY_CLI_BIN", p.join("bin/agy"))
            .args(args)
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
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

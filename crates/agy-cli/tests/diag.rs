//! `diag rate-limits --all` against a fake `agy` that reports the token it was
//! started with. Every token, email and path here is synthetic.
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
use tempfile::TempDir;

const USAGE: &str = r#"{"windows":[{"label":"5h","window_minutes":300,"used_percent":10,"remaining_percent":90,"reset_at":"2026-12-03T05:00:00Z"},{"label":"Weekly","window_minutes":10080,"used_percent":20,"remaining_percent":80,"reset_at":"2026-12-03T00:00:00Z"}]}"#;
const TOKEN_A: &str = "synthetic-token-alpha";
const TOKEN_B: &str = "synthetic-token-bravo";
const TOKEN_C: &str = "synthetic-token-charlie";

struct Env {
    dir: TempDir,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let agy = bin.join("agy");
        fs::write(
            &agy,
            r##"#!/bin/sh
case "$1" in
  --version) echo 1.5.30 ;;
  login) echo "Signed in as ${FAKE_EMAIL:-a@example.invalid} (Google OAuth)." ;;
  usage)
    token=$(cat "$HOME/.gemini/antigravity-cli/antigravity-oauth-token" 2>/dev/null)
    printf '%s %s\n' "$HOME" "$token" >> "$FAKE_LOG"
    sleep "${FAKE_DELAY:-0}"
    case "$token" in
      ""|*fail*) echo "Please sign in" >&2; exit 1 ;;
    esac
    printf '%s\n' "$FAKE_USAGE" ;;
esac
"##,
        )
        .unwrap();
        fs::set_permissions(&agy, fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir_all(dir.path().join("home/.gemini/antigravity-cli")).unwrap();
        Self { dir }
    }

    fn home(&self) -> std::path::PathBuf {
        self.dir.path().join("home")
    }

    fn token(&self) -> std::path::PathBuf {
        self.home()
            .join(".gemini/antigravity-cli/antigravity-oauth-token")
    }

    fn secrets(&self) -> std::path::PathBuf {
        self.dir.path().join("secrets")
    }

    fn log(&self) -> String {
        fs::read_to_string(self.dir.path().join("agy.log")).unwrap_or_default()
    }

    fn cmd(&self, email: &str) -> Command {
        let p = self.dir.path();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_agy-cli"));
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.home())
            .env("TZ", "UTC")
            .env("AGY_CLI_BIN", p.join("bin/agy"))
            .env("AGY_SECRET_DIR", self.secrets())
            .env("ZSH_CACHE_DIR", p.join("cache"))
            .env("FAKE_LOG", p.join("agy.log"))
            .env("FAKE_EMAIL", email)
            .env("FAKE_USAGE", USAGE);
        cmd
    }

    /// Save `token` as the profile `name`, reported by agy as `email`.
    fn save(&self, name: &str, token: &str, email: &str) {
        fs::write(self.token(), token).unwrap();
        let out = self
            .cmd(email)
            .args(["auth", "save", name])
            .output()
            .unwrap();
        assert!(out.status.success(), "save {name}");
    }

    fn diag(&self, email: &str) -> (i32, Value, String, String) {
        self.diag_after("0", email)
    }

    /// `diag` with an agy that answers a usage read after `delay` seconds.
    fn diag_after(&self, delay: &str, email: &str) -> (i32, Value, String, String) {
        let out = self
            .cmd(email)
            .env("FAKE_DELAY", delay)
            .args(["diag", "rate-limits", "--all", "--format", "json"])
            .output()
            .unwrap();
        let stdout = String::from_utf8(out.stdout).unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        (
            out.status.code().unwrap(),
            serde_json::from_str(&stdout).unwrap(),
            stdout,
            stderr,
        )
    }
}

fn names(value: &Value) -> Vec<&str> {
    value["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["name"].as_str().unwrap())
        .collect()
}

fn two_profiles(env: &Env) {
    env.save("alpha", TOKEN_A, "a@example.invalid");
    env.save("bravo", TOKEN_B, "b@example.invalid");
}

#[test]
fn reads_every_profile_and_marks_the_current_one() {
    let env = Env::new();
    two_profiles(&env);
    fs::write(env.token(), TOKEN_A).unwrap();
    let (code, value, _, _) = env.diag("a@example.invalid");
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["schema_version"], "agy-cli.diag.rate-limits.v1");
    assert_eq!(value["command"], "diag rate-limits");
    assert_eq!(value["mode"], "all");
    assert_eq!(value["ok"], true);
    assert_eq!(names(&value), ["alpha", "bravo"]);
    let results = value["results"].as_array().unwrap();
    assert_eq!(results[0]["current"], true);
    assert!(results[1].get("current").is_none());
    assert!(results.iter().all(|r| r["ok"] == true));
    assert_eq!(results[1]["windows"][0]["label"], "5h");
    // Both tokens were read; the other profile's login came from a different HOME.
    let log = env.log();
    let real_home = env.home().display().to_string();
    assert!(log.contains(&format!("{real_home} {TOKEN_A}")), "{log}");
    assert!(log.contains(TOKEN_B), "{log}");
    assert!(!log.contains(&format!("{real_home} {TOKEN_B}")), "{log}");
}

#[test]
fn an_unmatched_live_login_adds_an_active_result() {
    let env = Env::new();
    two_profiles(&env);
    fs::write(env.token(), TOKEN_C).unwrap();
    let (code, value, _, _) = env.diag("c@example.invalid");
    assert_eq!(code, 0, "{value}");
    assert_eq!(names(&value), ["alpha", "bravo", "active"]);
    assert!(
        value["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|result| result.get("current").is_none())
    );
    assert_eq!(value["results"][2]["target_file"], "");

    // A profile that already uses the name moves the live login to `active-login`.
    env.save("active", TOKEN_B, "d@example.invalid");
    fs::write(env.token(), TOKEN_C).unwrap();
    let (_, value, _, _) = env.diag("c@example.invalid");
    assert_eq!(names(&value), ["active", "alpha", "bravo", "active-login"]);
}

#[test]
fn without_profiles_only_the_live_login_is_reported() {
    let env = Env::new();
    fs::write(env.token(), TOKEN_A).unwrap();
    let (code, value, _, _) = env.diag("a@example.invalid");
    assert_eq!((code, names(&value)), (0, vec!["active"]));
    assert_eq!(value["results"][0]["ok"], true);

    fs::remove_file(env.token()).unwrap();
    let (code, value, _, _) = env.diag("a@example.invalid");
    assert_eq!((code, names(&value)), (1, vec!["active"]));
    assert_eq!(value["results"][0]["error"]["code"], "logged-out");
    assert_eq!(value["results"][0]["reason_code"], "auth_required");
}

#[test]
fn one_failing_profile_does_not_hide_the_other() {
    let env = Env::new();
    env.save("alpha", TOKEN_A, "a@example.invalid");
    env.save("bravo", "synthetic-token-fail", "b@example.invalid");
    fs::write(env.token(), TOKEN_A).unwrap();
    let (code, value, _, _) = env.diag("a@example.invalid");
    assert_eq!(code, 1);
    assert_eq!(value["ok"], false);
    assert_eq!(value["results"][0]["ok"], true);
    assert_eq!(value["results"][1]["ok"], false);
    assert_eq!(value["results"][1]["error"]["code"], "logged-out");
    assert_eq!(value["results"][1]["windows"], Value::Null);
}

#[test]
fn a_slow_provider_is_read_for_every_profile() {
    let env = Env::new();
    two_profiles(&env);
    fs::write(env.token(), TOKEN_A).unwrap();
    let (code, value, _, _) = env.diag_after("5", "a@example.invalid");
    assert_eq!((code, &value["ok"]), (0, &Value::Bool(true)), "{value}");
    assert_eq!(names(&value), ["alpha", "bravo"]);
}

/// More profiles than parallel reads: the reads that wait share the same limit.
#[test]
fn a_silent_provider_ends_within_the_limit_of_the_caller() {
    let env = Env::new();
    for n in 0..18 {
        env.save(
            &format!("profile-{n:02}"),
            &format!("synthetic-token-{n}"),
            &format!("p{n}@example.invalid"),
        );
    }
    let started = std::time::Instant::now();
    let (code, value, _, _) = env.diag_after("60", "p17@example.invalid");
    // agent-session stops waiting for this command after 30 seconds.
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    assert_eq!(code, 1);
    let results = value["results"].as_array().unwrap();
    assert_eq!(results.len(), 18);
    for result in results {
        assert_eq!(result["error"]["code"], "upstream-timeout", "{result}");
        assert_eq!(result["reason_code"], "timeout");
    }
}

#[test]
fn leaks_nothing_and_leaves_no_copies() {
    let env = Env::new();
    two_profiles(&env);
    fs::write(env.token(), TOKEN_C).unwrap();
    let snapshot = |env: &Env| -> Vec<(String, Vec<u8>)> {
        let mut files = vec![("live".to_string(), fs::read(env.token()).unwrap())];
        for entry in fs::read_dir(env.secrets()).unwrap() {
            let entry = entry.unwrap();
            files.push((
                entry.file_name().into_string().unwrap(),
                fs::read(entry.path()).unwrap(),
            ));
        }
        files.sort();
        files
    };
    let before = snapshot(&env);
    let (_, value, stdout, stderr) = env.diag("c@example.invalid");
    for text in [&stdout, &stderr] {
        assert!(!text.contains("synthetic-token"), "{text}");
        assert!(!text.contains('@'), "{text}");
        assert!(!text.contains("raw_usage"), "{text}");
        for path in [env.dir.path(), Path::new("/secrets"), Path::new("/home")] {
            assert!(!text.contains(&path.display().to_string()), "{text}");
        }
    }
    for result in value["results"].as_array().unwrap() {
        let target = result["target_file"].as_str().unwrap();
        assert!(!target.contains('/'), "{target}");
    }
    assert_eq!(snapshot(&env), before);
    assert!(fs::read_dir(env.secrets()).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".usage-")
    }));
}

#[test]
fn unified_usage_copy_follows_the_saved_marker_and_is_removed() {
    let env = Env::new();
    let file = env.token();
    let marker = file.with_file_name("antigravity-oauth-token-unified-session");
    let parent = file
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("antigravity-unified-session");
    fs::write(&parent, []).unwrap();
    fs::write(&marker, []).unwrap();
    fs::write(
        file.with_file_name("antigravity-oauth-token-unified"),
        std::process::id().to_string(),
    )
    .unwrap();
    assert!(
        env.cmd("")
            .args(["auth", "save", "two"])
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::remove_file(marker).unwrap();
    fs::remove_file(parent).unwrap();
    fs::write(file, std::process::id().to_string()).unwrap();
    fs::write(
        env.dir.path().join("bin/agy"),
        r#"#!/bin/sh
case "$1" in
  usage)
    file="$HOME/.gemini/antigravity-cli/antigravity-oauth-token"
    if [ -e "$file-unified-session" ]; then
      [ -s "$file-unified" ] || exit 1
      printf '%s' "$HOME" > "$FAKE_LOG"
    else
      [ -s "$file" ] || exit 1
    fi
    echo "$FAKE_USAGE";;
esac
"#,
    )
    .unwrap();
    let (_, value, _, _) = env.diag("");
    assert!(value["results"][0]["ok"] == true);
    let copy = env.log();
    assert!(!copy.is_empty() && !Path::new(&copy).exists());
}

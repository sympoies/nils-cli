use nils_test_support::bin;
use nils_test_support::cmd::{self, CmdOptions, CmdOutput};
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

fn codex_cli_bin() -> PathBuf {
    bin::resolve("codex-cli")
}

fn run_with(args: &[&str], envs: &[(&str, &Path)], vars: &[(&str, &str)]) -> CmdOutput {
    let mut options = CmdOptions::default();
    for (key, path) in envs {
        options = options.with_env(key, path.to_string_lossy().as_ref());
    }
    for (key, value) in vars {
        options = options.with_env(key, value);
    }
    let bin = codex_cli_bin();
    cmd::run_with(&bin, args, &options)
}

fn stdout(output: &CmdOutput) -> String {
    output.stdout_text()
}

fn stderr(output: &CmdOutput) -> String {
    output.stderr_text()
}

#[test]
fn auth_remove_requires_file_name() {
    let output = run_with(&["auth", "remove"], &[], &[]);
    assert_eq!(output.code, 64);
    assert!(stderr(&output).contains("required arguments were not provided"));
    assert!(stderr(&output).contains("<secret>"));

    let extra = run_with(&["auth", "remove", "one", "two"], &[], &[]);
    assert_eq!(extra.code, 64);
    assert!(stderr(&extra).contains("unexpected argument 'two'"));
}

#[test]
fn auth_remove_rejects_path_traversal() {
    let output = run_with(&["auth", "remove", "../bad.json"], &[], &[]);
    assert_eq!(output.code, 64);
    assert!(stderr(&output).contains("invalid secret file name"));
}

#[test]
fn auth_remove_errors_when_secret_dir_missing() {
    let output = run_with(
        &["auth", "remove", "alpha.json"],
        &[],
        &[("CODEX_SECRET_DIR", "")],
    );
    assert_eq!(output.code, 1);
    assert!(stderr(&output).contains("CODEX_SECRET_DIR is not configured"));
    assert!(stderr(&output).contains("export CODEX_SECRET_DIR=\"$HOME/.config/codex_secrets\""));
}

#[test]
fn auth_remove_keeps_env_only_contract_even_if_home_secret_dir_exists() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    let fallback_secret_dir = home.join(".config").join("codex_secrets");
    let target = fallback_secret_dir.join("alpha.json");
    fs::create_dir_all(&fallback_secret_dir).expect("fallback secret dir");
    fs::write(&target, r#"{"tokens":{"access_token":"tok"}}"#).expect("target");

    let output = run_with(
        &["auth", "remove", "--yes", "alpha.json"],
        &[("HOME", &home)],
        &[("CODEX_SECRET_DIR", "")],
    );

    assert_eq!(output.code, 1);
    assert!(stderr(&output).contains("CODEX_SECRET_DIR is not configured"));
    assert!(stderr(&output).contains("mkdir -p \"$CODEX_SECRET_DIR\" && chmod 700"));
    assert!(
        target.exists(),
        "remove must not use HOME fallback when CODEX_SECRET_DIR is empty"
    );
}

#[test]
fn auth_remove_errors_when_target_missing() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir_all(&secrets).expect("secrets");

    let output = run_with(
        &["auth", "remove", "alpha.json"],
        &[("CODEX_SECRET_DIR", &secrets)],
        &[],
    );
    assert_eq!(output.code, 1);
    assert!(stderr(&output).contains("secret file not found"));
}

#[test]
fn auth_remove_requires_yes_in_non_tty_mode() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    let target = secrets.join("alpha.json");
    fs::create_dir_all(&secrets).expect("secrets");
    fs::write(&target, r#"{"tokens":{"access_token":"tok"}}"#).expect("target");

    let output = run_with(
        &["auth", "remove", "alpha.json"],
        &[("CODEX_SECRET_DIR", &secrets)],
        &[],
    );
    assert_eq!(output.code, 64);
    assert!(stderr(&output).contains("rerun with --yes"));
    assert!(target.exists(), "target should still exist");
}

#[test]
fn auth_remove_yes_deletes_file_and_timestamp() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    let cache = dir.path().join("cache");
    let target = secrets.join("alpha.json");
    let timestamp = cache.join("alpha.json.timestamp");
    fs::create_dir_all(&secrets).expect("secrets");
    fs::create_dir_all(&cache).expect("cache");
    fs::write(&target, r#"{"tokens":{"access_token":"tok"}}"#).expect("target");
    fs::write(&timestamp, "2025-01-20T00:00:00Z").expect("timestamp");

    let output = run_with(
        &["auth", "remove", "--yes", "alpha.json"],
        &[
            ("CODEX_SECRET_DIR", &secrets),
            ("CODEX_SECRET_CACHE_DIR", &cache),
        ],
        &[],
    );
    assert_eq!(output.code, 0);
    assert!(stdout(&output).contains("codex: removed"));
    assert!(!target.exists(), "target should be removed");
    assert!(!timestamp.exists(), "timestamp should be removed");
}

#[test]
fn auth_remove_appends_json_suffix_when_missing() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir_all(&secrets).expect("secrets");
    let target = secrets.join("alpha.json");
    fs::write(&target, r#"{"tokens":{"access_token":"tok"}}"#).expect("target");

    let output = run_with(
        &["auth", "remove", "--yes", "alpha"],
        &[("CODEX_SECRET_DIR", &secrets)],
        &[],
    );
    assert_eq!(output.code, 0);
    assert!(!target.exists(), "alpha.json should be removed");
}

#[test]
fn auth_remove_yes_does_not_create_missing_cache_dir() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    let cache = dir.path().join("cache");
    let target = secrets.join("alpha.json");
    fs::create_dir_all(&secrets).expect("secrets");
    fs::write(&target, r#"{"tokens":{"access_token":"tok"}}"#).expect("target");
    assert!(!cache.exists(), "cache should start missing");

    let output = run_with(
        &["auth", "remove", "--yes", "alpha.json"],
        &[
            ("CODEX_SECRET_DIR", &secrets),
            ("CODEX_SECRET_CACHE_DIR", &cache),
        ],
        &[],
    );
    assert_eq!(output.code, 0);
    assert!(!target.exists(), "target should be removed");
    assert!(
        !cache.exists(),
        "cache directory should stay absent when timestamp file is missing"
    );
}

#[test]
fn auth_remove_json_requires_confirmation() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    let target = secrets.join("alpha.json");
    fs::create_dir_all(&secrets).expect("secrets");
    fs::write(&target, r#"{"tokens":{"access_token":"tok"}}"#).expect("target");

    let output = run_with(
        &["auth", "remove", "--json", "alpha.json"],
        &[("CODEX_SECRET_DIR", &secrets)],
        &[],
    );
    assert_eq!(output.code, 64);
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["error"]["code"], "usage-error");
}

const REFRESH: &str = "synthetic-refresh-marker";
const ID_TOKEN: &str = "header.eyJzdWIiOiJ1c2VyIn0.signature";
const CURRENT: &str = "2026-01-02T00:00:00Z";

fn login(last_refresh: &str) -> Value {
    serde_json::json!({
        "tokens": {"account_id": "account", "id_token": ID_TOKEN, "refresh_token": REFRESH},
        "last_refresh": last_refresh
    })
}

fn check_remove(target: Value, sibling: Option<Value>, flags: &[&str], refused: bool) {
    check_with(target, flags, refused, |secrets, _| {
        if let Some(other) = sibling {
            fs::write(secrets.join("other.json"), other.to_string()).expect("other");
        }
    });
}

fn check_with(target: Value, flags: &[&str], refused: bool, setup: impl FnOnce(&Path, &Path)) {
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = dir.path().join("secrets");
    let home = dir.path().join("home");
    fs::create_dir(&secrets).expect("secrets");
    fs::create_dir(&home).expect("home");
    let path = secrets.join("target.json");
    fs::write(&path, target.to_string()).expect("target");
    let active = home.join("auth.json");
    setup(&secrets, &active);

    let mut args = vec!["auth", "remove", "--format", "json", "target"];
    args.extend_from_slice(flags);
    let output = run_with(
        &args,
        &[
            ("HOME", dir.path()),
            ("CODEX_HOME", &home),
            ("CODEX_AUTH_FILE", &active),
            ("CODEX_SECRET_DIR", &secrets),
            ("CODEX_SECRET_CACHE_DIR", &dir.path().join("cache")),
        ],
        &[],
    );
    for marker in [REFRESH, ID_TOKEN] {
        assert!(!stdout(&output).contains(marker));
        assert!(!stderr(&output).contains(marker));
    }
    if refused {
        assert!(path.exists(), "protected login was deleted");
        assert_eq!(output.code, 1);
        let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
        assert!(payload["ok"] == false);
        assert!(payload["error"]["code"] == "sole-refresh-token-refused");
        assert!(payload["error"]["details"]["removed"] == false);
    } else {
        assert_eq!(output.code, 0);
        assert!(!path.exists());
    }
}

#[test]
fn auth_remove_refuses_sole_refresh_token() {
    check_remove(login(CURRENT), None, &["--yes"], true);
}

#[test]
fn auth_remove_force_allows_sole_refresh_token() {
    check_remove(login(CURRENT), None, &["--yes", "--force"], false);
}

#[test]
fn auth_remove_allows_current_copy() {
    check_remove(login(CURRENT), Some(login(CURRENT)), &["--yes"], false);
}

#[test]
fn auth_remove_refuses_older_copy() {
    let older = login("2026-01-01T23:59:59Z");
    check_remove(login(CURRENT), Some(older), &["--yes"], true);
}

#[test]
fn auth_remove_allows_access_only_placeholder() {
    let mut target = login(CURRENT);
    target["tokens"]["refresh_token"] =
        codex_cli::runtime::auth::ACCESS_ONLY_REFRESH_TOKEN_PLACEHOLDER.into();
    check_remove(target, None, &["--yes"], false);
}

#[test]
fn auth_remove_refuses_unknown_identity() {
    let mut target = login(CURRENT);
    target["tokens"]["id_token"] = Value::Null;
    check_remove(target, None, &["--yes"], true);
}

#[test]
fn auth_remove_checks_before_confirmation() {
    check_remove(login(CURRENT), None, &[], true);
}

#[test]
fn auth_remove_requires_same_account_and_real_token() {
    let mut other = login(CURRENT);
    other["tokens"]["account_id"] = "other".into();
    check_remove(login(CURRENT), Some(other), &["--yes"], true);
    let mut other = login(CURRENT);
    other["tokens"]["refresh_token"] = Value::Null;
    check_remove(login(CURRENT), Some(other), &["--yes"], true);
}

#[test]
fn auth_remove_allows_active_copy_with_unknown_order() {
    check_with(login(CURRENT), &["--yes"], false, |_, active| {
        fs::write(active, login("unknown").to_string()).expect("active");
    });
}

#[test]
fn auth_remove_does_not_count_active_alias() {
    check_with(login(CURRENT), &["--yes"], true, |secrets, active| {
        std::os::unix::fs::symlink(secrets.join("target.json"), active).expect("alias");
    });
}

#[test]
fn auth_remove_refuses_malformed_sibling_even_with_a_good_copy() {
    check_with(login(CURRENT), &["--yes"], true, |secrets, _| {
        fs::write(secrets.join("good.json"), login(CURRENT).to_string()).expect("copy");
        fs::write(secrets.join("bad.json"), "{").expect("malformed");
    });
}

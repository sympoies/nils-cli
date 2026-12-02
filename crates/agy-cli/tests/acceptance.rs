//! Synthetic provider responses; no real account or home is used.
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, process::Command};
use tempfile::TempDir;

fn setup() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("agy");
    fs::write(&fake, r##"#!/bin/sh
case "$1" in
  --version) echo 1.5.22 ;;
  models) if [ "$FAKE_LOGOUT" = 1 ]; then echo "Error: Please sign in to view models." >&2; exit 1; fi; printf '%s\n' "$FAKE_MODELS" ;;
  usage) if [ "$FAKE_LOGOUT" = 1 ]; then echo 'Error: Please sign in to view usage. Launch the CLI without arguments to sign in.' >&2; exit 1; fi; printf '%s\n' "$FAKE_USAGE" ;;
esac
"##).unwrap();
    fs::set_permissions(fake, fs::Permissions::from_mode(0o755)).unwrap();
    dir
}
fn run(dir: &TempDir, args: &[&str], usage: &str, logout: bool) -> (i32, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
        .env_clear()
        .env("HOME", dir.path())
        .env("AGY_CLI_BIN", dir.path().join("agy"))
        .env("FAKE_USAGE", usage)
        .env("FAKE_LOGOUT", if logout { "1" } else { "0" })
        .env("FAKE_MODELS", "example-model\tExample Model\nOther line")
        .args(args)
        .args(["--format", "json"])
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        serde_json::from_slice(&out.stdout).unwrap(),
    )
}
#[test]
fn auth_states_and_missing_binary() {
    let dir = setup();
    let (_, value) = run(
        &dir,
        &["auth", "status"],
        r#"{"email":"test@example.invalid"}"#,
        false,
    );
    assert_eq!(value["data"]["logged_in"], true);
    assert_eq!(value["data"]["version"], "1.5.22");
    assert_eq!(value["data"]["email"], "test@example.invalid");
    let (_, value) = run(&dir, &["auth", "status"], "{}", true);
    assert_eq!(value["data"]["logged_in"], false);
    fs::remove_file(dir.path().join("agy")).unwrap();
    let (_, value) = run(&dir, &["auth", "status"], "{}", false);
    assert_eq!(value["data"]["installed"], false);
}
#[test]
fn models_and_usage_keep_unknowns_and_normalize_known_fields() {
    let dir = setup();
    let (_, value) = run(&dir, &["models"], "{}", false);
    assert_eq!(value["data"]["models"][0]["id"], "example-model");
    assert_eq!(value["data"]["unparsed_lines"][0], "Other line");
    let (_, value) = run(
        &dir,
        &["usage"],
        r#"{"windows":[{"label":"Weekly","used_percent":20,"remaining_percent":80,"reset_at":"2026-12-03T00:00:00Z"}],"other":42,"access_token":"synthetic-secret"}"#,
        false,
    );
    assert_eq!(value["data"]["windows"][0]["remaining_percent"], 80);
    assert_eq!(value["data"]["raw_usage"]["other"], 42);
    assert_eq!(value["data"]["raw_usage"]["access_token"], "[REDACTED]");
    let (_, value) = run(&dir, &["usage"], "{}", false);
    assert!(value["data"]["summary"]["weekly_remaining"].is_null());
}
#[test]
fn errors_are_structured() {
    let dir = setup();
    let (code, value) = run(&dir, &["usage"], "bad", false);
    assert_eq!(code, 65);
    assert_eq!(value["error"]["code"], "invalid-output");
    let (code, value) = run(&dir, &["models"], "{}", true);
    assert_eq!(code, 1);
    assert_eq!(value["error"]["code"], "logged-out");
    let (code, value) = run(&dir, &["usage"], "{}", true);
    assert_eq!(code, 1);
    assert_eq!(value["error"]["code"], "logged-out");
}
#[test]
fn token_file_is_never_opened() {
    let dir = setup();
    // A FIFO blocks a reader until a writer connects. The child has no writer.
    let fifo = dir.path().join("token");
    assert!(
        Command::new("/usr/bin/mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let (_, value) = run(&dir, &["auth", "status"], "{}", false);
    assert_eq!(value["data"]["logged_in"], true);
}

#[test]
fn bash_completion_offers_nested_format_flag() {
    let dir = setup();
    let output = Command::new("/bin/bash")
        .env_clear()
        .env("HOME", dir.path())
        .env("AGY_WRAPPER", env!("CARGO_BIN_EXE_agy-cli"))
        .args([
            "-c",
            r#"eval "$("$AGY_WRAPPER" completion bash)"; COMP_WORDS=(agy-cli auth status --f); COMP_CWORD=3; _agy__cli agy-cli --f status; printf '%s\n' "${COMPREPLY[@]}""#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .any(|line| line == "--format")
    );
}

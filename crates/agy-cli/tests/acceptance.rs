//! Synthetic provider responses; no real account or home is used.
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, process::Command};
use tempfile::TempDir;

fn setup() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("agy");
    fs::write(&fake, r##"#!/bin/sh
case "$FAKE_MODE" in
  hang) /bin/sleep 60 ; exit 0 ;;
  slow) [ "$1" != usage ] || /bin/sleep 5 ;;
  fail) exit 7 ;;
  large) /usr/bin/head -c 70000 /dev/zero ; exit 0 ;;
esac
case "$1" in
  --version) printf '%s\n' "${FAKE_VERSION:-1.5.22}" ;;
  models) if [ "$FAKE_LOGOUT" = 1 ]; then echo "Error: Please sign in to view models." >&2; exit 1; fi; printf '%s\n' "$FAKE_MODELS" ;;
  login) if [ "$FAKE_LOGOUT" = 1 ]; then echo 'Please sign in' >&2; exit 1; fi; echo 'W1214 05:39:23.550393       1 composite_token_storage.go:699] Failed to load stored token from keyring, falling back to file: The name org.freedesktop.secrets was not provided by any .service files' >&2; [ "$FAKE_NOSTATUS" = 1 ] || echo "Signed in as ${FAKE_EMAIL:-test@example.invalid} (Google OAuth)." ;;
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
    let (code, value) = run(&dir, &["auth", "status"], "{}", false);
    assert_eq!(code, 0);
    assert_eq!(value["data"]["login_state"], "logged-in");
    assert_eq!(value["data"]["provider"], "Google OAuth");
    assert_eq!(value["data"]["logged_in"], true);
    assert_eq!(value["data"]["version"], "1.5.22");
    assert_eq!(value["data"]["email"], "test@example.invalid");
    let (_, value) = run(&dir, &["auth", "status"], "{}", true);
    assert_eq!(value["data"]["logged_in"], false);
    assert_eq!(value["data"]["login_state"], "logged-out");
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
    assert_eq!(value["data"]["summary"]["weekly_remaining"], 80);
}

#[test]
fn usage_parses_grouped_response() {
    let dir = setup();
    let response = concat!(
        "Gemini Models\tWeekly Limit Remaining\t100%\t2030-01-01T00:00:00Z\n",
        "Gemini Models\tFive Hour Limit Remaining\t100%\t\n",
        "Claude and GPT models\tWeekly Limit Remaining\t64%\t\n",
        "Claude and GPT models\tFive Hour Limit Remaining\t37%\t2030-01-01T05:00:00Z\n",
    );
    let input = serde_json::json!({"response": response});
    let (code, value) = run(&dir, &["usage"], &input.to_string(), false);
    assert_eq!(code, 0);
    let data = &value["data"];
    assert_eq!(data["status"], "ok");
    assert_eq!(data["summary"]["weekly_remaining"], 100);
    assert_eq!(data["summary"]["weekly_reset_epoch"], 1_893_456_000);
    assert_eq!(data["summary"]["non_weekly_label"], "5h");
    assert_eq!(data["summary"]["non_weekly_remaining"], 100);
    assert!(data["summary"]["non_weekly_reset_epoch"].is_null());
    assert_eq!(data["unknown_windows"], 0);
    let windows = data["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 4);
    for (window, (model, label, remaining, reset)) in windows.iter().zip([
        ("Gemini Models", "Weekly", 100, Some(1_893_456_000)),
        ("Gemini Models", "5h", 100, None),
        ("Claude and GPT models", "Weekly", 64, None),
        ("Claude and GPT models", "5h", 37, Some(1_893_474_000)),
    ]) {
        assert_eq!(window["model"], model);
        assert_eq!(window["label"], label);
        assert_eq!(window["remaining_percent"], remaining);
        assert_eq!(window["used_percent"], 100 - remaining);
        assert_eq!(window["reset_at_epoch"], serde_json::json!(reset));
    }
}

#[test]
fn disabled_five_hour_usage_needs_an_empty_week_before_rounding() {
    let dir = setup();
    for (weekly, unknown) in [("0%", 0), ("0.2%", 1)] {
        let response = format!(
            "A\tFive Hour Limit Remaining\tdisabled\t\nA\tWeekly Limit Remaining\t{weekly}\t"
        );
        let input = serde_json::json!({"response": response});
        let (code, value) = run(&dir, &["usage"], &input.to_string(), false);
        assert_eq!(code, 0);
        let data = &value["data"];
        assert_eq!(data["unknown_windows"], unknown);
        // The provider reports no numeric five-hour percentage.
        assert_eq!(data["windows"].as_array().unwrap().len(), 1);
        assert_eq!(data["windows"][0]["label"], "Weekly");
    }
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
    let token_dir = dir.path().join(".gemini/antigravity-cli");
    fs::create_dir_all(&token_dir).unwrap();
    // An agy file-backed credential path is a FIFO: a read blocks until a
    // writer connects, and the deadline turns an attempted read into failure.
    for file in ["antigravity-oauth-token", "antigravity-oauth-token-unified"] {
        let fifo = token_dir.join(file);
        assert!(
            Command::new("/usr/bin/mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
    }
    for unified in [false, true] {
        if unified {
            fs::write(dir.path().join(".gemini/antigravity-unified-session"), []).unwrap();
            fs::write(
                token_dir.join("antigravity-oauth-token-unified-session"),
                [],
            )
            .unwrap();
        }
        for args in [&["auth", "status"][..], &["models"][..], &["usage"][..]] {
            let mut child = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
                .env_clear()
                .env("HOME", dir.path())
                .env("AGY_CLI_BIN", dir.path().join("agy"))
                .env(
                    "FAKE_USAGE",
                    r#"{"response":"Example\tWeekly Limit Remaining\t80%\t"}"#,
                )
                .env("FAKE_MODELS", "example\tExample")
                .args(args)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success());
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    child.kill().unwrap();
                    let _ = child.wait();
                    panic!("command blocked opening synthetic credential canary");
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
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

#[test]
fn partial_usage_windows_are_unknown_and_numeric_fields_are_preserved() {
    let dir = setup();
    let (code, value) = run(
        &dir,
        &["usage"],
        r#"{"windows":[{"label":"one","used_percent":20.5,"remaining_percent":79.5},{"label":"partial","used_percent":10}],"input_tokens":42,"token_limit":100,"apiKey":"synthetic-secret","authorization":"synthetic-secret","credential":"synthetic-secret"}"#,
        false,
    );
    assert_eq!(code, 0);
    assert_eq!(value["data"]["windows"][0]["used_percent"], 21);
    assert_eq!(value["data"]["windows"][0]["remaining_percent"], 80);
    assert!(value["warnings"].as_array().is_some_and(|w| !w.is_empty()));
    assert_eq!(value["data"]["raw_usage"]["input_tokens"], 42);
    assert_eq!(value["data"]["raw_usage"]["token_limit"], 100);
    assert_eq!(value["data"]["raw_usage"]["apiKey"], "[REDACTED]");
    assert_eq!(value["data"]["raw_usage"]["authorization"], "[REDACTED]");
    assert_eq!(value["data"]["raw_usage"]["credential"], "[REDACTED]");
}

#[test]
fn command_help_and_unknown_subcommands_follow_contract() {
    let dir = setup();
    let base = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_agy-cli"));
        c.env_clear().env("HOME", dir.path());
        c
    };
    let output = base().output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout).unwrap().contains("Usage:"));
    let output = base()
        .args(["unknown", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(64));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["error"]["code"], "unknown-subcommand");
}

#[test]
fn text_status_is_readable_and_not_json() {
    let dir = setup();
    let output = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
        .env_clear()
        .env("HOME", dir.path())
        .env("AGY_CLI_BIN", dir.path().join("agy"))
        .env("FAKE_USAGE", "{}")
        .args(["auth", "status"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Installed:"));
    assert!(!text.starts_with('{'));
}

#[test]
fn provider_output_is_bounded() {
    let dir = setup();
    let output = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
        .env_clear()
        .env("HOME", dir.path())
        .env("AGY_CLI_BIN", dir.path().join("agy"))
        .env("FAKE_MODE", "large")
        .args(["usage", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(65));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["error"]["code"], "output-too-large");
}

fn run_mode(dir: &TempDir, mode: &str, args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
        .env_clear()
        .env("HOME", dir.path())
        .env("AGY_CLI_BIN", dir.path().join("agy"))
        .env("FAKE_MODE", mode)
        .env(
            "FAKE_USAGE",
            r#"{"windows":[{"label":"5h","used_percent":10,"remaining_percent":90}]}"#,
        )
        .args(args)
        .args(["--format", "json"])
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        serde_json::from_slice(&output.stdout).unwrap(),
    )
}

#[test]
fn a_usage_read_may_take_longer_than_a_local_call() {
    let dir = setup();
    for args in [&["usage"][..], &["auth", "status"]] {
        let (code, value) = run_mode(&dir, "slow", args);
        assert_eq!((code, &value["ok"]), (0, &Value::Bool(true)), "{value}");
    }
}

#[test]
fn provider_timeout_is_bounded() {
    let dir = setup();
    // Callers of a usage read, such as agent-session, stop waiting after 30 seconds.
    for (command, limit) in [("models", 8), ("usage", 30)] {
        let started = std::time::Instant::now();
        let (code, value) = run_mode(&dir, "hang", &[command]);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(limit),
            "{command}"
        );
        assert_eq!(code, 1);
        assert_eq!(value["error"]["code"], "upstream-timeout");
    }
}

#[test]
fn model_and_usage_errors_and_text_output_are_explicit() {
    let dir = setup();
    for command in ["models", "usage"] {
        let output = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
            .env_clear()
            .env("HOME", dir.path())
            .env("AGY_CLI_BIN", dir.path().join("agy"))
            .env("FAKE_MODE", "fail")
            .args([command, "--format", "json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["error"]["code"], "provider-failed");
        let output = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
            .env_clear()
            .env("HOME", dir.path())
            .env("AGY_CLI_BIN", dir.path().join("missing"))
            .args([command, "--format", "json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(69));
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["error"]["code"], "not-installed");
    }
    let output = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
        .env_clear()
        .env("HOME", dir.path())
        .env("AGY_CLI_BIN", dir.path().join("agy"))
        .env("FAKE_MODELS", "example\tExample")
        .arg("models")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "example: Example"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
        .env_clear()
        .env("HOME", dir.path())
        .env("AGY_CLI_BIN", dir.path().join("agy"))
        .env(
            "FAKE_USAGE",
            r#"{"windows":[{"label":"Weekly","used_percent":20,"remaining_percent":80}]}"#,
        )
        .arg("usage")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("Weekly: 80% remaining")
    );
}

#[test]
fn unrecognized_usage_returns_invalid_output() {
    let dir = setup();
    for usage in [
        r#"{"response":"unknown provider format"}"#,
        r#"{"response":"Example\tWeekly Limit Remaining\t101%\t"}"#,
        r#"{}"#,
        r#"{"windows":[{"label":"bad","used_percent":-5,"remaining_percent":105}]}"#,
    ] {
        let (code, value) = run(&dir, &["usage"], usage, false);
        assert_eq!(code, 65);
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"]["code"], "invalid-output");
    }
}

#[test]
fn provider_error_object_does_not_claim_login() {
    let dir = setup();
    let (code, value) = run(
        &dir,
        &["auth", "status"],
        r#"{"error":"session expired"}"#,
        false,
    );
    assert_eq!(code, 65);
    assert_eq!(value["error"]["code"], "invalid-output");
}

#[test]
fn unrecognized_model_text_is_reported_as_unknown() {
    let dir = setup();
    let output = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
        .env_clear()
        .env("HOME", dir.path())
        .env("AGY_CLI_BIN", dir.path().join("agy"))
        .env("FAKE_MODELS", "Unrecognized provider format")
        .args(["models", "--format", "json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(value["data"]["models"].is_null());
    assert_eq!(
        value["warnings"][0],
        "The model list is unknown because the output was not recognized."
    );
    assert!(
        value["warnings"]
            .as_array()
            .is_some_and(|warnings| !warnings.is_empty())
    );
    assert_eq!(
        value["data"]["unparsed_lines"][0],
        "Unrecognized provider format"
    );
}

#[test]
fn named_credentials_are_masked_without_hiding_token_counts() {
    let dir = setup();
    let fields = [
        "token",
        "access_token",
        "refresh_token",
        "id_token",
        "bearer_token",
        "oauth_token",
        "api_key",
        "authorization",
        "cookie",
        "set_cookie",
        "credential",
        "credentials",
        "client_secret",
        "password",
        "secret",
        "session_token",
        "auth_token",
        "api_token",
        "x-api-key",
        "private_key",
        "session_id",
        "csrf_token",
        "device_token",
        "security_token",
        "github_token",
        "personal_access_token",
        "token_value",
        "access_token_value",
        "cached_token",
        "google_api_key",
        "gemini_api_key",
        "secret_key",
        "secret_access_key",
        "client_secret_key",
        "app_secret",
        "oauth_client_secret",
        "user_password",
        "bearer",
        "proxy-authorization",
        "passwd",
        "passphrase",
        "jwt",
        "session_key",
        "cookies",
        "authorization_code",
        "code_verifier",
        "device_code",
        "x-goog-api-key",
    ];
    let mut input = serde_json::Map::new();
    input.insert(
        "response".into(),
        "Example\tWeekly Limit Remaining\t80%\t".into(),
    );
    for field in fields {
        input.insert(field.into(), Value::String("synthetic-secret".into()));
    }
    input.insert("tokens".into(), serde_json::json!(["synthetic-secret"]));
    input.insert("input_tokens".into(), 42.into());
    input.insert(
        "token_usage".into(),
        serde_json::json!({"output_tokens": 17, "tokens": 9}),
    );
    let (_, value) = run(&dir, &["usage"], &Value::Object(input).to_string(), false);
    for field in fields {
        assert_eq!(value["data"]["raw_usage"][field], "[REDACTED]", "{field}");
    }
    assert_eq!(value["data"]["raw_usage"]["tokens"], "[REDACTED]");
    assert_eq!(value["data"]["raw_usage"]["input_tokens"], 42);
    assert_eq!(value["data"]["raw_usage"]["token_usage"]["tokens"], 9);
    assert_eq!(
        value["data"]["raw_usage"]["token_usage"]["output_tokens"],
        17
    );
}

#[test]
fn usage_redacts_embedded_credentials_and_preserves_ordinary_text() {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    let cases = [
        (
            "Authorization: Bearer sample.abc-123==",
            "Authorization: [REDACTED]",
        ),
        ("retry with bearer abc123", "retry with [REDACTED]"),
        ("?client_secret=sample", "?client_secret=[REDACTED]"),
        ("?id_token=sample", "?id_token=[REDACTED]"),
        ("?auth_token=sample", "?auth_token=[REDACTED]"),
        ("?secret_key=sample", "?secret_key=[REDACTED]"),
        ("X-Session-Id: sample", "X-Session-Id: [REDACTED]"),
        ("app.session_id=sample", "app.session_id=[REDACTED]"),
        ("?subscription-key=sample", "?subscription-key=[REDACTED]"),
        ("?x.key=sample", "?x.key=[REDACTED]"),
        ("db_password=sample", "db_password=[REDACTED]"),
        ("token: Bearer sample", "token: [REDACTED]"),
        ("access_token=Bearer sample", "access_token=[REDACTED]"),
        ("Authorization: Basic sample", "Authorization: [REDACTED]"),
        (
            "https://example.invalid/?token=sample&n=1",
            "https://example.invalid/?token=[REDACTED]&n=1",
        ),
        (
            "?access_token=sample&key=other",
            "?access_token=[REDACTED]&key=[REDACTED]",
        ),
        (
            "db=demo;Password='sample value';port=80",
            "db=demo;Password=[REDACTED];port=80",
        ),
        (
            "open db://user:sample@host.invalid/path",
            "open db://[REDACTED]@host.invalid/path",
        ),
        (
            "https://user@host.invalid",
            "https://[REDACTED]@host.invalid",
        ),
        (
            "https://host.invalid/@name?monkey=yes&tokens=12",
            "https://host.invalid/@name?monkey=yes&tokens=12",
        ),
        (
            "message: https://host.invalid/?id_token=Bearer sample&tokens=12",
            "message: https://host.invalid/?id_token=[REDACTED]&tokens=12",
        ),
        ("weekly token limit — 42", "weekly token limit — 42"),
    ];
    let input = json!({
        "windows": [{"label": "usage?key=sample", "used_percent": 20, "remaining_percent": 80}],
        "details": {"messages": cases.map(|(text, _)| text)}
    });
    let (code, value) = run(&setup(), &["usage"], &input.to_string(), false);
    assert_eq!(code, 0);
    let data = &value["data"];
    assert_eq!(
        data["raw_usage"]["details"]["messages"],
        json!(cases.map(|(_, expected)| expected))
    );
    assert_eq!(data["windows"][0]["label"], "usage?key=[REDACTED]");
    assert_eq!(data["summary"]["non_weekly_label"], "usage?key=[REDACTED]");
}

#[test]
fn usage_redacts_credential_collections_and_keeps_numeric_counts() {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    let mut input = json!({
        "response": "Example\tWeekly Limit Remaining\t80%\t",
        "tokens": {"first": "sample", "nested": {"second": "other"}, "total": 23},
        "counts": {"tokens": 9, "input_tokens": 3, "output_tokens": 6},
        "per_window": {"tokens": [3, 6], "input_tokens": [1, 2]},
    });
    let mut expected = input.clone();
    expected["tokens"] =
        json!({"first": "[REDACTED]", "nested": {"second": "[REDACTED]"}, "total": 23});
    for field in [
        "access_tokens",
        "refresh_tokens",
        "api_keys",
        "secrets",
        "passwords",
    ] {
        input[field] = json!(["sample", "other"]);
        expected[field] = json!("[REDACTED]");
    }
    let (code, value) = run(&setup(), &["usage"], &input.to_string(), false);
    assert_eq!(code, 0);
    assert_eq!(value["data"]["raw_usage"], expected);
}

#[test]
fn bare_auth_shows_group_help() {
    let output = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
        .arg("auth")
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Usage: agy-cli auth"));
    assert!(text.contains("status"));
}

#[test]
fn empty_override_uses_path() {
    let dir = setup();
    let output = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
        .env_clear()
        .env("PATH", dir.path())
        .env("HOME", dir.path())
        .env("AGY_CLI_BIN", "")
        .env("FAKE_USAGE", "{}")
        .args(["auth", "status", "--format", "json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["data"]["installed"], true);
}

#[test]
fn multiline_version_is_invalid() {
    let dir = setup();
    let output = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
        .env_clear()
        .env("HOME", dir.path())
        .env("AGY_CLI_BIN", dir.path().join("agy"))
        .env("FAKE_VERSION", "1.0\nextra")
        .env("FAKE_USAGE", "{}")
        .args(["auth", "status", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(65));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["error"]["code"], "invalid-output");
    assert_eq!(value["error"]["message"], "agy returned an invalid version");
}

#[test]
fn partial_model_list_warning_describes_unrecognized_lines() {
    let dir = setup();
    let (_, value) = run(&dir, &["models"], "{}", false);
    assert_eq!(value["data"]["models"][0]["id"], "example-model");
    assert_eq!(
        value["warnings"][0],
        "Some model lines were not recognized."
    );
}

#[test]
fn logged_in_without_a_signed_in_line_has_unknown_email() {
    let dir = setup();
    let out = Command::new(env!("CARGO_BIN_EXE_agy-cli"))
        .env_clear()
        .env("HOME", dir.path())
        .env("AGY_CLI_BIN", dir.path().join("agy"))
        .env("FAKE_USAGE", "{}")
        .env("FAKE_NOSTATUS", "1")
        .args(["auth", "status", "--format", "json"])
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["data"]["logged_in"], true);
    assert!(value["data"]["email"].is_null());
}

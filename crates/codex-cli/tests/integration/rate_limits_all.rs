use chrono::Utc;
use nils_test_support::bin;
use nils_test_support::cmd::{self, CmdOptions, CmdOutput};
use nils_test_support::http::{HttpResponse, LoopbackServer, TestServer};
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

fn codex_cli_bin() -> PathBuf {
    bin::resolve("codex-cli")
}

fn run(args: &[&str], envs: &[(&str, &Path)], vars: &[(&str, &str)]) -> CmdOutput {
    let mut options = CmdOptions::default();
    for (key, path) in envs {
        let value = path.to_string_lossy();
        options = options.with_env(key, value.as_ref());
    }
    for (key, value) in vars {
        options = options.with_env(key, value);
    }
    let bin = codex_cli_bin();
    cmd::run_with(&bin, args, &options)
}

fn run_with_options(args: &[&str], options: &CmdOptions) -> CmdOutput {
    let bin = codex_cli_bin();
    cmd::run_with(&bin, args, options)
}

fn stdout(output: &CmdOutput) -> String {
    output.stdout_text()
}

fn stderr(output: &CmdOutput) -> String {
    output.stderr_text()
}

fn assert_exit(output: &CmdOutput, code: i32) {
    assert_eq!(output.code, code);
}

const JWT_HEADER: &str = "eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0";
const JWT_PAYLOAD_ALPHA: &str = "eyJzdWIiOiJ1c2VyXzEyMyIsImVtYWlsIjoiYWxwaGFAZXhhbXBsZS5jb20iLCJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF91c2VyX2lkIjoidXNlcl8xMjMiLCJlbWFpbCI6ImFscGhhQGV4YW1wbGUuY29tIn19";

fn identity_auth_json(refresh_token: &str, last_refresh: &str) -> String {
    let token = format!("{JWT_HEADER}.{JWT_PAYLOAD_ALPHA}.sig");
    format!(
        r#"{{"tokens":{{"access_token":"{token}","id_token":"{token}","refresh_token":"{refresh_token}","account_id":"acct_001"}},"last_refresh":"{last_refresh}"}}"#
    )
}

fn cache_kv_path(cache_root: &Path, key: &str) -> PathBuf {
    cache_root
        .join("codex")
        .join("prompt-segment-rate-limits")
        .join(format!("{key}.kv2"))
}

#[test]
fn rate_limits_all_missing_secret_dir() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let missing = dir.path().join("missing");

    let output = run(
        &["diag", "rate-limits", "--all"],
        &[("CODEX_SECRET_DIR", &missing)],
        &[],
    );
    assert_exit(&output, 1);
    assert!(stderr(&output).contains("CODEX_SECRET_DIR not found"));
}

#[test]
fn rate_limits_all_json_missing_secret_dir_is_structured() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let missing = dir.path().join("missing");

    let output = run(
        &["diag", "rate-limits", "--all", "--format", "json"],
        &[("CODEX_SECRET_DIR", &missing)],
        &[("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false")],
    );
    assert_exit(&output, 1);
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["schema_version"], "codex-cli.diag.rate-limits.v1");
    assert_eq!(payload["command"], "diag rate-limits");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["error"]["code"], "secret-discovery-failed");
    assert!(
        payload["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("CODEX_SECRET_DIR not found")
    );
}

#[test]
fn rate_limits_all_json_classifies_past_due_billing_without_forwarding_provider_body() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir_all(&secrets).expect("secrets dir");
    fs::write(
        secrets.join("alpha.json"),
        r#"{"tokens":{"access_token":"tok","account_id":"acct_001"}}"#,
    )
    .expect("alpha");
    let server = LoopbackServer::new().expect("server");
    server.add_route(
        "GET",
        "/wham/usage",
        HttpResponse::new(
            402,
            r#"{"error":{"message":"Your subscription payment is past due. Please pay your overdue invoice."}}"#,
        ),
    );

    let output = run(
        &[
            "diag",
            "rate-limits",
            "--all",
            "--format",
            "json",
            "--no-refresh-auth",
        ],
        &[("CODEX_SECRET_DIR", &secrets)],
        &[
            ("CODEX_CHATGPT_BASE_URL", &server.url()),
            ("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false"),
        ],
    );

    assert_exit(&output, 1);
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["results"][0]["reason_code"], "billing_past_due");
    assert!(!stdout(&output).contains("overdue invoice"));
    assert!(!stdout(&output).contains("acct_001"));
}

#[test]
fn rate_limits_all_json_empty_secret_dir_is_structured() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir_all(&secrets).expect("secrets dir");

    let output = run(
        &["diag", "rate-limits", "--all", "--json"],
        &[("CODEX_SECRET_DIR", &secrets)],
        &[("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false")],
    );
    assert_exit(&output, 1);
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["schema_version"], "codex-cli.diag.rate-limits.v1");
    assert_eq!(payload["command"], "diag rate-limits");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["error"]["code"], "secret-discovery-failed");
    assert!(
        payload["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("no secrets found")
    );
}

#[test]
fn rate_limits_all_json_outputs_results() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secret_dir = dir.path().join("secrets");
    fs::create_dir_all(&secret_dir).expect("secret dir");
    fs::write(
        secret_dir.join("alpha.json"),
        r#"{"tokens":{"access_token":"tok-alpha","account_id":"acct_001"}}"#,
    )
    .expect("write alpha");
    fs::write(
        secret_dir.join("beta.json"),
        r#"{"tokens":{"access_token":"tok-beta","account_id":"acct_002"}}"#,
    )
    .expect("write beta");

    let server = LoopbackServer::new().expect("server");
    server.add_route(
        "GET",
        "/wham/usage",
        HttpResponse::new(
            200,
            r#"{
  "rate_limit": {
    "primary_window": { "limit_window_seconds": 18000, "used_percent": 6, "reset_at": 1700003600 },
    "secondary_window": { "limit_window_seconds": 604800, "used_percent": 12, "reset_at": 1700600000 }
  }
}"#,
        ),
    );

    let output = run(
        &["diag", "rate-limits", "--all", "--json"],
        &[("CODEX_SECRET_DIR", &secret_dir)],
        &[
            ("CODEX_CHATGPT_BASE_URL", &server.url()),
            ("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false"),
            ("CODEX_RATE_LIMITS_CURL_CONNECT_TIMEOUT_SECONDS", "1"),
            ("CODEX_RATE_LIMITS_CURL_MAX_TIME_SECONDS", "3"),
        ],
    );
    assert_exit(&output, 0);
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["schema_version"], "codex-cli.diag.rate-limits.v1");
    assert_eq!(payload["command"], "diag rate-limits");
    assert_eq!(payload["mode"], "all");
    assert_eq!(payload["ok"], true);
    let results = payload["results"].as_array().expect("results");
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|entry| entry["ok"] == true));
    assert!(
        results
            .iter()
            .all(|entry| entry["raw_usage"]["rate_limit"].is_object())
    );
}

#[test]
fn rate_limits_usage_only_skips_credit_request() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir_all(&secrets).expect("secret dir");
    fs::write(
        secrets.join("alpha.json"),
        r#"{"tokens":{"access_token":"fake-token"}}"#,
    )
    .expect("secret");
    fs::write(
        secrets.join("beta.json"),
        r#"{"tokens":{"access_token":"fake-token-2"}}"#,
    )
    .expect("secret");
    let server = LoopbackServer::new().expect("server");
    server.add_route(
        "GET",
        "/wham/usage",
        HttpResponse::new(
            200,
            r#"{"rate_limit":{},"rate_limit_reset_credits":{"available_count":0}}"#,
        ),
    );
    server.add_route(
        "GET",
        "/wham/rate-limit-reset-credits",
        HttpResponse::new(200, r#"{"available_count":3}"#),
    );
    let output = run(
        &[
            "diag",
            "rate-limits",
            "--all",
            "--format",
            "json",
            "--no-refresh-auth",
            "--usage-only",
        ],
        &[("CODEX_SECRET_DIR", &secrets)],
        &[("CODEX_CHATGPT_BASE_URL", &server.url())],
    );
    assert_exit(&output, 0);
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(
        payload["results"][0]["reset_credits"]["status"],
        "not_queried"
    );
    assert!(
        payload["results"][0]["reset_credits"]
            .get("available_count")
            .is_none()
    );
    assert_eq!(
        payload["results"][1]["reset_credits"]["status"],
        "not_queried"
    );
    assert_eq!(
        server
            .take_requests()
            .iter()
            .map(|request| request.path.as_str())
            .collect::<Vec<_>>(),
        vec!["/wham/usage", "/wham/usage"]
    );
    let output = run(
        &[
            "diag",
            "rate-limits",
            "--all",
            "--format",
            "json",
            "--no-refresh-auth",
        ],
        &[("CODEX_SECRET_DIR", &secrets)],
        &[("CODEX_CHATGPT_BASE_URL", &server.url())],
    );
    assert_exit(&output, 0);
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["results"][0]["reset_credits"]["available_count"], 3);
    let requests = server.take_requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/wham/usage")
            .count(),
        2
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/wham/rate-limit-reset-credits")
            .count(),
        2
    );
    for (extra, single) in [(&["alpha.json"][..], true), (&["--async"][..], false)] {
        let mut args = vec![
            "diag",
            "rate-limits",
            "--format",
            "json",
            "--no-refresh-auth",
            "--usage-only",
        ];
        args.extend_from_slice(extra);
        let output = run(
            &args,
            &[("CODEX_SECRET_DIR", &secrets)],
            &[("CODEX_CHATGPT_BASE_URL", &server.url())],
        );
        assert_exit(&output, 0);
        let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
        let result = if single {
            &payload["result"]
        } else {
            &payload["results"][0]
        };
        assert_eq!(result["reset_credits"]["status"], "not_queried");
        let requests = server.take_requests();
        assert_eq!(requests.len(), if single { 1 } else { 2 });
        assert!(requests.iter().all(|request| request.path == "/wham/usage"));
    }
    let output = run(
        &[
            "diag",
            "rate-limits",
            "--all",
            "--no-refresh-auth",
            "--usage-only",
        ],
        &[("CODEX_SECRET_DIR", &secrets)],
        &[("CODEX_CHATGPT_BASE_URL", &server.url())],
    );
    assert_exit(&output, 0);
    assert!(stdout(&output).contains("Reset credits: not queried"));
    assert_eq!(server.take_requests().len(), 2);
}

#[test]
fn rate_limits_all_exposes_reset_credits_and_aligns_the_complete_table() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir_all(&secrets).expect("secret dir");
    fs::write(
        secrets.join("alpha.json"),
        r#"{"tokens":{"access_token":"tok-alpha","account_id":"acct_001"}}"#,
    )
    .expect("secret");
    let profile = secrets.join("alpha.json");
    let original = fs::read(&profile).expect("original profile");
    let reset_at = Utc::now().timestamp().saturating_add(604_800);
    let response = serde_json::json!({
        "rate_limit": {
            "primary_window": { "limit_window_seconds": 18_000, "used_percent": 6, "reset_at": reset_at - 500_000 },
            "secondary_window": { "limit_window_seconds": 604_800, "used_percent": 12, "reset_at": reset_at }
        },
        "rate_limit_reset_credits": { "available_count": 0 }
    });
    let server = LoopbackServer::new().expect("server");
    server.add_route(
        "GET",
        "/wham/usage",
        HttpResponse::new(200, response.to_string()),
    );
    server.add_route(
        "GET",
        "/wham/rate-limit-reset-credits",
        HttpResponse::new(200, r#"{"available_count":3}"#),
    );

    let json_output = run(
        &[
            "diag",
            "rate-limits",
            "--all",
            "--format",
            "json",
            "--no-refresh-auth",
        ],
        &[("CODEX_SECRET_DIR", &secrets)],
        &[
            ("CODEX_CHATGPT_BASE_URL", &server.url()),
            ("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false"),
        ],
    );
    assert_exit(&json_output, 0);
    let payload: Value = serde_json::from_str(&stdout(&json_output)).expect("json");
    assert_eq!(payload["results"][0]["reset_credits"]["available_count"], 3);
    assert!(
        payload["results"][0]["raw_usage"]
            .get("rate_limit_reset_credits")
            .is_none()
    );
    assert!(fs::read(&profile).expect("profile after JSON poll") == original);

    let text_output = run(
        &["diag", "rate-limits", "--all", "--no-refresh-auth"],
        &[("CODEX_SECRET_DIR", &secrets)],
        &[
            ("CODEX_CHATGPT_BASE_URL", &server.url()),
            ("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false"),
            ("NO_COLOR", "1"),
        ],
    );
    assert!(fs::read(&profile).expect("profile after text poll") == original);
    assert_exit(&text_output, 0);
    let text = stdout(&text_output);
    let lines: Vec<&str> = text.lines().collect();
    let header_index = lines
        .iter()
        .position(|line| line.starts_with("Name"))
        .expect("header");
    let header = lines[header_index];
    let separator = lines[header_index + 1];
    let row = lines[header_index + 2];
    assert!(header.ends_with("Reset                 Resets"), "{header}");
    assert_eq!(separator.len(), header.len());
    assert!(separator.chars().all(|character| character == '-'));
    assert_eq!(row.len(), header.len());
    assert!(row.ends_with("     3"), "{row}");
}

#[test]
fn rate_limits_all_falls_back_to_usage_reset_credits_when_details_fail() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir_all(&secrets).expect("secret dir");
    fs::write(
        secrets.join("alpha.json"),
        r#"{"tokens":{"access_token":"tok-alpha","account_id":"acct_001"}}"#,
    )
    .expect("secret");
    let server = LoopbackServer::new().expect("server");
    server.add_route(
        "GET",
        "/wham/usage",
        HttpResponse::new(
            200,
            r#"{"rate_limit":{},"rate_limit_reset_credits":{"available_count":2}}"#,
        ),
    );
    server.add_route(
        "GET",
        "/wham/rate-limit-reset-credits",
        HttpResponse::new(503, r#"{"error":"unavailable"}"#),
    );

    let output = run(
        &[
            "diag",
            "rate-limits",
            "--all",
            "--format",
            "json",
            "--no-refresh-auth",
        ],
        &[("CODEX_SECRET_DIR", &secrets)],
        &[
            ("CODEX_CHATGPT_BASE_URL", &server.url()),
            ("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false"),
        ],
    );

    assert_exit(&output, 0);
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["results"][0]["reset_credits"]["available_count"], 2);
}

#[test]
fn rate_limits_all_omits_invalid_reset_metadata_without_losing_valid_windows() {
    for invalid in [
        serde_json::json!({"available_count": -1}),
        serde_json::json!({"available_count": 1.5}),
        serde_json::json!({"available_count": "2"}),
        serde_json::json!({}),
        Value::Null,
    ] {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let secrets = dir.path().join("secrets");
        fs::create_dir_all(&secrets).expect("secret dir");
        fs::write(
            secrets.join("alpha.json"),
            r#"{"tokens":{"access_token":"tok-alpha","account_id":"acct_001"}}"#,
        )
        .expect("secret");
        let server = LoopbackServer::new().expect("server");
        server.add_route(
            "GET",
            "/wham/usage",
            HttpResponse::new(
                200,
                serde_json::json!({
                    "rate_limit": {
                        "primary_window": { "limit_window_seconds": 18_000, "used_percent": 6, "reset_at": 2_000_000_000 },
                        "secondary_window": { "limit_window_seconds": 604_800, "used_percent": 12, "reset_at": 2_000_500_000 }
                    },
                    "rate_limit_reset_credits": invalid
                })
                .to_string(),
            ),
        );
        let output = run(
            &[
                "diag",
                "rate-limits",
                "--all",
                "--format",
                "json",
                "--no-refresh-auth",
            ],
            &[("CODEX_SECRET_DIR", &secrets)],
            &[
                ("CODEX_CHATGPT_BASE_URL", &server.url()),
                ("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false"),
            ],
        );
        assert_exit(&output, 0);
        let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
        assert!(payload["results"][0].get("reset_credits").is_none());
        assert_eq!(
            payload["results"][0]["windows"].as_array().map(Vec::len),
            Some(2)
        );
    }
}

#[test]
fn rate_limits_single_and_async_json_preserve_a_known_zero_reset_count() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir_all(&secrets).expect("secret dir");
    fs::write(
        secrets.join("alpha.json"),
        r#"{"tokens":{"access_token":"tok-alpha","account_id":"acct_001"}}"#,
    )
    .expect("secret");
    let server = LoopbackServer::new().expect("server");
    server.add_route(
        "GET",
        "/wham/usage",
        HttpResponse::new(
            200,
            r#"{
  "rate_limit": {
    "primary_window": { "limit_window_seconds": 18000, "used_percent": 6, "reset_at": 2000000000 },
    "secondary_window": { "limit_window_seconds": 604800, "used_percent": 12, "reset_at": 2000500000 }
  },
  "rate_limit_reset_credits": { "available_count": 0 }
}"#,
        ),
    );

    for args in [
        vec![
            "diag",
            "rate-limits",
            "--format",
            "json",
            "--no-refresh-auth",
            "alpha.json",
        ],
        vec![
            "diag",
            "rate-limits",
            "--async",
            "--format",
            "json",
            "--no-refresh-auth",
        ],
    ] {
        let output = run(
            &args,
            &[("CODEX_SECRET_DIR", &secrets)],
            &[
                ("CODEX_CHATGPT_BASE_URL", &server.url()),
                ("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false"),
            ],
        );
        assert_exit(&output, 0);
        let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
        let result = if payload["mode"] == "single" {
            &payload["result"]
        } else {
            &payload["results"][0]
        };
        assert_eq!(result["reset_credits"]["available_count"], 0);
    }
}

#[test]
fn rate_limits_all_json_no_window_payloads_serve_preserved_cache() {
    let responses = [
        r#"{"plan_type":"pro","rate_limit":null,"rate_limit_reset_credits":{"available_count":4}}"#,
        r#"{"plan_type":"pro","rate_limit":{"primary_window":null,"secondary_window":null},"rate_limit_reset_credits":{"available_count":4}}"#,
    ];

    for response in responses {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let secrets = dir.path().join("secrets");
        fs::create_dir_all(&secrets).expect("secret dir");
        let secret_file = secrets.join("alpha.json");
        let secret = &super::usage_cache::identified(
            r#"{"tokens":{"access_token":"tok-alpha","account_id":"acct_001"}}"#,
        );
        fs::write(&secret_file, secret).expect("write alpha");

        let cache_root = dir.path().join("cache_root");
        let kv_path = cache_kv_path(&cache_root, "alpha");
        fs::create_dir_all(kv_path.parent().expect("cache parent")).expect("cache dir");
        let fetched_at = Utc::now().timestamp().saturating_sub(300);
        let cache = super::usage_cache::bound(
            "acct_001",
            &format!(
                "fetched_at={fetched_at}\nnon_weekly_label=5h\nnon_weekly_remaining=91\nnon_weekly_reset_epoch=1700003600\nweekly_remaining=70\nweekly_reset_epoch=1700600000\n"
            ),
        );
        fs::write(&kv_path, &cache).expect("cache");

        let server = LoopbackServer::new().expect("server");
        server.add_route("GET", "/wham/usage", HttpResponse::new(200, response));

        for args in [
            vec!["diag", "rate-limits", "--all", "--format", "json"],
            vec!["diag", "rate-limits", "--async", "--format", "json"],
        ] {
            let output = run(
                &args,
                &[
                    ("CODEX_SECRET_DIR", &secrets),
                    ("ZSH_CACHE_DIR", &cache_root),
                ],
                &[
                    ("CODEX_CHATGPT_BASE_URL", &server.url()),
                    ("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false"),
                ],
            );

            assert_exit(&output, 0);
            let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
            let result = &payload["results"][0];
            assert_eq!(result["status"], "ok");
            assert_eq!(result["source"], "cache-fallback");
            assert_eq!(result["summary"]["non_weekly_remaining"], 91);
            assert_eq!(result["summary"]["weekly_remaining"], 70);
            assert_eq!(result["windows"].as_array().expect("windows").len(), 2);
            assert_eq!(result["reset_credits"]["available_count"], 4);
        }
        nils_test_support::credential::assert_credential_file_eq(
            "secret file",
            &secret_file,
            secret,
        );
        assert_eq!(fs::read_to_string(&kv_path).expect("cache"), cache);
    }
}

#[test]
fn rate_limits_all_json_no_window_payload_omits_cache_at_max_stale_age() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir_all(&secrets).expect("secret dir");
    fs::write(
        secrets.join("alpha.json"),
        super::usage_cache::identified(
            r#"{"tokens":{"access_token":"tok-alpha","account_id":"acct_001"}}"#,
        ),
    )
    .expect("write alpha");

    let cache_root = dir.path().join("cache_root");
    let kv_path = cache_kv_path(&cache_root, "alpha");
    fs::create_dir_all(kv_path.parent().expect("cache parent")).expect("cache dir");
    let fetched_at = Utc::now().timestamp().saturating_sub(600);
    fs::write(
        &kv_path,
        super::usage_cache::bound("acct_001", &format!(
            "fetched_at={fetched_at}\nnon_weekly_label=5h\nnon_weekly_remaining=91\nweekly_remaining=70\nweekly_reset_epoch=1700600000\n"
        )),
    )
    .expect("cache");

    let server = LoopbackServer::new().expect("server");
    server.add_route(
        "GET",
        "/wham/usage",
        HttpResponse::new(200, r#"{"plan_type":"pro","rate_limit":null}"#),
    );

    let output = run(
        &["diag", "rate-limits", "--all", "--format", "json"],
        &[
            ("CODEX_SECRET_DIR", &secrets),
            ("ZSH_CACHE_DIR", &cache_root),
        ],
        &[
            ("CODEX_CHATGPT_BASE_URL", &server.url()),
            ("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false"),
        ],
    );

    assert_exit(&output, 0);
    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    let result = &payload["results"][0];
    assert_eq!(result["source"], "network");
    assert_eq!(result["windows"], serde_json::json!([]));
    assert!(result["summary"].is_null());
    assert!(
        kv_path.is_file(),
        "max-stale handling must not delete cache"
    );
}

#[test]
fn rate_limits_all_json_falls_back_to_official_codex_auth_file() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    let codex_home = home.join(".codex");
    fs::create_dir_all(&codex_home).expect("codex home");
    fs::write(
        codex_home.join("auth.json"),
        r#"{"access_token":"tok-official","account_id":"acct_official"}"#,
    )
    .expect("write official auth");

    let server = LoopbackServer::new().expect("server");
    server.add_route(
        "GET",
        "/wham/usage",
        HttpResponse::new(
            200,
            r#"{
  "rate_limit": {
    "primary_window": { "limit_window_seconds": 18000, "used_percent": 6, "reset_at": 1700003600 },
    "secondary_window": { "limit_window_seconds": 604800, "used_percent": 12, "reset_at": 1700600000 }
  }
}"#,
        ),
    );

    let options = CmdOptions::new()
        .with_env("HOME", home.to_str().expect("home"))
        .with_env("CODEX_CHATGPT_BASE_URL", &server.url())
        .with_env("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false")
        .with_env("CODEX_RATE_LIMITS_CURL_CONNECT_TIMEOUT_SECONDS", "1")
        .with_env("CODEX_RATE_LIMITS_CURL_MAX_TIME_SECONDS", "3")
        .with_env_remove("CODEX_HOME")
        .with_env_remove("CODEX_SECRET_DIR")
        .with_env_remove("CODEX_AUTH_FILE");

    let output = run_with_options(
        &[
            "diag",
            "rate-limits",
            "--all",
            "--format",
            "json",
            "--no-refresh-auth",
        ],
        &options,
    );
    assert_exit(&output, 0);
    assert!(!stdout(&output).contains("tok-official"));
    assert!(!stdout(&output).contains(codex_home.to_str().expect("codex home")));

    let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(payload["schema_version"], "codex-cli.diag.rate-limits.v1");
    assert_eq!(payload["ok"], true);
    let results = payload["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(result["provider"], "codex");
    assert_eq!(result["target_file"], "auth.json");
    assert_eq!(result["ok"], true);
    assert_eq!(result["summary"]["weekly_remaining"], 88);
    assert_eq!(result["windows"][0]["label"], "5h");
    assert_eq!(result["windows"][0]["used_percent"], 6);
    assert_eq!(result["windows"][0]["remaining_percent"], 94);
    assert_eq!(result["windows"][1]["label"], "Weekly");
    assert_eq!(result["windows"][1]["used_percent"], 12);
    assert_eq!(result["windows"][1]["remaining_percent"], 88);
    assert!(
        !fs::read_to_string(codex_home.join("auth.json"))
            .expect("auth")
            .contains("codex_rate_limits")
    );

    let requests = server.take_requests();
    assert_eq!(
        requests
            .iter()
            .map(|request| request.path.as_str())
            .collect::<Vec<_>>(),
        vec!["/wham/usage", "/wham/rate-limit-reset-credits"]
    );
    for request in requests {
        assert_eq!(
            request.header_value("authorization"),
            Some("Bearer tok-official".to_string())
        );
        assert_eq!(
            request.header_value("chatgpt-account-id"),
            Some("acct_official".to_string())
        );
    }
}

#[test]
fn rate_limits_all_rejects_positional_secret_arg() {
    let output = run(&["diag", "rate-limits", "--all", "alpha.json"], &[], &[]);
    assert_exit(&output, 64);
    assert!(stderr(&output).contains("usage: codex-rate-limits"));
}

fn usage_response(reset: i64) -> HttpResponse {
    HttpResponse::new(200, serde_json::json!({
        "rate_limit": {
            "primary_window": { "limit_window_seconds": 18000, "used_percent": 6, "reset_at": reset - 2 * 86_400 },
            "secondary_window": { "limit_window_seconds": 604800, "used_percent": 12, "reset_at": reset }
        }
    }).to_string())
}

fn poll_profile(root: &Path, server: &TestServer, flags: &[&str]) -> CmdOutput {
    let mut args = vec!["diag", "rate-limits", "--usage-only"];
    args.extend_from_slice(flags);
    run(
        &args,
        &[
            ("CODEX_SECRET_DIR", &root.join("secrets")),
            ("CODEX_HOME", root),
            ("CODEX_AUTH_FILE", &root.join("auth.json")),
            ("ZSH_CACHE_DIR", &root.join("cache")),
        ],
        &[
            ("CODEX_CHATGPT_BASE_URL", &server.url()),
            ("CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED", "false"),
            ("NO_COLOR", "1"),
            ("TZ", "UTC"),
        ],
    )
}

fn assert_poll_preserves_login(flags: &[&str]) {
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir(&secrets).expect("secret dir");
    let profile = secrets.join("alpha.json");
    let login = identity_auth_json("synthetic-before", "2026-01-01T00:00:00Z");
    fs::write(&profile, &login).expect("seed profile");
    let server =
        TestServer::new(|_| usage_response(Utc::now().timestamp() + 300000)).expect("server");
    let output = poll_profile(dir.path(), &server, flags);
    assert_exit(&output, 0);
    assert_eq!(server.take_requests().len(), 1);
    assert!(cache_kv_path(&dir.path().join("cache"), "alpha").is_file());
    for stream in [stdout(&output), stderr(&output)] {
        nils_test_support::credential::assert_credential_absent(
            "poll",
            &stream,
            "synthetic-before",
        );
    }
    assert!(fs::read(profile).expect("read profile") == login.as_bytes());
}

#[test]
fn rate_limits_no_refresh_auth_preserves_login_bytes() {
    assert_poll_preserves_login(&["--all", "--format", "json", "--no-refresh-auth"]);
}

#[test]
fn rate_limits_without_refresh_preserves_login_bytes() {
    assert_poll_preserves_login(&["alpha.json"]);
}

fn assert_replaced_profile_misses_cache(no_refresh: bool) {
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir(&secrets).expect("secret dir");
    let profile = secrets.join("alpha.json");
    let original = identity_auth_json("synthetic-before", "2026-01-01T00:00:00Z");
    fs::write(&profile, &original).expect("seed profile");
    let replacement = identity_auth_json("synthetic-after", "2026-01-02T00:00:00Z")
        .replace("acct_001", "acct_002");
    let next = replacement.clone();
    let reset = Utc::now().timestamp() + 300000;
    let server = TestServer::new(move |_| {
        fs::write(&profile, &next).expect("replace during fetch");
        usage_response(reset)
    })
    .expect("server");
    let mut flags = vec!["--all", "--format", "json"];
    if no_refresh {
        flags.push("--no-refresh-auth");
    }
    let live = poll_profile(dir.path(), &server, &flags);
    assert_exit(&live, 0);
    let cache = cache_kv_path(&dir.path().join("cache"), "alpha");
    assert!(cache.is_file());
    let contents = fs::read_to_string(cache).expect("cache");
    for secret in [
        "synthetic-before",
        JWT_PAYLOAD_ALPHA,
        "acct_001",
        "user_123",
        "alpha@example.com",
    ] {
        nils_test_support::credential::assert_credential_absent("cache", &contents, secret);
    }
    let cached = poll_profile(
        dir.path(),
        &server,
        &["--all", "--async", "--format", "json", "--cached"],
    );
    assert_exit(&cached, 0);
    assert_eq!(server.take_requests().len(), 1);
    nils_test_support::credential::assert_credential_file_eq(
        "replacement",
        &secrets.join("alpha.json"),
        &replacement,
    );
    let payload: Value = serde_json::from_str(&stdout(&cached)).expect("json");
    assert_eq!(payload["ok"], true);
    let row = &payload["results"][0];
    assert!(row["summary"]["weekly_remaining"].is_null());
    assert!(!stdout(&cached).contains(&reset.to_string()));
    assert_eq!(row["error"]["code"], "cache-read-failed");

    let empty = TestServer::new(|_| HttpResponse::new(200, r#"{"rate_limit":null}"#))
        .expect("empty window server");
    let fallback = poll_profile(dir.path(), &empty, &["--async", "--format", "json"]);
    assert_exit(&fallback, 0);
    let payload: Value = serde_json::from_str(&stdout(&fallback)).expect("json");
    assert_eq!(payload["results"][0]["source"], "network");
    assert!(payload["results"][0]["summary"].is_null());
    nils_test_support::credential::assert_credential_file_eq(
        "replacement after fallback",
        &secrets.join("alpha.json"),
        &replacement,
    );

    // Rotate every token while keeping the original subject and account.
    let refreshed = identity_auth_json("synthetic-refreshed", "2026-01-03T00:00:00Z")
        .replace(".sig", ".rotated");
    fs::write(secrets.join("alpha.json"), &refreshed).expect("refresh original");
    let hit = poll_profile(
        dir.path(),
        &server,
        &["--async", "--format", "json", "--cached"],
    );
    assert_exit(&hit, 0);
    let payload: Value = serde_json::from_str(&stdout(&hit)).expect("json");
    let row = &payload["results"][0];
    assert_eq!(row["source"], "cache");
    assert_eq!(row["summary"]["weekly_remaining"], 88);
    assert_eq!(row["summary"]["weekly_reset_epoch"], reset);
    assert!(server.take_requests().is_empty());
}

#[test]
fn rate_limits_replaced_profile_misses_cache() {
    assert_replaced_profile_misses_cache(false);
}

#[test]
fn rate_limits_replaced_profile_misses_cache_no_refresh_auth() {
    assert_replaced_profile_misses_cache(true);
}

#[test]
fn rate_limits_unbound_and_unidentified_usage_miss_without_failing_the_poll() {
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir(&secrets).expect("secret dir");
    let profile = secrets.join("alpha.json");
    let cache = cache_kv_path(&dir.path().join("cache"), "alpha");
    fs::create_dir_all(cache.parent().expect("parent")).expect("cache dir");
    let now = Utc::now().timestamp();
    let unbound = format!(
        "fetched_at={now}\nweekly_remaining=73\nweekly_reset_epoch={}\n",
        now + 600
    );
    fs::write(cache.with_extension("kv"), &unbound).expect("older cache");
    let server = TestServer::new(move |_| usage_response(now + 300000)).expect("server");
    fs::write(
        &profile,
        identity_auth_json("synthetic-before", "2026-01-01T00:00:00Z"),
    )
    .expect("profile");
    let cached = || {
        let output = poll_profile(
            dir.path(),
            &server,
            &["--async", "--format", "json", "--cached"],
        );
        assert_exit(&output, 0);
        let payload: Value = serde_json::from_str(&stdout(&output)).expect("json");
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["results"][0]["error"]["code"], "cache-read-failed");
        assert!(payload["results"][0]["summary"].is_null());
    };
    cached();
    fs::write(&cache, &unbound).expect("missing binding");
    cached();
    let live = poll_profile(dir.path(), &server, &["--all", "--format", "json"]);
    assert_exit(&live, 0);
    let bound = fs::read(&cache).expect("cache");
    assert!(bound != unbound.as_bytes());

    let login = serde_json::json!({"tokens":{"access_token": "synthetic-opaque"}}).to_string();
    fs::write(&profile, &login).expect("unidentified profile");
    cached();
    let live = poll_profile(dir.path(), &server, &["--all", "--format", "json"]);
    assert_exit(&live, 0);
    let payload: Value = serde_json::from_str(&stdout(&live)).expect("json");
    assert_eq!(payload["results"][0]["summary"]["weekly_remaining"], 88);
    assert!(fs::read(cache).expect("unchanged cache") == bound);
    nils_test_support::credential::assert_credential_file_eq("profile", &profile, &login);
    assert_eq!(server.take_requests().len(), 2);
}

#[test]
fn rate_limits_cache_uses_the_successful_retry_identity() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir(&secrets).expect("secret dir");
    let profile = secrets.join("alpha.json");
    let first = super::usage_cache::identified(
        r#"{"tokens":{"access_token":"synthetic-first","account_id":"acct_001"}}"#,
    );
    fs::write(&profile, &first).expect("profile");
    let retried = first
        .replace("acct_001", "acct_002")
        .replace("synthetic-first", "synthetic-next");
    let initial = AtomicBool::new(true);
    let reset = Utc::now().timestamp() + 300000;
    let server = TestServer::new(move |_| {
        if initial.swap(false, Ordering::SeqCst) {
            fs::write(&profile, &retried).expect("switch before retry");
            return HttpResponse::new(401, "");
        }
        usage_response(reset)
    })
    .expect("server");
    let output = run(
        &[
            "diag",
            "rate-limits",
            "--usage-only",
            "--all",
            "--format",
            "json",
        ],
        &[
            ("CODEX_SECRET_DIR", &secrets),
            ("CODEX_HOME", dir.path()),
            ("CODEX_AUTH_FILE", &dir.path().join("auth.json")),
            ("ZSH_CACHE_DIR", &dir.path().join("cache")),
        ],
        &[
            ("CODEX_CHATGPT_BASE_URL", &server.url()),
            ("CODEX_AUTO_REFRESH_ENABLED", "true"),
        ],
    );
    assert_exit(&output, 0);
    let hit = poll_profile(
        dir.path(),
        &server,
        &["--async", "--format", "json", "--cached"],
    );
    assert_exit(&hit, 0);
    let payload: Value = serde_json::from_str(&stdout(&hit)).expect("json");
    assert_eq!(
        payload["results"][0]["summary"]["weekly_reset_epoch"],
        reset
    );
    assert_eq!(server.take_requests().len(), 2);
}

fn assert_live_resets(text: &str, reset: i64) {
    let row = text
        .lines()
        .find(|line| line.starts_with("alpha"))
        .expect("alpha row");
    let reset_time = chrono::DateTime::from_timestamp(reset, 0).expect("reset time");
    let expected = format!(
        "94% 2h 5m 88% 2d 2h {}",
        reset_time.format("%m-%d %H:%M +00:00")
    );
    assert!(
        row.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains(&expected)
    );
}

#[test]
fn rate_limits_async_keeps_resets_when_cache_is_cleared_between_fetches() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir(&secrets).expect("secret dir");
    let login = identity_auth_json("synthetic-before", "2026-01-01T00:00:00Z");
    for name in ["alpha.json", "beta.json"] {
        fs::write(secrets.join(name), &login).expect("seed profile");
    }
    let first_cache = cache_kv_path(&dir.path().join("cache"), "alpha");
    let calls = AtomicUsize::new(0);
    let reset = Utc::now().timestamp() + 2 * 86_400 + 2 * 3600 + 330;
    let server = TestServer::new(move |_| {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return usage_response(reset);
        }
        // With one worker the first fetch has persisted its cache, but the
        // table cannot render until this second request returns.
        fs::remove_file(&first_cache).expect("clear first entry");
        usage_response(reset - 3600)
    })
    .expect("server");
    let output = poll_profile(
        dir.path(),
        &server,
        &["--async", "--jobs", "1", "--no-refresh-auth"],
    );
    assert_exit(&output, 0);
    assert_eq!(server.take_requests().len(), 2);
    let text = stdout(&output);
    assert_live_resets(&text, reset);
    assert!(text.find("beta").expect("beta") < text.find("alpha").expect("alpha"));
    for name in ["alpha.json", "beta.json"] {
        nils_test_support::credential::assert_credential_file_eq(
            "async profile",
            &secrets.join(name),
            &login,
        );
    }
}

#[test]
fn rate_limits_all_reports_cache_failure_and_preserves_rotated_login() {
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = dir.path().join("secrets");
    fs::create_dir(&secrets).expect("secret dir");
    fs::write(dir.path().join("cache"), "").expect("block cache directory");
    let profile = secrets.join("alpha.json");
    fs::write(
        &profile,
        identity_auth_json("synthetic-before", "2026-01-01T00:00:00Z"),
    )
    .expect("seed profile");
    let rotated = identity_auth_json("synthetic-after", "2026-01-02T00:00:00Z");
    let next = rotated.clone();
    let reset = Utc::now().timestamp() + 2 * 86_400 + 2 * 3600 + 330;
    let server = TestServer::new(move |_| {
        fs::write(&profile, &next).expect("rotate during fetch");
        usage_response(reset)
    })
    .expect("server");
    let output = poll_profile(dir.path(), &server, &["--all"]);
    assert_exit(&output, 0);
    assert_live_resets(&stdout(&output), reset);
    assert!(stderr(&output).contains("cache-write-failed"));
    nils_test_support::credential::assert_credential_file_eq(
        "rotated profile",
        &secrets.join("alpha.json"),
        &rotated,
    );
}

/// Runs a usage poll with a stale stored login and a newer active file of the
/// same identity, and reports whether the stored login was rewritten. With
/// `active_in_secret_dir` the active file is itself one of the stored logins.
fn poll_rewrites_stored_login(args: &[&str], active_in_secret_dir: bool) -> bool {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let secrets = dir.path().join("secrets");
    let cache = dir.path().join("cache");
    fs::create_dir_all(&secrets).expect("secrets dir");
    fs::create_dir_all(&cache).expect("cache dir");
    let auth_file = if active_in_secret_dir {
        secrets.join("active.json")
    } else {
        dir.path().join("auth.json")
    };
    let alpha = secrets.join("alpha.json");
    let stale = identity_auth_json("refresh_stale", "2025-01-19T12:34:56Z");
    fs::write(&alpha, &stale).expect("alpha");
    fs::write(
        &auth_file,
        identity_auth_json("refresh_newer", "2025-01-20T12:34:56Z"),
    )
    .expect("auth");
    let server = LoopbackServer::new().expect("server");
    server.add_route(
        "GET",
        "/wham/usage",
        HttpResponse::new(
            200,
            r#"{"rate_limit":{},"rate_limit_reset_credits":{"available_count":0}}"#,
        ),
    );
    let base_url = server.url();
    let output = run(
        args,
        &[
            ("CODEX_SECRET_DIR", secrets.as_path()),
            ("CODEX_AUTH_FILE", auth_file.as_path()),
            ("CODEX_SECRET_CACHE_DIR", cache.as_path()),
        ],
        &[("CODEX_CHATGPT_BASE_URL", base_url.as_str())],
    );
    assert!(
        output.code == 0 || output.code == 1,
        "unexpected exit: {}",
        stderr(&output)
    );
    fs::read_to_string(&alpha).expect("alpha") != stale
}

#[test]
fn rate_limits_no_refresh_auth_never_mirrors_the_active_file_in_any_mode() {
    let modes: [(&[&str], bool); 5] = [
        (&["diag", "rate-limits", "--all", "--format", "json"], false),
        (&["diag", "rate-limits", "--format", "json"], false),
        (&["diag", "rate-limits", "--one-line"], false),
        (&["diag", "rate-limits"], false),
        (&["diag", "rate-limits", "--async"], true),
    ];
    for (args, active_in_secret_dir) in modes {
        assert!(
            poll_rewrites_stored_login(args, active_in_secret_dir),
            "without the flag the mirror runs, so the fixture proves it: {args:?}"
        );
        let mut read_only = args.to_vec();
        read_only.push("--no-refresh-auth");
        assert!(
            !poll_rewrites_stored_login(&read_only, active_in_secret_dir),
            "a read-only poll must not write credential files: {read_only:?}"
        );
    }
}

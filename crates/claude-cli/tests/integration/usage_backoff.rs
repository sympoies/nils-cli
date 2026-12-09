use crate::support::*;
use nils_test_support::cmd::CmdOptions;
use nils_test_support::http::{HttpResponse, TestServer};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{SystemTime, UNIX_EPOCH};

const BODY: &str = r#"{"five_hour":{"utilization":25,"resets_at":"2030-01-01T00:00:00Z"},"seven_day":{"utilization":40,"resets_at":"2030-01-02T00:00:00Z"}}"#;

fn state_file(root: &Path) -> std::path::PathBuf {
    std::fs::read_dir(root.join("usage-backoff"))
        .expect("persistent backoff directory")
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .expect("persistent backoff state")
}

#[test]
fn usage_backoff_zero_retry_after_records_five_minutes() {
    let tmp = tempfile::tempdir().unwrap();
    let server =
        TestServer::new(|_| HttpResponse::new(429, "rate limited").with_header("Retry-After", "0"))
            .unwrap();
    let options = base_options(tmp.path())
        .with_env("CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN", "fixture-token")
        .with_env(
            "CLAUDE_PROMPT_SEGMENT_ENDPOINT",
            &format!("{}/usage", server.url()),
        );
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_exit(
        &run(
            &["usage", "--source", "oauth", "--format", "json"],
            &options,
        ),
        0,
    );
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(state_file(tmp.path())).unwrap()).unwrap();
    assert!(state["retry_at"].as_u64().unwrap() >= before + 300);
    assert!(
        !std::fs::read_to_string(state_file(tmp.path()))
            .unwrap()
            .contains("fixture-token")
    );
}

#[test]
fn usage_backoff_second_caller_skips_http_and_preserves_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let limited = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&limited);
    let server = TestServer::new(move |_| {
        if flag.load(Ordering::SeqCst) {
            HttpResponse::new(429, "rate limited")
        } else {
            HttpResponse::new(200, BODY)
        }
    })
    .unwrap();
    let options = base_options(tmp.path())
        .with_env("CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN", "fixture-token")
        .with_env(
            "CLAUDE_PROMPT_SEGMENT_ENDPOINT",
            &format!("{}/usage", server.url()),
        );
    assert_exit(&run(&["usage", "--source", "oauth"], &options), 0);
    assert_eq!(server.take_requests().len(), 1);
    limited.store(true, Ordering::SeqCst);
    age_shared_usage(tmp.path());
    assert_exit(&run(&["prompt-segment", "--refresh"], &options), 0);
    assert_eq!(server.take_requests().len(), 1);
    let output = run(&["usage", "--format", "json"], &options);
    assert_exit(&output, 0);
    assert_eq!(
        server.take_requests().len(),
        0,
        "a different caller must share the cooldown"
    );
    let result: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(result["result"]["reason_code"], "rate_limited");
    assert_eq!(result["result"]["stale"], true);
    assert_eq!(result["result"]["windows"][0]["remaining_percent"], 75.0);
    let prompt = run(&["prompt-segment"], &options);
    assert_exit(&prompt, 0);
    assert!(stdout(&prompt).contains("(stale)"));
    assert!(server.take_requests().is_empty());
}

#[test]
fn usage_backoff_oauth_429_never_launches_cli_probe() {
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("probe-called");
    let bin_dir = write_fake_claude(
        tmp.path(),
        "#!/usr/bin/env sh\nprintf called > \"$PROBE_MARKER\"\ncat >/dev/null\n",
    );
    let server = TestServer::new(|_| HttpResponse::new(429, "rate limited")).unwrap();
    let options = base_options(tmp.path())
        .with_fake_claude(&bin_dir)
        .with_env("PROBE_MARKER", &path_str(&marker))
        // The status identity would otherwise run `claude --version`, which
        // is this fake binary.
        .with_env("CLAUDE_RATE_LIMITS_CLAUDE_CODE_VERSION", "9.8.7")
        .with_env("CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN", "fixture-token")
        .with_env("CLAUDE_PROMPT_SEGMENT_CLAUDE_PTY_STARTUP_DELAY_MS", "1")
        .with_env("CLAUDE_PROMPT_SEGMENT_CLAUDE_PTY_USAGE_DELAY_MS", "1")
        .with_env(
            "CLAUDE_PROMPT_SEGMENT_ENDPOINT",
            &format!("{}/usage", server.url()),
        );
    assert_exit(&run(&["usage", "--format", "json"], &options), 0);
    assert!(
        !marker.exists(),
        "OAuth 429 must not launch the PTY or pipe probe"
    );
    assert_eq!(server.take_requests().len(), 1);
}

#[test]
fn usage_backoff_success_clears_expired_state() {
    let tmp = tempfile::tempdir().unwrap();
    let limited = Arc::new(AtomicBool::new(true));
    let flag = Arc::clone(&limited);
    let server = TestServer::new(move |_| {
        if flag.load(Ordering::SeqCst) {
            HttpResponse::new(429, "rate limited")
        } else {
            HttpResponse::new(200, BODY)
        }
    })
    .unwrap();
    let options = base_options(tmp.path())
        .with_env("CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN", "fixture-token")
        .with_env(
            "CLAUDE_PROMPT_SEGMENT_ENDPOINT",
            &format!("{}/usage", server.url()),
        );
    let args = ["usage", "--source", "oauth", "--format", "json"];
    assert_exit(&run(&args, &options), 0);
    let path = state_file(tmp.path());
    // Advance eligibility without sleeping or changing the machine clock.
    std::fs::write(&path, json!({"retry_at":0,"delay_seconds":300}).to_string()).unwrap();
    limited.store(false, Ordering::SeqCst);
    let output = run(&args, &options);
    assert_exit(&output, 0);
    assert_eq!(
        serde_json::from_str::<Value>(&stdout(&output)).unwrap()["result"]["source"],
        "oauth"
    );
    assert!(
        !path.exists(),
        "success must clear consecutive rate-limit state"
    );
    assert_exit(&run(&args, &options), 0);
    assert_eq!(server.take_requests().len(), 2);
}

#[test]
fn usage_backoff_shared_diag_modes_preserve_each_account_and_block_reset_status_read() {
    let tmp = tempfile::tempdir().unwrap();
    let limited = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&limited);
    let server = TestServer::new(move |request| {
        if flag.load(Ordering::SeqCst)
            && request.header_value("authorization").as_deref() == Some("Bearer fixture-alpha")
        {
            HttpResponse::new(429, "rate limited")
        } else {
            HttpResponse::new(200, BODY)
        }
    })
    .unwrap();
    let profiles = tmp.path().join("profiles");
    std::fs::create_dir(&profiles).unwrap();
    for name in ["alpha", "beta"] {
        std::fs::write(profiles.join(format!("{name}.json")), json!({
            "claudeAiOauth": {"accessToken": format!("fixture-{name}"), "expiresAt": 4102444800000i64},
            "oauthAccount": {"accountUuid": format!("fixture-{name}"), "organizationUuid": "fixture-org"}
        }).to_string()).unwrap();
    }
    let options = base_options(tmp.path())
        .with_env("CLAUDE_SECRET_DIR", &path_str(&profiles))
        .with_env("CLAUDE_AUTH_KEYCHAIN", "off")
        .with_env("CLAUDE_RATE_LIMITS_CLAUDE_CODE_VERSION", "9.8.7")
        .with_env("CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN", "fixture-alpha")
        .with_env(
            "CLAUDE_PROMPT_SEGMENT_ENDPOINT",
            &format!("{}/usage", server.url()),
        );
    assert_exit(
        &run(&["diag", "rate-limits", "--all", "--json"], &options),
        0,
    );
    assert_eq!(server.take_requests().len(), 2);
    limited.store(true, Ordering::SeqCst);
    age_shared_usage(tmp.path());
    assert_exit(
        &run(
            &["usage", "--source", "oauth", "--format", "json"],
            &options,
        ),
        0,
    );
    assert_eq!(server.take_requests().len(), 1);
    for mode in ["--all", "--async"] {
        let output = run(&["diag", "rate-limits", mode, "--json"], &options);
        assert_eq!(output.code, 0, "{}", stdout(&output));
        let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
        let results = payload["results"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        let alpha = results
            .iter()
            .find(|value| value["name"] == "alpha")
            .unwrap();
        assert_eq!(alpha["source"], "cache-fallback");
        assert_eq!(alpha["reason_code"], "rate_limited");
        assert_eq!(alpha["windows"][0]["remaining_percent"], 75);
        let requests = server.take_requests();
        assert_eq!(requests.len(), usize::from(mode == "--all"));
        if let Some(request) = requests.first() {
            assert_eq!(
                request.header_value("authorization").as_deref(),
                Some("Bearer fixture-beta")
            );
        }
    }
    let output = run(
        &["diag", "rate-limits", "--async", "--json", "--cached"],
        &options,
    );
    assert_eq!(output.code, 0, "{}", stdout(&output));
    assert_eq!(
        serde_json::from_str::<Value>(&stdout(&output)).unwrap()["results"][0]["reason_code"],
        "rate_limited"
    );
    let output = run(
        &[
            "auth",
            "reset-rate-limits",
            "--program",
            "juniper_tide",
            "--yes",
            "--request-id",
            "0b5f4c1e-8d2a-4c7b-9e3f-2a1b0c9d8e7f",
            "--format",
            "json",
            "alpha",
        ],
        &options,
    );
    assert_eq!(
        serde_json::from_str::<Value>(&stdout(&output)).unwrap()["error"]["details"]["reason_code"],
        "rate_limited"
    );
    assert!(
        server.take_requests().is_empty(),
        "cached diagnostics and reset status must not request during backoff"
    );
}

#[test]
fn usage_backoff_concurrent_processes_make_one_request_for_the_same_token() {
    let tmp = tempfile::tempdir().unwrap();
    let server = TestServer::new(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        HttpResponse::new(429, "rate limited")
    })
    .unwrap();
    let options = base_options(tmp.path())
        .with_env("CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN", "fixture-token")
        .with_env(
            "CLAUDE_PROMPT_SEGMENT_ENDPOINT",
            &format!("{}/usage", server.url()),
        );
    std::thread::scope(|scope| {
        for _ in 0..2 {
            let options = &options;
            scope.spawn(move || assert_exit(&run(&["usage", "--source", "oauth"], options), 0));
        }
    });
    assert_eq!(server.take_requests().len(), 1);
}

#[test]
fn usage_backoff_403_rate_limit_and_positive_retry_after_are_shared() {
    let tmp = tempfile::tempdir().unwrap();
    let server = TestServer::new(|_| {
        HttpResponse::new(403, "too many requests").with_header("Retry-After", "900")
    })
    .unwrap();
    let options = base_options(tmp.path())
        .with_env("CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN", "fixture-token")
        .with_env(
            "CLAUDE_PROMPT_SEGMENT_ENDPOINT",
            &format!("{}/usage", server.url()),
        );
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let output = run(
        &["usage", "--source", "oauth", "--format", "json"],
        &options,
    );
    assert_exit(&output, 0);
    assert_eq!(
        serde_json::from_str::<Value>(&stdout(&output)).unwrap()["result"]["reason_code"],
        "rate_limited"
    );
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(state_file(tmp.path())).unwrap()).unwrap();
    assert!(state["retry_at"].as_u64().unwrap() >= before + 900);
    assert_exit(&run(&["prompt-segment", "--refresh"], &options), 0);
    assert_eq!(server.take_requests().len(), 1);
}

#[test]
fn usage_backoff_fresh_prompt_never_resolves_keychain_credentials() {
    let tmp = tempfile::tempdir().unwrap();
    write_cache(tmp.path(), BODY);
    let bin = tmp.path().join("fake-bin");
    std::fs::create_dir(&bin).unwrap();
    let marker = tmp.path().join("keychain-called");
    let script = bin.join("security");
    std::fs::write(
        &script,
        "#!/usr/bin/env sh\nprintf called > \"$KEYCHAIN_MARKER\"\nexit 1\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let options = base_options(tmp.path())
        .with_path_prepend(&bin)
        .with_env("CLAUDE_PROMPT_SEGMENT_KEYCHAIN_DISABLED", "0")
        .with_env("KEYCHAIN_MARKER", &path_str(&marker));
    let output = run(&["prompt-segment"], &options);
    assert_exit(&output, 0);
    assert!(!stdout(&output).is_empty());
    assert!(
        !marker.exists(),
        "fresh cached prompt must render without a Keychain process"
    );
}

#[test]
fn usage_backoff_unavailable_cache_keeps_successful_live_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let blocked = tmp.path().join("cache-is-a-file");
    std::fs::write(&blocked, "fixture").unwrap();
    let server = TestServer::new(|_| HttpResponse::new(200, BODY)).unwrap();
    let options = base_options(tmp.path())
        .with_env("CLAUDE_PROMPT_SEGMENT_CACHE_DIR", &path_str(&blocked))
        .with_env("CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN", "fixture-token")
        .with_env(
            "CLAUDE_PROMPT_SEGMENT_ENDPOINT",
            &format!("{}/usage", server.url()),
        );
    let output = run(
        &["usage", "--source", "oauth", "--format", "json"],
        &options,
    );
    assert_exit(&output, 0);
    assert_eq!(
        serde_json::from_str::<Value>(&stdout(&output)).unwrap()["result"]["source"],
        "oauth"
    );
    assert_eq!(server.take_requests().len(), 1);
}

#[test]
fn usage_backoff_never_returns_another_tokens_cached_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let server = TestServer::new(|request| {
        if request.header_value("authorization").as_deref() == Some("Bearer fixture-alpha") {
            HttpResponse::new(200, BODY)
        } else {
            HttpResponse::new(429, "rate limited")
        }
    })
    .unwrap();
    let options = base_options(tmp.path())
        .with_env("CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN", "fixture-alpha")
        .with_env(
            "CLAUDE_PROMPT_SEGMENT_ENDPOINT",
            &format!("{}/usage", server.url()),
        );
    let args = ["usage", "--source", "oauth", "--format", "json"];
    assert_exit(&run(&args, &options), 0);
    let limited = options.with_env("CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN", "fixture-beta");
    for source in ["oauth", "auto"] {
        let output = run(&["usage", "--source", source, "--format", "json"], &limited);
        assert_exit(&output, 0);
        let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
        assert_eq!(payload["result"]["reason_code"], "rate_limited");
        assert_eq!(
            payload["result"]["windows"],
            json!([]),
            "limited beta must not receive alpha's windows"
        );
    }
    let prompt = run(&["prompt-segment", "--refresh"], &limited);
    assert_exit(&prompt, 0);
    assert!(
        stdout(&prompt).is_empty(),
        "limited beta must not render alpha's prompt cache"
    );
    assert_eq!(server.take_requests().len(), 2);
}

/// Two saved profiles of one login in different organizations.
const SHARED_LOGIN_BODIES: [(&str, &str); 2] = [
    (
        "alpha",
        r#"{"five_hour":{"utilization":20,"resets_at":"2030-01-01T00:00:00Z"},"seven_day":{"utilization":8,"resets_at":"2030-01-02T00:00:00Z"}}"#,
    ),
    (
        "beta",
        r#"{"five_hour":{"utilization":60,"resets_at":"2030-01-01T00:00:00Z"},"seven_day":{"utilization":10,"resets_at":"2030-01-02T00:00:00Z"}}"#,
    ),
];

struct SharedLogin {
    tmp: tempfile::TempDir,
    server: TestServer,
    options: CmdOptions,
}

/// `limited` names a profile whose usage reads answer 429.
fn shared_login(limited: Option<&'static str>) -> SharedLogin {
    let tmp = tempfile::tempdir().unwrap();
    let server = TestServer::new(move |request| {
        let authorization = request.header_value("authorization").unwrap_or_default();
        match SHARED_LOGIN_BODIES
            .iter()
            .find(|(name, _)| authorization == format!("Bearer fixture-{name}"))
        {
            Some((name, _)) if limited == Some(*name) => HttpResponse::new(429, "rate limited"),
            Some((_, body)) => HttpResponse::new(200, *body),
            None => HttpResponse::new(401, "unknown token"),
        }
    })
    .unwrap();
    let profiles = tmp.path().join("profiles");
    std::fs::create_dir(&profiles).unwrap();
    for (name, _) in SHARED_LOGIN_BODIES {
        std::fs::write(profiles.join(format!("{name}.json")), json!({
            "claudeAiOauth": {"accessToken": format!("fixture-{name}"), "expiresAt": 4102444800000i64},
            "oauthAccount": {"accountUuid": "fixture-account", "organizationUuid": format!("fixture-org-{name}")}
        }).to_string()).unwrap();
    }
    let options = base_options(tmp.path())
        .with_env("CLAUDE_SECRET_DIR", &path_str(&profiles))
        .with_env("CLAUDE_AUTH_KEYCHAIN", "off")
        .with_env("CLAUDE_RATE_LIMITS_CLAUDE_CODE_VERSION", "9.8.7")
        .with_env(
            "CLAUDE_PROMPT_SEGMENT_ENDPOINT",
            &format!("{}/usage", server.url()),
        );
    SharedLogin {
        tmp,
        server,
        options,
    }
}

impl SharedLogin {
    fn diag(&self, extra: &[&str], code: i32) -> Vec<Value> {
        let mut args = vec!["diag", "rate-limits", "--json"];
        args.extend_from_slice(extra);
        let output = run(&args, &self.options);
        assert_exit(&output, code);
        let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
        match payload.get("results") {
            Some(results) => results.as_array().unwrap().clone(),
            None => vec![payload["result"].clone()],
        }
    }

    /// `usage` for the active login, which holds profile `name`'s token.
    fn usage(&self, name: &str) -> Value {
        let options = self.options.clone().with_env(
            "CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN",
            &format!("fixture-{name}"),
        );
        let output = run(
            &["usage", "--source", "oauth", "--format", "json"],
            &options,
        );
        assert_exit(&output, 0);
        serde_json::from_str::<Value>(&stdout(&output)).unwrap()["result"].clone()
    }
}

/// The 5h and weekly used percent of `name`'s own usage body.
fn own_usage(name: &str) -> (u64, u64) {
    let body: Value = serde_json::from_str(
        SHARED_LOGIN_BODIES
            .iter()
            .find(|(owner, _)| *owner == name)
            .unwrap()
            .1,
    )
    .unwrap();
    (
        body["five_hour"]["utilization"].as_u64().unwrap(),
        body["seven_day"]["utilization"].as_u64().unwrap(),
    )
}

fn diag_used(results: &[Value], name: &str) -> (u64, u64) {
    let result = results
        .iter()
        .find(|result| result["name"] == name)
        .unwrap_or_else(|| panic!("no result for {name}: {results:?}"));
    assert_eq!(result["status"], "ok", "{result}");
    (
        result["windows"][0]["used_percent"].as_u64().unwrap(),
        result["windows"][1]["used_percent"].as_u64().unwrap(),
    )
}

#[test]
fn shared_login_profiles_in_different_orgs_keep_their_own_usage_in_either_fetch_order() {
    for (first, second) in [("alpha", "beta"), ("beta", "alpha")] {
        let login = shared_login(None);
        for name in [first, second] {
            assert_eq!(
                diag_used(&login.diag(&[name], 0), name),
                own_usage(name),
                "{name} read after {first}"
            );
        }
        assert_eq!(login.server.take_requests().len(), 2);
        // Within the shared fetch interval: the response cache path.
        let all = login.diag(&["--all"], 0);
        for name in [first, second] {
            assert_eq!(
                diag_used(&all, name),
                own_usage(name),
                "{name} in --all after {first}"
            );
        }
        for name in [first, second] {
            let usage = login.usage(name);
            let windows = &usage["windows"];
            assert_eq!(
                (
                    windows[0]["used_percent"].as_f64().unwrap() as u64,
                    windows[1]["used_percent"].as_f64().unwrap() as u64
                ),
                own_usage(name),
                "usage for {name} after {first}"
            );
        }
        assert_eq!(login.server.take_requests().len(), 0);
        // Stale entries are re-read per profile, never borrowed from the other.
        age_shared_usage(login.tmp.path());
        let all = login.diag(&["--all"], 0);
        for name in [first, second] {
            assert_eq!(diag_used(&all, name), own_usage(name));
        }
    }
}

#[test]
fn shared_login_rate_limit_of_one_org_does_not_block_the_other() {
    for limited in ["alpha", "beta"] {
        let other = if limited == "alpha" { "beta" } else { "alpha" };
        let login = shared_login(Some(limited));
        let results = login.diag(&["--all"], 1);
        assert_eq!(diag_used(&results, other), own_usage(other));
        let blocked = results
            .iter()
            .find(|result| result["name"] == limited)
            .unwrap();
        assert_eq!(blocked["reason_code"], "rate_limited", "{blocked}");
        assert_eq!(login.server.take_requests().len(), 2);
        let usage = login.usage(other);
        assert_eq!(
            usage["windows"][0]["used_percent"].as_f64().unwrap() as u64,
            own_usage(other).0
        );
    }
}

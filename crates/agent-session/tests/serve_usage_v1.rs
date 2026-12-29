//! `GET /usage/v1`, `POST /codex/reset/v1` (sympoies/nils-cli#1821), and
//! `POST /claude/reset/v1` (agent-console#651).
//!
//! Both routes replace deployment-side helper services that a console edge
//! proxies to today, so the acceptance bar is response-shape compatibility with
//! what that edge already parses:
//!
//! - usage: the edge reads `data.usage.providers` (or `usage.providers`, or a
//!   bare `providers`) and keys each entry by `provider`, `account`, `label`,
//!   `ok`, `stale`, `plan`, `windows[{key,label,used_percent,window_minutes,
//!   resets_at}]`, `updated_at`, `note`, `error`, `reason_code`, and
//!   `reset_credits.available_count`. `tests/fixtures/usage-v1/edge-*.json`
//!   pin that projection.
//! - reset: the edge posts exactly `{account, idempotency_key}` and requires a
//!   top-level `schema_version` of `agent-console.codex-rate-limit-reset.v1`
//!   plus an `outcome` (and optional `windows_reset`) at the root or under
//!   `result`.
//! - Claude reset: the edge posts exactly `{account, program, idempotency_key}`
//!   and requires `agent-console.claude-limit-reset.v1` with the outcome
//!   fields at the root (`tests/fixtures/usage-v1/edge-claude-reset.json`).
//!
//! Provider CLIs are stubbed on `PATH`. Every fixture is synthetic; the stubs
//! seed `SECRET-MARKER` strings that must never reach a response.

#[path = "common/serve_fixture.rs"]
mod serve_fixture;
#[path = "common/serve_shutdown.rs"]
mod serve_shutdown;

use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const TOKEN: &str = "usage-operator-token";
const MACHINE: &str = "usage-host";
const RESET_KEY: &str = "0b5f4c1e-8d2a-4c7b-9e3f-2a1b0c9d8e7f";
const OTHER_KEY: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

fn fixture(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/usage-v1")
        .join(name);
    serde_json::from_slice(&fs::read(&path).expect("fixture")).expect("fixture json")
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64
}

/// Stubbed `codex-cli` and `claude-cli`. Each run appends its argv to a log,
/// reads the configured output when it starts, optionally sleeps, and then
/// prints that output with the configured exit status, so a test can change a
/// provider's answer between requests.
struct Stubs {
    dir: PathBuf,
}

impl Stubs {
    fn new(root: &Path) -> Self {
        let dir = root.join("stub-bin");
        fs::create_dir_all(&dir).expect("stub dir");
        let stubs = Self { dir };
        for (program, kinds) in [
            (
                "codex-cli",
                &[("diag", "codex-diag"), ("account", "codex-reset")][..],
            ),
            ("codex-account-broker", &[("list", "codex-list")][..]),
            ("agy-cli", &[("diag", "agy-usage")][..]),
            (
                "claude-cli",
                &[("diag", "claude-diag"), ("auth", "claude-reset")][..],
            ),
        ] {
            let mut script = format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\nprintf 'timeouts post=%s status=%s\\n' \"$CLAUDE_RATE_LIMITS_RESET_MAX_TIME_SECONDS\" \"$CLAUDE_PROMPT_SEGMENT_MAX_TIME_SECONDS\" >> '{env_log}'\nprintf 'diag_no_cache_fallback=%s\\n' \"$CLAUDE_RATE_LIMITS_ASYNC_JSON_NO_CACHE_FALLBACK\" >> '{env_log}'\ncase \"$1\" in\n",
                log = stubs.log_path(program).display(),
                env_log = stubs.dir.join(format!("{program}.env.log")).display()
            );
            for (verb, kind) in kinds {
                script.push_str(&format!(
                    "  {verb}) body=$(cat '{out}'); while [ -f '{hold}' ]; do sleep 0.02; done; [ -f '{delay}' ] && sleep \"$(cat '{delay}')\"; printf '%s' \"$body\"; exit \"$(cat '{code}')\" ;;\n",
                    hold = stubs.dir.join(format!("{kind}.hold")).display(),
                    delay = stubs.dir.join(format!("{kind}.delay")).display(),
                    out = stubs.dir.join(format!("{kind}.out")).display(),
                    code = stubs.dir.join(format!("{kind}.exit")).display(),
                ));
            }
            script.push_str("esac\nexit 2\n");
            let path = stubs.dir.join(program);
            fs::write(&path, script).expect("stub script");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("stub mode");
        }
        stubs.answer(
            "codex-list",
            &json!({
                "schema_version": "agent-session.codex-auth-broker.v1",
                "accounts": []
            }),
            0,
        );
        stubs.answer("codex-diag", &fixture("codex-diag-all.json"), 0);
        stubs.answer("claude-diag", &fixture("claude-diag-all.json"), 0);
        stubs.answer("agy-usage", &fixture("agy-usage-ok.json"), 0);
        stubs.answer("codex-reset", &fixture("codex-reset-cli.json"), 0);
        stubs.answer("claude-reset", &fixture("claude-reset-cli.json"), 0);
        stubs
    }

    fn answer(&self, kind: &str, body: &Value, exit: i32) {
        fs::write(
            self.dir.join(format!("{kind}.out")),
            serde_json::to_vec(body).expect("stub body"),
        )
        .expect("stub out");
        fs::write(self.dir.join(format!("{kind}.exit")), exit.to_string()).expect("stub exit");
    }

    fn log_path(&self, program: &str) -> PathBuf {
        self.dir.join(format!("{program}.log"))
    }

    fn calls(&self, program: &str, verb: &str) -> Vec<String> {
        fs::read_to_string(self.log_path(program))
            .unwrap_or_default()
            .lines()
            .filter(|line| line.split(' ').next() == Some(verb))
            .map(str::to_string)
            .collect()
    }

    fn wait_for_calls(&self, program: &str, verb: &str, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.calls(program, verb).len() < count {
            assert!(
                Instant::now() < deadline,
                "{program} {verb} was not called {count} times"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// `claude-cli` reports when its snapshot was taken; windows older than the
/// staleness cap are hidden, so a stub answer must be current.
fn diag_with_alpha_credits(count: u64) -> Value {
    let mut body = fixture("codex-diag-all.json");
    body["results"][0]["reset_credits"]["available_count"] = json!(count);
    body
}

fn alpha_credits(body: &Value) -> Value {
    body["data"]["usage"]["providers"][0]["reset_credits"]["available_count"].clone()
}

/// Stops its serve on drop, so a failed assertion cannot orphan a daemon.
struct Serve {
    child: Child,
    addr: SocketAddr,
}

impl Serve {
    fn spawn(root: &Path, stubs: &Stubs, env: &[(&str, &str)]) -> Self {
        let state_dir = root.join("state");
        let home = root.join("home");
        fs::create_dir_all(state_dir.join("sessions")).expect("state dir");
        fs::create_dir_all(&home).expect("home");
        for dir in [&state_dir, &state_dir.join("sessions")] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).expect("state mode");
        }
        let tmux = root.join("tmux");
        fs::write(
            &tmux,
            "#!/bin/sh\nprintf '%s\\n' 'no server running on /tmp/tmux-test/default' >&2\nexit 1\n",
        )
        .expect("fake tmux");
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).expect("tmux mode");
        let endpoint = state_dir.join("coordination/daemon-endpoint.json");
        let stderr_path = root.join("serve.stderr");
        let path = format!("{}:{}", stubs.dir.display(), serve_fixture::SYSTEM_PATH);
        let mut command = serve_fixture::command(
            root,
            nils_test_support::bin::resolve("agent-session"),
            &state_dir,
            &tmux,
            |command| {
                command
                    .args(["--bind", "127.0.0.1:0", "--machine", MACHINE])
                    .env("PATH", path)
                    .env("AGENT_SESSION_TOKEN", TOKEN)
                    .envs(env.iter().copied())
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::from(
                        fs::File::create(&stderr_path).expect("serve stderr"),
                    ));
            },
        );
        let mut child = command.process_group(0).spawn().expect("spawn serve");
        let deadline = Instant::now() + Duration::from_secs(15);
        let addr = loop {
            let published = fs::read(&endpoint).ok().and_then(|raw| {
                let url = serde_json::from_slice::<Value>(&raw).ok()?["url"]
                    .as_str()?
                    .to_string();
                url.strip_prefix("http://")?.parse::<SocketAddr>().ok()
            });
            if let Some(addr) = published {
                break addr;
            }
            if let Some(status) = child.try_wait().expect("poll serve") {
                panic!(
                    "serve exited before listening: {status}; {}",
                    fs::read_to_string(&stderr_path).unwrap_or_default()
                );
            }
            assert!(
                Instant::now() < deadline,
                "serve did not publish its endpoint"
            );
            thread::sleep(Duration::from_millis(20));
        };
        Self { child, addr }
    }

    fn get(&self, path: &str, token: Option<&str>) -> (u16, Value) {
        let mut request =
            reqwest::blocking::Client::new().get(format!("http://{}{path}", self.addr));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().expect("serve request");
        let status = response.status().as_u16();
        (status, response.json::<Value>().expect("json body"))
    }

    fn post(&self, path: &str, token: Option<&str>, body: &Value) -> (u16, String) {
        self.post_with(reqwest::blocking::Client::new(), path, token, body)
            .expect("serve request")
    }

    fn post_with(
        &self,
        client: reqwest::blocking::Client,
        path: &str,
        token: Option<&str>,
        body: &Value,
    ) -> reqwest::Result<(u16, String)> {
        let mut request = client
            .post(format!("http://{}{path}", self.addr))
            .json(body);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send()?;
        let status = response.status().as_u16();
        Ok((status, response.text()?))
    }

    fn usage(&self, path: &str) -> Value {
        let (status, body) = self.get(path, Some(TOKEN));
        assert_eq!(status, 200, "{body}");
        assert_no_secret(&body.to_string());
        body
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        serve_shutdown::stop(&mut self.child);
    }
}

fn assert_no_secret(text: &str) {
    for marker in [
        "SECRET-MARKER",
        "example.invalid",
        "/srv/",
        "target_file",
        "cache_file",
    ] {
        assert!(!text.contains(marker), "response leaked {marker}: {text}");
    }
}

/// The providers array with each numeric `updated_at` checked for recency and
/// removed, so the rest compares against a static fixture.
fn providers_without_timestamps(body: &Value, since: i64) -> Value {
    let mut providers = body["data"]["usage"]["providers"].clone();
    for provider in providers.as_array_mut().expect("providers array") {
        let object = provider.as_object_mut().expect("provider object");
        let updated_at = object
            .remove("updated_at")
            .and_then(|value| value.as_i64())
            .expect("numeric updated_at");
        assert!(
            (since - 1..=now_epoch() + 1).contains(&updated_at),
            "updated_at {updated_at} is not current"
        );
    }
    providers
}

fn setup() -> (tempfile::TempDir, Stubs) {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let stubs = Stubs::new(tmp.path());
    (tmp, stubs)
}

#[test]
fn usage_v1_requires_the_operator_bearer() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);

    let (status, body) = serve.get("/usage/v1", None);
    assert_eq!(status, 401, "{body}");
    assert_eq!(body["error"]["code"], "unauthorized");
    let (status, _) = serve.get("/usage/v1", Some("wrong-token"));
    assert_eq!(status, 401);
    assert!(stubs.calls("codex-cli", "diag").is_empty());

    let body = serve.usage("/usage/v1");
    assert_eq!(body["ok"], true);
    assert_eq!(body["data"]["machine"], MACHINE);
    assert_eq!(
        body["data"]["usage"]["schema_version"],
        "agent-session.provider-usage.v1"
    );

    let (status, body) = serve.get("/usage/v1?refresh=yes", Some(TOKEN));
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], "invalid-query");
}

#[test]
fn usage_v1_filters_providers_without_refreshing_excluded_slots() {
    for (selected, excluded) in [("codex", "claude"), ("claude", "codex")] {
        let (tmp, stubs) = setup();
        let serve = Serve::spawn(
            tmp.path(),
            &stubs,
            &[("AGENT_SESSION_USAGE_V1_REFRESH_SECONDS", "1")],
        );
        let all = serve.usage("/usage/v1");
        let entries = all["data"]["usage"]["providers"].as_array().unwrap();
        assert!(entries.iter().any(|entry| entry["provider"] == selected));
        assert!(entries.iter().any(|entry| entry["provider"] == excluded));
        thread::sleep(Duration::from_millis(1200));
        let filtered = serve.usage(&format!("/usage/v1?providers={selected}"));
        let entries = filtered["data"]["usage"]["providers"].as_array().unwrap();
        assert!(!entries.is_empty());
        assert!(entries.iter().all(|entry| entry["provider"] == selected));
        stubs.wait_for_calls(&format!("{selected}-cli"), "diag", 2);
        assert_eq!(stubs.calls(&format!("{excluded}-cli"), "diag").len(), 1);
        serve.usage(&format!("/usage/v1?providers={selected}&refresh=1"));
        assert_eq!(stubs.calls(&format!("{excluded}-cli"), "diag").len(), 1);
    }
}

/// The agy entries with a numeric `updated_at` checked for recency and removed
/// (a null one stays), so the rest compares against a static fixture.
fn agy_entries(body: &Value, since: i64) -> Value {
    let mut providers = body["data"]["usage"]["providers"].clone();
    for provider in providers.as_array_mut().expect("providers array") {
        assert_eq!(provider["provider"], "agy", "{provider}");
        let object = provider.as_object_mut().expect("provider object");
        if let Some(updated_at) = object.get("updated_at").and_then(Value::as_i64) {
            object.remove("updated_at");
            assert!(
                (since - 1..=now_epoch() + 1).contains(&updated_at),
                "updated_at {updated_at} is not current"
            );
        }
    }
    providers
}

fn assert_agy_unknown(body: &Value, reason: &str, message: &str) {
    let entries = body["data"]["usage"]["providers"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{body}");
    let entry = &entries[0];
    assert_eq!(entry["provider"], "agy");
    assert_eq!(entry["ok"], false);
    assert_eq!(entry["stale"], true);
    assert_eq!(entry["windows"], json!([]));
    assert_eq!(entry["updated_at"], Value::Null);
    assert_eq!(entry["reason_code"], reason);
    assert_eq!(entry["error"], message);
    assert_eq!(entry["note"], message);
}

#[test]
fn usage_v1_agy_is_opt_in_and_codex_claude_output_is_unchanged() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    let since = now_epoch();

    let default = serve.usage("/usage/v1");
    assert_eq!(
        providers_without_timestamps(&default, since),
        fixture("edge-usage-providers.json")
    );
    assert!(stubs.calls("agy-cli", "diag").is_empty());

    let both = serve.usage("/usage/v1?providers=codex,agy");
    let providers = both["data"]["usage"]["providers"].as_array().unwrap();
    assert!(providers.iter().any(|entry| entry["provider"] == "codex"));
    assert!(providers.iter().any(|entry| entry["provider"] == "agy"));
    assert!(providers.iter().all(|entry| entry["provider"] != "claude"));
    assert_eq!(stubs.calls("claude-cli", "diag").len(), 1);
}

#[test]
fn usage_v1_agy_projects_the_active_profile_without_credits_or_secrets() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    let since = now_epoch();

    let body = serve.usage("/usage/v1?providers=agy");

    assert_eq!(agy_entries(&body, since), fixture("edge-usage-agy.json"));
    assert_eq!(
        stubs.calls("agy-cli", "diag"),
        vec!["diag rate-limits --all --format json"]
    );
    assert_eq!(stubs.calls("codex-cli", "diag").len(), 0);
}

#[test]
fn usage_v1_agy_keeps_the_quota_group_on_each_window() {
    let (tmp, stubs) = setup();
    stubs.answer("agy-usage", &fixture("agy-usage-two-groups.json"), 0);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    let since = now_epoch();

    let body = serve.usage("/usage/v1?providers=agy");

    assert_eq!(
        agy_entries(&body, since),
        fixture("edge-usage-agy-two-groups.json")
    );
}

#[test]
fn usage_v1_agy_reports_unknown_instead_of_zero_when_logged_out() {
    let (tmp, stubs) = setup();
    stubs.answer("agy-usage", &fixture("agy-usage-logged-out.json"), 1);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);

    let body = serve.usage("/usage/v1?providers=agy");

    assert_eq!(
        agy_entries(&body, now_epoch()),
        fixture("edge-usage-agy-unknown.json")
    );
}

#[test]
fn usage_v1_agy_reports_unknown_when_not_installed() {
    let (tmp, stubs) = setup();
    stubs.answer("agy-usage", &fixture("agy-usage-not-installed.json"), 69);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    assert_agy_unknown(
        &serve.usage("/usage/v1?providers=agy"),
        "service_unavailable",
        "Agy is not installed.",
    );

    // `agy-cli` itself missing from PATH reads the same.
    let (tmp, stubs) = setup();
    fs::remove_file(stubs.dir.join("agy-cli")).expect("remove stub");
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    assert_agy_unknown(
        &serve.usage("/usage/v1?providers=agy"),
        "service_unavailable",
        "Agy is not installed.",
    );
}

#[test]
fn usage_v1_agy_reports_unknown_on_read_errors_without_helper_text() {
    for (body, exit) in [
        (fixture("agy-usage-read-error.json"), 1),
        (
            json!({"schema_version": "other.v1", "ok": true, "data": {}}),
            0,
        ),
    ] {
        let (tmp, stubs) = setup();
        stubs.answer("agy-usage", &body, exit);
        let serve = Serve::spawn(tmp.path(), &stubs, &[]);
        assert_agy_unknown(
            &serve.usage("/usage/v1?providers=agy"),
            "service_unavailable",
            "Agy usage is unavailable right now.",
        );
    }
    let (tmp, stubs) = setup();
    fs::write(stubs.dir.join("agy-usage.out"), "not json").expect("stub out");
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    assert_agy_unknown(
        &serve.usage("/usage/v1?providers=agy"),
        "service_unavailable",
        "Agy usage is unavailable right now.",
    );
}

#[test]
fn usage_v1_agy_reports_one_entry_per_profile() {
    let (tmp, stubs) = setup();
    stubs.answer("agy-usage", &fixture("agy-usage-profiles.json"), 0);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    let since = now_epoch();

    let body = serve.usage("/usage/v1?providers=agy");

    assert_eq!(
        agy_entries(&body, since),
        fixture("edge-usage-agy-profiles.json")
    );
}

#[test]
fn usage_v1_agy_keeps_an_unmatched_active_login() {
    let (tmp, stubs) = setup();
    stubs.answer("agy-usage", &fixture("agy-usage-unmatched-active.json"), 0);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    let since = now_epoch();

    let body = serve.usage("/usage/v1?providers=agy");

    assert_eq!(
        agy_entries(&body, since),
        fixture("edge-usage-agy-unmatched-active.json")
    );
}

#[test]
fn usage_v1_agy_failing_profile_does_not_hide_the_other() {
    let (tmp, stubs) = setup();
    stubs.answer("agy-usage", &fixture("agy-usage-one-failing.json"), 1);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    let since = now_epoch();

    let body = serve.usage("/usage/v1?providers=agy");

    assert_eq!(
        agy_entries(&body, since),
        fixture("edge-usage-agy-one-failing.json")
    );
}

#[test]
fn usage_v1_agy_fixtures_and_responses_carry_no_secrets() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/usage-v1");
    for entry in fs::read_dir(dir).expect("fixture dir") {
        let path = entry.expect("fixture entry").path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.starts_with("edge-usage-agy") {
            assert_no_secret(&fs::read_to_string(&path).expect("edge fixture"));
        }
    }
    for cli_fixture in [
        "agy-usage-ok.json",
        "agy-usage-two-groups.json",
        "agy-usage-profiles.json",
        "agy-usage-unmatched-active.json",
        "agy-usage-one-failing.json",
    ] {
        let (tmp, stubs) = setup();
        stubs.answer("agy-usage", &fixture(cli_fixture), 0);
        let serve = Serve::spawn(tmp.path(), &stubs, &[]);
        assert_no_secret(&serve.usage("/usage/v1?providers=agy").to_string());
    }
}

#[test]
fn usage_v1_agy_without_windows_is_unknown_not_zero() {
    let (tmp, stubs) = setup();
    let mut ok = fixture("agy-usage-ok.json");
    ok["results"][0]["windows"] = Value::Null;
    stubs.answer("agy-usage", &ok, 0);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);

    let body = serve.usage("/usage/v1?providers=agy");

    let entry = &body["data"]["usage"]["providers"][0];
    assert_eq!(entry["ok"], true);
    assert_eq!(entry["stale"], true);
    assert_eq!(entry["windows"], json!([]));
    assert_eq!(entry["note"], "Agy usage returned no windows.");
}

#[test]
fn usage_v1_rejects_invalid_provider_filters() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    for value in ["", "other", "codex,", ",claude"] {
        let (status, body) = serve.get(&format!("/usage/v1?providers={value}"), Some(TOKEN));
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["error"]["code"], "invalid-query");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("codex") && message.contains("claude") && message.contains("agy"),
            "{message}"
        );
    }
}

#[test]
fn usage_v1_projects_provider_clis_into_the_edge_contract() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    let since = now_epoch();

    let body = serve.usage("/usage/v1");

    assert_eq!(
        providers_without_timestamps(&body, since),
        fixture("edge-usage-providers.json")
    );
    assert_eq!(
        stubs.calls("codex-cli", "diag"),
        vec!["diag rate-limits --all --format json --no-refresh-auth"]
    );
    assert_eq!(
        stubs.calls("claude-cli", "diag"),
        vec!["diag rate-limits --async --format json --jobs 16"]
    );
    let claude_env = fs::read_to_string(stubs.dir.join("claude-cli.env.log")).unwrap();
    assert!(claude_env.contains("diag_no_cache_fallback=1"));
}

#[test]
fn usage_v1_opt_in_forwards_usage_only_and_preserves_credit_status() {
    let (tmp, stubs) = setup();
    let mut diag = fixture("codex-diag-all.json");
    diag["results"][0]["reset_credits"] = json!({"status": "not_queried"});
    stubs.answer("codex-diag", &diag, 0);
    let serve = Serve::spawn(
        tmp.path(),
        &stubs,
        &[
            ("AGENT_SESSION_CODEX_USAGE_ONLY", "1"),
            ("AGENT_SESSION_CODEX_RESET_ACCOUNTS", "alpha"),
        ],
    );
    let body = serve.usage("/usage/v1?providers=codex");
    assert!(stubs.calls("claude-cli", "diag").is_empty());
    assert_eq!(
        body["data"]["usage"]["providers"][0]["reset_credits"],
        json!({"status": "not_queried"})
    );
    assert_eq!(
        stubs.calls("codex-cli", "diag"),
        vec!["diag rate-limits --all --format json --no-refresh-auth --usage-only"]
    );
    let all = serve.usage("/usage/v1");
    assert_eq!(
        all["data"]["usage"]["providers"][0],
        body["data"]["usage"]["providers"][0]
    );
    assert_eq!(stubs.calls("codex-cli", "diag").len(), 1);
    stubs.answer("codex-diag", &diag_with_alpha_credits(1), 0);
    let (status, text) = serve.post(
        "/codex/reset/v1",
        Some(TOKEN),
        &json!({"account": "alpha", "idempotency_key": RESET_KEY}),
    );
    assert_eq!(status, 200);
    let reset: Value = serde_json::from_str(&text).expect("reset json");
    assert_eq!(
        reset["usage"]["providers"][0]["reset_credits"]["available_count"],
        1
    );
    stubs.wait_for_calls("codex-cli", "diag", 3);
    let calls = stubs.calls("codex-cli", "diag");
    assert_eq!(calls.iter().filter(|call| call.as_str() == "diag rate-limits --all --format json --no-refresh-auth").count(), 1);
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.as_str()
                == "diag rate-limits --all --format json --no-refresh-auth --usage-only")
            .count(),
        2
    );
}

#[test]
fn usage_v1_keeps_safe_unfamiliar_codex_plan() {
    let (tmp, stubs) = setup();
    let mut diag = fixture("codex-diag-all.json");
    diag["results"][0]["raw_usage"]["plan_type"] = json!("pro-new_1.0");
    stubs.answer("codex-diag", &diag, 0);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);

    let body = serve.usage("/usage/v1");
    assert_eq!(body["data"]["usage"]["providers"][0]["plan"], "pro-new_1.0");
}

#[test]
fn usage_v1_falls_back_to_matching_codex_broker_plan() {
    let (tmp, stubs) = setup();
    let mut diag = fixture("codex-diag-all.json");
    diag["results"][0]["raw_usage"]
        .as_object_mut()
        .unwrap()
        .remove("plan_type");
    diag["results"].as_array_mut().unwrap().extend([
        json!({"name":"delta", "ok":true, "status":"ok", "raw_usage":{"plan_type":"plus"}}),
        json!({"name":"echo", "ok":true, "status":"ok", "raw_usage":{"plan_type":"/srv/SECRET-MARKER"}}),
        json!({"name":"foxtrot", "ok":true, "status":"ok"}),
    ]);
    stubs.answer("codex-diag", &diag, 0);
    stubs.answer(
        "codex-list",
        &json!({
            "schema_version":"agent-session.codex-auth-broker.v1",
            "accounts":[
                {"account":"delta", "plan":"pro"},
                {"account":"charlie", "plan":"pro-new_1.0"},
                {"account":"alpha", "plan":"pro"},
                {"account":"bravo", "plan":"pro"},
                {"account":"echo", "plan":"/srv/SECRET-MARKER"},
                {"account":"unrelated", "plan":"team"}
            ]
        }),
        0,
    );
    let broker = serde_json::to_string(&vec![stubs.dir.join("codex-account-broker")]).unwrap();
    let serve = Serve::spawn(
        tmp.path(),
        &stubs,
        &[("AGENT_SESSION_CODEX_ACCOUNT_BROKER", &broker)],
    );

    let body = serve.usage("/usage/v1");
    let providers = body["data"]["usage"]["providers"].as_array().unwrap();
    let plans: Vec<_> = providers
        .iter()
        .filter(|entry| entry["provider"] == "codex")
        .map(|entry| (entry["account"].clone(), entry["plan"].clone()))
        .collect();
    assert_eq!(
        plans,
        vec![
            (json!("alpha"), json!("pro")),
            (json!("bravo"), Value::Null),
            (json!("charlie"), json!("pro-new_1.0")),
            (json!("delta"), json!("plus")),
            (json!("echo"), Value::Null),
            (json!("foxtrot"), Value::Null),
        ]
    );
    assert_eq!(
        stubs.calls("codex-account-broker", "list"),
        vec!["list --format json"]
    );
    assert_eq!(
        fs::read_to_string(stubs.log_path("codex-account-broker"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn usage_v1_keeps_codex_usage_when_plan_broker_fails() {
    let (tmp, stubs) = setup();
    stubs.answer("codex-list", &json!({"error":"SECRET-MARKER"}), 1);
    let broker = serde_json::to_string(&vec![stubs.dir.join("codex-account-broker")]).unwrap();
    let serve = Serve::spawn(
        tmp.path(),
        &stubs,
        &[("AGENT_SESSION_CODEX_ACCOUNT_BROKER", &broker)],
    );

    let body = serve.usage("/usage/v1");
    let providers = &body["data"]["usage"]["providers"];
    assert_eq!(providers[0]["plan"], "team");
    assert_eq!(providers[2]["plan"], Value::Null);
    assert_eq!(providers[2]["ok"], true);
    assert_eq!(providers[2]["windows"][0]["used_percent"], 60);
}

#[test]
fn usage_v1_slow_plan_broker_does_not_hide_completed_codex_usage() {
    let (tmp, stubs) = setup();
    fs::write(stubs.dir.join("codex-list.delay"), "9").unwrap();
    let broker = serde_json::to_string(&vec![stubs.dir.join("codex-account-broker")]).unwrap();
    let serve = Serve::spawn(
        tmp.path(),
        &stubs,
        &[("AGENT_SESSION_CODEX_ACCOUNT_BROKER", &broker)],
    );

    let started = Instant::now();
    let body = serve.usage("/usage/v1");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "optional plan lookup delayed usage"
    );
    let providers = body["data"]["usage"]["providers"].as_array().unwrap();
    let entry = providers
        .iter()
        .find(|entry| entry["account"] == "charlie")
        .expect("completed usage");
    assert_eq!(entry["ok"], true);
    assert_eq!(entry["plan"], Value::Null);
    assert_eq!(entry["windows"][0]["used_percent"], 60);
}

#[test]
fn usage_v1_keeps_healthy_codex_when_other_accounts_fail() {
    let (tmp, stubs) = setup();
    let mut diag = fixture("codex-diag-all.json");
    diag["ok"] = json!(false);
    diag["results"].as_array_mut().unwrap().extend([
        json!({"name":"unpaid", "ok":false, "status":"error", "reason_code":"billing_past_due", "error":{"message":"SECRET-MARKER"}}),
        json!({"name":"expired", "ok":false, "status":"error", "error":{"details":{"reason_code":"auth_expired"}}}),
        json!({"name":"disabled", "ok":false, "status":"error", "reason_code":"organization_disabled"}),
        json!({"name":"unknown", "ok":false, "status":"error"}),
    ]);
    stubs.answer("codex-diag", &diag, 1);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    let body = serve.usage("/usage/v1");
    let entries = body["data"]["usage"]["providers"].as_array().unwrap();
    let alpha = entries
        .iter()
        .find(|entry| entry["account"] == "alpha")
        .expect("healthy Codex account");
    assert_eq!(alpha["ok"], true);
    assert_eq!(alpha["windows"].as_array().unwrap().len(), 2);
    assert!(alpha["windows"][0]["resets_at"].is_number());
    assert!(entries.iter().any(|entry| entry["provider"] == "claude"
        && entry["ok"] == true
        && !entry["windows"].as_array().unwrap().is_empty()));
    for (name, reason) in [
        ("unpaid", "billing_past_due"),
        ("expired", "auth_expired"),
        ("disabled", "organization_disabled"),
        ("unknown", "unknown"),
    ] {
        let entry = entries
            .iter()
            .find(|entry| entry["account"] == name)
            .expect("failed account");
        assert_eq!(entry["ok"], false);
        assert_eq!(entry["reason_code"], reason);
        assert_eq!(entry["windows"], json!([]));
    }
    assert!(!body.to_string().contains("SECRET-MARKER"));
}

#[test]
fn usage_v1_keeps_healthy_codex_and_claude_when_other_accounts_fail() {
    let (tmp, stubs) = setup();
    stubs.answer("claude-diag", &fixture("claude-diag-mixed.json"), 1);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    let since = now_epoch();

    let body = serve.usage("/usage/v1");
    let providers = body["data"]["usage"]["providers"].as_array().unwrap();

    assert_eq!(providers.len(), 7);
    assert_eq!(providers[0]["account"], "alpha");
    assert_eq!(providers[0]["ok"], true);
    assert_eq!(providers[1]["account"], "bravo");
    assert_eq!(providers[1]["ok"], false);
    assert_eq!(providers[3]["account"], "alpha");
    assert_eq!(providers[3]["ok"], true);
    assert_eq!(providers[3]["windows"].as_array().unwrap().len(), 2);
    assert_eq!(providers[4]["account"], "bravo");
    assert_eq!(providers[4]["ok"], false);
    assert_eq!(providers[4]["reason_code"], "auth_expired");
    assert_eq!(providers[5]["account"], "charlie");
    assert_eq!(providers[5]["ok"], false);
    assert_eq!(providers[5]["reason_code"], "unknown");
    assert_eq!(providers[6]["account"], "delta");
    assert_eq!(providers[6]["ok"], true);
    assert_eq!(providers[6]["stale"], true);
    assert_eq!(providers[6]["updated_at"], Value::Null);
    assert_eq!(providers[6]["windows"], json!([]));
    assert_eq!(
        providers[6]["note"],
        "Showing last known Claude usage (live fetch is failing)."
    );
    assert_eq!(providers[3]["plan"], "max");
    assert_eq!(
        providers[4]["error"],
        "Your Claude sign-in has expired. Sign in again."
    );
    assert!(
        providers[5]["error"]
            .as_str()
            .unwrap()
            .contains("unavailable")
    );
    for index in [0, 2, 3] {
        let updated_at = providers[index]["updated_at"]
            .as_i64()
            .expect("healthy timestamp");
        assert!((since - 1..=now_epoch() + 1).contains(&updated_at));
    }
    assert_eq!(
        stubs.calls("claude-cli", "diag"),
        vec!["diag rate-limits --async --format json --jobs 16"]
    );
    assert!(!body.to_string().contains("SECRET-MARKER"));
}

#[test]
fn usage_v1_reports_fixed_reason_codes_when_a_provider_is_unavailable() {
    let (tmp, stubs) = setup();
    stubs.answer("codex-diag", &fixture("codex-diag-failed.json"), 1);
    stubs.answer("claude-diag", &fixture("claude-diag-signed-out.json"), 1);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);

    let body = serve.usage("/usage/v1");

    let providers = body["data"]["usage"]["providers"].as_array().unwrap();
    let claude = providers
        .iter()
        .find(|entry| entry["provider"] == "claude")
        .unwrap();
    assert_eq!(claude["account"], "alpha");
    assert_eq!(claude["ok"], false);
    assert_eq!(claude["reason_code"], "auth_required");
    assert_eq!(claude["note"], "Sign in to Claude to view usage.");
}

#[test]
fn usage_v1_reports_provider_unavailable_when_claude_helper_has_no_account_results() {
    let (tmp, stubs) = setup();
    stubs.answer("codex-diag", &fixture("codex-diag-failed.json"), 1);
    stubs.answer("claude-diag", &json!({}), 1);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);

    let body = serve.usage("/usage/v1");

    assert_eq!(
        body["data"]["usage"]["providers"],
        fixture("edge-usage-providers-unavailable.json")
    );
}

#[test]
fn usage_v1_serves_the_cached_snapshot_until_a_refresh_is_forced() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);

    let first = serve.usage("/usage/v1");
    let second = serve.usage("/usage/v1");
    assert_eq!(first, second);
    assert_eq!(stubs.calls("codex-cli", "diag").len(), 1);
    assert_eq!(stubs.calls("claude-cli", "diag").len(), 1);

    stubs.answer("codex-diag", &diag_with_alpha_credits(1), 0);
    let forced = serve.usage("/usage/v1?refresh=1");
    assert_eq!(stubs.calls("codex-cli", "diag").len(), 2);
    assert_eq!(stubs.calls("claude-cli", "diag").len(), 2);
    assert_eq!(forced["data"]["usage"]["providers"][0]["stale"], false);
    assert_eq!(alpha_credits(&forced), 1);
}

fn claude_entries(body: &Value) -> Vec<&Value> {
    body["data"]["usage"]["providers"]
        .as_array()
        .expect("usage providers")
        .iter()
        .filter(|entry| entry["provider"] == "claude")
        .collect()
}

#[test]
fn usage_v1_claude_concurrent_readers_share_one_refresh() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);
    let hold = stubs.dir.join("claude-diag.hold");
    fs::write(&hold, "").expect("hold");

    let (first, second) = thread::scope(|scope| {
        let first = scope.spawn(|| serve.usage("/usage/v1"));
        stubs.wait_for_calls("claude-cli", "diag", 1);
        let second = scope.spawn(|| serve.usage("/usage/v1?refresh=1"));
        // Keep the refresh in flight while the forced read is admitted.
        thread::sleep(Duration::from_millis(300));
        fs::remove_file(&hold).expect("release hold");
        (
            first.join().expect("first read"),
            second.join().expect("second read"),
        )
    });

    assert_eq!(stubs.calls("claude-cli", "diag").len(), 1);
    assert_eq!(claude_entries(&first), claude_entries(&second));
    assert_eq!(claude_entries(&second)[0]["stale"], false);
}

#[test]
fn usage_v1_claude_rate_limit_deadline_blocks_every_reader() {
    let (tmp, stubs) = setup();
    let backoff_until = now_epoch() + 600;
    let mut diag = fixture("claude-diag-all.json");
    diag["ok"] = json!(false);
    diag["results"] = json!([{
        "provider": "claude",
        "name": "alpha",
        "target_file": "alpha.json",
        "status": "error",
        "ok": false,
        "source": "network",
        "reason_code": "rate_limited",
        "backoff_until": backoff_until,
        "error": { "code": "request-failed", "message": "usage request failed" }
    }]);
    stubs.answer("claude-diag", &diag, 1);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);

    serve.usage("/usage/v1");
    stubs.answer("claude-diag", &fixture("claude-diag-all.json"), 0);
    let forced = serve.usage("/usage/v1?refresh=1");

    assert_eq!(stubs.calls("claude-cli", "diag").len(), 1);
    let claude = claude_entries(&forced);
    assert_eq!(claude.len(), 1);
    assert_eq!(claude[0]["ok"], false);
    assert_eq!(claude[0]["reason_code"], "rate_limited");
    assert_eq!(claude[0]["backoff_until"], backoff_until);
}

/// The Claude diag answer with a `limit_resets` block for its one account.
fn claude_diag_with_resets(limit_resets: Value, checked_at: i64) -> Value {
    let mut diag = fixture("claude-diag-all.json");
    diag["results"][0]["limit_resets"] = limit_resets;
    diag["results"][0]["limit_resets_checked_at"] = json!(checked_at);
    diag
}

/// Both programs as `claude-cli` normalizes them, with one granted reset.
fn one_grant() -> Value {
    json!({
        "juniper_tide": {
            "available": false,
            "eligible": false,
            "ineligible_reason": "not_at_wall",
            "arm": null,
            "resets_per_week": 1,
            "next_available_at": null,
            "weekly_resets_at": null
        },
        "cedar_ember": {
            "available": true,
            "eligible": true,
            "ineligible_reason": null,
            "at_limit": true,
            "exhausted": ["five_hour"],
            "next_grant_id": "grant_a",
            "grants": [{
                "id": "grant_a",
                "label": "Welcome reset",
                "resets_left": 1,
                "resets_total": 2,
                "starts_at": 1788220800,
                "ends_at": 1791763200,
                "clears": ["five_hour", "seven_day"],
                "paused": false,
                "usable_now": true,
                "use_requires_limit": true
            }],
            "cooldown_until": null,
            "weekly_resets_at": 1791334800
        }
    })
}

/// The block serve returns for `one_grant`.
fn one_grant_served() -> Value {
    json!({
        "juniper_tide": {
            "available": false,
            "ineligible_reason": "not_at_wall",
            "resets_per_week": 1,
            "next_available_at": null,
            "weekly_resets_at": null
        },
        "cedar_ember": {
            "available": true,
            "ineligible_reason": null,
            "grants": [{
                "label": "Welcome reset",
                "resets_total": 2,
                "resets_left": 1,
                "starts_at": 1788220800,
                "ends_at": 1791763200,
                "clears": ["five_hour", "seven_day"],
                "usable_now": true
            }],
            "cooldown_until": null,
            "weekly_resets_at": 1791334800
        }
    })
}

#[test]
fn usage_v1_claude_entry_carries_the_limit_resets_without_grant_ids() {
    let (tmp, stubs) = setup();
    // Not older than the read that serve is about to do.
    let checked_at = now_epoch() + 60;
    stubs.answer(
        "claude-diag",
        &claude_diag_with_resets(one_grant(), checked_at),
        0,
    );
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);

    let body = serve.usage("/usage/v1");
    let claude = claude_entries(&body);
    assert_eq!(claude[0]["limit_resets"], one_grant_served());
    assert_eq!(claude[0]["windows"].as_array().unwrap().len(), 2);
    assert!(claude[0].get("limit_resets_stale").is_none());
    assert!(claude[0].get("limit_resets_checked_at").is_none());
    let text = body.to_string();
    assert!(!text.contains("grant_a"), "{text}");
    assert!(!text.contains("next_grant_id"), "{text}");
}

#[test]
fn usage_v1_claude_limit_resets_older_than_the_read_are_stale() {
    let (tmp, stubs) = setup();
    let checked_at = now_epoch() - 30;
    stubs.answer(
        "claude-diag",
        &claude_diag_with_resets(one_grant(), checked_at),
        0,
    );
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);

    let body = serve.usage("/usage/v1");
    let claude = claude_entries(&body);
    assert_eq!(claude[0]["limit_resets"], one_grant_served());
    assert_eq!(claude[0]["limit_resets_stale"], true);
    assert_eq!(claude[0]["limit_resets_checked_at"], checked_at);
    // The windows keep their own freshness.
    assert_eq!(claude[0]["stale"], false);
}

#[test]
fn usage_v1_claude_entry_has_no_limit_resets_when_the_diag_has_none() {
    for limit_resets in [None, Some(Value::Null), Some(json!("SECRET-MARKER"))] {
        let (tmp, stubs) = setup();
        let mut diag = fixture("claude-diag-all.json");
        if let Some(limit_resets) = limit_resets {
            diag = claude_diag_with_resets(limit_resets, now_epoch() - 30);
        }
        stubs.answer("claude-diag", &diag, 0);
        let serve = Serve::spawn(tmp.path(), &stubs, &[]);

        let body = serve.usage("/usage/v1");
        let claude = claude_entries(&body);
        assert_eq!(claude[0]["ok"], true);
        for field in [
            "limit_resets",
            "limit_resets_stale",
            "limit_resets_checked_at",
        ] {
            assert!(claude[0].get(field).is_none(), "{field}: {body}");
        }
    }
}

#[test]
fn usage_v1_claude_malformed_reset_program_is_null_and_changes_nothing_else() {
    for (broken, intact) in [
        ("juniper_tide", "cedar_ember"),
        ("cedar_ember", "juniper_tide"),
    ] {
        let (tmp, stubs) = setup();
        let mut resets = one_grant();
        resets[broken] = json!(["SECRET-MARKER"]);
        stubs.answer(
            "claude-diag",
            &claude_diag_with_resets(resets, now_epoch() + 60),
            0,
        );
        let serve = Serve::spawn(tmp.path(), &stubs, &[]);

        let body = serve.usage("/usage/v1");
        let claude = claude_entries(&body);
        assert_eq!(claude[0]["limit_resets"][broken], Value::Null);
        assert!(claude[0]["limit_resets"].get(broken).is_some(), "{body}");
        assert_eq!(
            claude[0]["limit_resets"][intact],
            one_grant_served()[intact]
        );
        assert_eq!(claude[0]["ok"], true);
        assert_eq!(claude[0]["stale"], false);
        assert_eq!(claude[0]["windows"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn usage_v1_claude_failed_refresh_keeps_the_last_good_limit_resets_as_stale() {
    let one_account_fails = {
        let mut diag = fixture("claude-diag-all.json");
        diag["ok"] = json!(false);
        diag["results"] = json!([{
            "provider": "claude",
            "name": "alpha",
            "status": "error",
            "ok": false,
            "source": "network",
            "reason_code": "timeout"
        }]);
        diag
    };
    for (failure, account_ok) in [(json!({}), true), (one_account_fails, false)] {
        let (tmp, stubs) = setup();
        let checked_at = now_epoch() + 60;
        stubs.answer(
            "claude-diag",
            &claude_diag_with_resets(one_grant(), checked_at),
            0,
        );
        let serve = Serve::spawn(tmp.path(), &stubs, &[]);
        let body = serve.usage("/usage/v1");
        assert_eq!(
            claude_entries(&body)[0]["limit_resets"],
            one_grant_served(),
            "{body}"
        );

        stubs.answer("claude-diag", &failure, 1);
        let body = serve.usage("/usage/v1?refresh=1");
        let claude = claude_entries(&body);
        assert_eq!(stubs.calls("claude-cli", "diag").len(), 2);
        assert_eq!(claude.len(), 1);
        assert_eq!(claude[0]["account"], "alpha");
        assert_eq!(claude[0]["ok"], account_ok);
        assert_eq!(claude[0]["limit_resets"], one_grant_served(), "{body}");
        assert_eq!(claude[0]["limit_resets_stale"], true);
        assert_eq!(claude[0]["limit_resets_checked_at"], checked_at);
    }
}

#[test]
fn usage_v1_claude_unavailable_source_does_not_loop_on_forced_reads() {
    let (tmp, stubs) = setup();
    stubs.answer("claude-diag", &json!({}), 1);
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);

    for path in ["/usage/v1", "/usage/v1?refresh=1", "/usage/v1?refresh=1"] {
        let body = serve.usage(path);
        let claude = claude_entries(&body);
        assert_eq!(claude.len(), 1, "{path}");
        assert_eq!(claude[0]["ok"], false, "{path}");
    }
    assert_eq!(stubs.calls("claude-cli", "diag").len(), 1);
}

#[test]
fn usage_v1_forced_refresh_waits_for_a_run_that_starts_after_the_request() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(
        tmp.path(),
        &stubs,
        &[("AGENT_SESSION_USAGE_V1_REFRESH_SECONDS", "1")],
    );
    serve.usage("/usage/v1");

    // A background refresh starts with the old answer and stays running, held
    // by the stub, while the answer changes and a forced read arrives.
    let hold = stubs.dir.join("codex-diag.hold");
    fs::write(&hold, "").expect("hold");
    stubs.answer("codex-diag", &diag_with_alpha_credits(5), 0);
    // The cache goes stale only after the one-second refresh interval.
    thread::sleep(Duration::from_millis(1100));
    serve.usage("/usage/v1");
    stubs.wait_for_calls("codex-cli", "diag", 2);
    stubs.answer("codex-diag", &diag_with_alpha_credits(1), 0);

    let forced = thread::scope(|scope| {
        let forced = scope.spawn(|| serve.usage("/usage/v1?refresh=1"));
        // The forced read cannot finish while the held run is in flight; give
        // the request time to arrive before releasing that run.
        thread::sleep(Duration::from_millis(300));
        fs::remove_file(&hold).expect("release hold");
        forced.join().expect("forced read")
    });
    assert_eq!(alpha_credits(&forced), 1, "{forced}");
    assert_eq!(forced["data"]["usage"]["providers"][0]["stale"], false);
    assert_eq!(stubs.calls("codex-cli", "diag").len(), 3);
}

#[test]
fn usage_v1_serves_the_last_good_snapshot_while_a_stale_cache_refreshes() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(
        tmp.path(),
        &stubs,
        &[("AGENT_SESSION_USAGE_V1_REFRESH_SECONDS", "1")],
    );
    serve.usage("/usage/v1");

    // The next refresh is held by the stub and then fails outright.
    let hold = stubs.dir.join("codex-diag.hold");
    fs::write(&hold, "").expect("hold");
    stubs.answer("codex-diag", &json!({}), 1);
    // The cache goes stale only after the one-second refresh interval.
    thread::sleep(Duration::from_millis(1100));

    let refreshing = serve.usage("/usage/v1");
    let alpha = &refreshing["data"]["usage"]["providers"][0];
    assert_eq!(alpha["account"], "alpha");
    assert_eq!(alpha["stale"], true);
    assert_eq!(alpha["windows"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        alpha["note"],
        "Refreshing Codex usage; showing the last completed result."
    );
    // An account that already failed keeps its own failure unchanged.
    assert_eq!(refreshing["data"]["usage"]["providers"][1]["stale"], false);

    fs::remove_file(&hold).expect("release hold");
    stubs.wait_for_calls("codex-cli", "diag", 2);
    let deadline = Instant::now() + Duration::from_secs(10);
    let backoff = loop {
        let body = serve.usage("/usage/v1");
        let note = body["data"]["usage"]["providers"][0]["note"].clone();
        if note != "Refreshing Codex usage; showing the last completed result." {
            break body;
        }
        assert!(Instant::now() < deadline, "refresh never completed");
        thread::sleep(Duration::from_millis(50));
    };
    let alpha = &backoff["data"]["usage"]["providers"][0];
    assert_eq!(alpha["stale"], true);
    assert_eq!(alpha["windows"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        alpha["note"],
        "Codex usage refresh failed; showing the last completed result until retry."
    );
}

#[test]
fn codex_reset_is_disabled_without_an_allowlist() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(tmp.path(), &stubs, &[]);

    let (status, body) = serve.post(
        "/codex/reset/v1",
        Some(TOKEN),
        &json!({ "account": "alpha", "idempotency_key": RESET_KEY }),
    );
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("codex-reset-not-configured"), "{body}");
    assert!(stubs.calls("codex-cli", "account").is_empty());
}

#[test]
fn codex_reset_rejects_unauthorized_unlisted_and_malformed_requests() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(
        tmp.path(),
        &stubs,
        &[("AGENT_SESSION_CODEX_RESET_ACCOUNTS", "alpha, charlie")],
    );
    let valid = json!({ "account": "alpha", "idempotency_key": RESET_KEY });

    let (status, _) = serve.post("/codex/reset/v1", None, &valid);
    assert_eq!(status, 401);
    let (status, _) = serve.post("/codex/reset/v1", Some("wrong-token"), &valid);
    assert_eq!(status, 401);

    for (body, expected) in [
        (json!({ "account": "alpha" }), 422),
        (
            json!({ "account": "alpha", "idempotency_key": "not-a-uuid" }),
            422,
        ),
        (
            json!({ "account": "alpha", "idempotency_key": RESET_KEY.to_uppercase() }),
            422,
        ),
        (
            json!({ "account": "alpha", "idempotency_key": RESET_KEY, "extra": true }),
            422,
        ),
        (
            json!({ "account": "../alpha", "idempotency_key": RESET_KEY }),
            422,
        ),
        (
            json!({ "account": "bravo", "idempotency_key": RESET_KEY }),
            403,
        ),
    ] {
        let (status, text) = serve.post("/codex/reset/v1", Some(TOKEN), &body);
        assert_eq!(status, expected, "{body} -> {text}");
        assert_no_secret(&text);
    }
    assert!(stubs.calls("codex-cli", "account").is_empty());
}

#[test]
fn codex_reset_consumes_one_credit_and_returns_the_refreshed_usage() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(
        tmp.path(),
        &stubs,
        &[("AGENT_SESSION_CODEX_RESET_ACCOUNTS", "alpha charlie")],
    );
    serve.usage("/usage/v1");
    assert_eq!(stubs.calls("codex-cli", "diag").len(), 1);

    stubs.answer("codex-diag", &diag_with_alpha_credits(1), 0);
    let request = json!({ "account": "alpha", "idempotency_key": RESET_KEY });
    let (status, text) = serve.post("/codex/reset/v1", Some(TOKEN), &request);
    assert_eq!(status, 200, "{text}");
    assert_no_secret(&text);
    let body: Value = serde_json::from_str(&text).expect("reset json");
    let expected = fixture("edge-codex-reset.json");
    for key in ["schema_version", "outcome", "windows_reset"] {
        assert_eq!(body[key], expected[key], "{key}");
    }
    assert_eq!(
        stubs.calls("codex-cli", "account"),
        vec![format!(
            "account reset-rate-limits --yes --idempotency-key {RESET_KEY} --format json alpha.json"
        )]
    );
    // The reset forces a Codex refresh and returns that snapshot.
    assert_eq!(stubs.calls("codex-cli", "diag").len(), 2);
    assert_eq!(
        body["usage"]["schema_version"],
        "agent-session.provider-usage.v1"
    );
    assert_eq!(body["usage"]["providers"][0]["account"], "alpha");
    assert_eq!(
        body["usage"]["providers"][0]["reset_credits"]["available_count"],
        1
    );
    assert_eq!(body["replayed"], false);

    // A retry with the same key replays the recorded outcome without a second
    // redemption; the same key for another account is a conflict.
    let (status, text) = serve.post("/codex/reset/v1", Some(TOKEN), &request);
    assert_eq!(status, 200, "{text}");
    let replay: Value = serde_json::from_str(&text).expect("replay json");
    assert_eq!(replay["outcome"], "reset");
    assert_eq!(replay["windows_reset"], 2);
    assert_eq!(replay["replayed"], true);
    assert_eq!(stubs.calls("codex-cli", "account").len(), 1);
    // A replay serves the cached snapshot instead of forcing another refresh.
    assert_eq!(stubs.calls("codex-cli", "diag").len(), 2);

    let (status, text) = serve.post(
        "/codex/reset/v1",
        Some(TOKEN),
        &json!({ "account": "charlie", "idempotency_key": RESET_KEY }),
    );
    assert_eq!(status, 409, "{text}");
    assert!(text.contains("idempotency-key-reused"), "{text}");
    assert_eq!(stubs.calls("codex-cli", "account").len(), 1);
}

#[test]
fn codex_reset_failure_is_not_recorded_so_the_same_key_can_retry() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(
        tmp.path(),
        &stubs,
        &[("AGENT_SESSION_CODEX_RESET_ACCOUNTS", "alpha")],
    );
    stubs.answer(
        "codex-reset",
        &json!({
            "schema_version": "codex-cli.account.reset-rate-limits.v1",
            "command": "account reset-rate-limits",
            "ok": false,
            "error": { "code": "request-failed", "message": "failed for /srv/SECRET-MARKER/alpha.json" }
        }),
        1,
    );
    let request = json!({ "account": "alpha", "idempotency_key": OTHER_KEY });

    let (status, text) = serve.post("/codex/reset/v1", Some(TOKEN), &request);
    assert_eq!(status, 502, "{text}");
    assert!(text.contains("codex-reset-failed"), "{text}");
    assert_no_secret(&text);

    stubs.answer("codex-reset", &fixture("codex-reset-cli.json"), 0);
    let (status, text) = serve.post("/codex/reset/v1", Some(TOKEN), &request);
    assert_eq!(status, 200, "{text}");
    assert_eq!(stubs.calls("codex-cli", "account").len(), 2);
}

fn reset_serve(tmp: &tempfile::TempDir, stubs: &Stubs) -> Serve {
    Serve::spawn(
        tmp.path(),
        stubs,
        &[("AGENT_SESSION_CODEX_RESET_ACCOUNTS", "alpha")],
    )
}

#[test]
fn concurrent_same_key_resets_redeem_once() {
    let (tmp, stubs) = setup();
    let serve = reset_serve(&tmp, &stubs);
    serve.usage("/usage/v1");
    fs::write(stubs.dir.join("codex-reset.delay"), "1").expect("delay");
    let request = json!({ "account": "alpha", "idempotency_key": RESET_KEY });

    let replays: Vec<bool> = thread::scope(|scope| {
        let posts: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| {
                    let (status, text) = serve.post("/codex/reset/v1", Some(TOKEN), &request);
                    assert_eq!(status, 200, "{text}");
                    let body: Value = serde_json::from_str(&text).expect("reset json");
                    body["replayed"].as_bool().expect("replayed flag")
                })
            })
            .collect();
        posts
            .into_iter()
            .map(|post| post.join().expect("post"))
            .collect()
    });

    assert_eq!(replays.iter().filter(|replayed| **replayed).count(), 1);
    assert_eq!(stubs.calls("codex-cli", "account").len(), 1);
}

#[test]
fn a_disconnected_reset_still_finishes_and_is_replayed() {
    let (tmp, stubs) = setup();
    let serve = reset_serve(&tmp, &stubs);
    serve.usage("/usage/v1");
    fs::write(stubs.dir.join("codex-reset.delay"), "2").expect("delay");
    stubs.answer("codex-diag", &diag_with_alpha_credits(1), 0);
    let request = json!({ "account": "alpha", "idempotency_key": RESET_KEY });

    let impatient = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(300))
        .build()
        .expect("client");
    assert!(
        serve
            .post_with(impatient, "/codex/reset/v1", Some(TOKEN), &request)
            .is_err(),
        "the first request should time out while the reset runs"
    );

    let (status, text) = serve.post("/codex/reset/v1", Some(TOKEN), &request);
    assert_eq!(status, 200, "{text}");
    let body: Value = serde_json::from_str(&text).expect("reset json");
    assert_eq!(body["replayed"], true);
    assert_eq!(stubs.calls("codex-cli", "account").len(), 1);
    // The recorded reset invalidated the cache, so the replay never serves the
    // pre-reset numbers as fresh.
    let alpha = &body["usage"]["providers"][0];
    assert!(
        alpha["stale"] == true || alpha["reset_credits"]["available_count"] == 1,
        "{alpha}"
    );
}

#[test]
fn a_reset_answers_within_its_budget_when_the_refresh_is_slow() {
    let (tmp, stubs) = setup();
    let serve = reset_serve(&tmp, &stubs);
    serve.usage("/usage/v1");
    fs::write(stubs.dir.join("codex-diag.delay"), "8").expect("delay");
    let request = json!({ "account": "alpha", "idempotency_key": RESET_KEY });

    let started = Instant::now();
    let (status, text) = serve.post("/codex/reset/v1", Some(TOKEN), &request);
    let elapsed = started.elapsed();

    assert_eq!(status, 200, "{text}");
    assert!(
        elapsed < Duration::from_millis(7500),
        "reset took {elapsed:?}"
    );
    let body: Value = serde_json::from_str(&text).expect("reset json");
    assert_eq!(body["outcome"], "reset");
    let alpha = &body["usage"]["providers"][0];
    assert_eq!(alpha["stale"], true);
    assert_eq!(
        alpha["note"],
        "Refreshing Codex usage; showing the last completed result."
    );
}

fn claude_reset_serve(tmp: &tempfile::TempDir, stubs: &Stubs) -> Serve {
    Serve::spawn(
        tmp.path(),
        stubs,
        &[
            ("AGENT_SESSION_CLAUDE_RESET_ACCOUNTS", "alpha, charlie"),
            ("AGENT_SESSION_CODEX_RESET_ACCOUNTS", "alpha"),
            // An operator override must not let the CLI outlive serve's kill.
            ("CLAUDE_RATE_LIMITS_RESET_MAX_TIME_SECONDS", "120"),
        ],
    )
}

fn claude_request(account: &str, program: &str, key: &str) -> Value {
    json!({ "account": account, "program": program, "idempotency_key": key })
}

#[test]
fn claude_reset_is_disabled_without_an_allowlist() {
    let (tmp, stubs) = setup();
    let serve = Serve::spawn(
        tmp.path(),
        &stubs,
        &[("AGENT_SESSION_CODEX_RESET_ACCOUNTS", "alpha")],
    );

    let (status, body) = serve.post(
        "/claude/reset/v1",
        Some(TOKEN),
        &claude_request("alpha", "cedar_ember", RESET_KEY),
    );
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("claude-reset-not-configured"), "{body}");
    assert!(stubs.calls("claude-cli", "auth").is_empty());
}

#[test]
fn claude_reset_rejects_unauthorized_unlisted_and_malformed_requests() {
    let (tmp, stubs) = setup();
    let serve = claude_reset_serve(&tmp, &stubs);
    let valid = claude_request("alpha", "juniper_tide", RESET_KEY);

    let (status, _) = serve.post("/claude/reset/v1", None, &valid);
    assert_eq!(status, 401);
    let (status, _) = serve.post("/claude/reset/v1", Some("wrong-token"), &valid);
    assert_eq!(status, 401);

    for (body, expected) in [
        (
            json!({ "account": "alpha", "idempotency_key": RESET_KEY }),
            422,
        ),
        (claude_request("alpha", "free_lunch", RESET_KEY), 422),
        (claude_request("alpha", "JUNIPER_TIDE", RESET_KEY), 422),
        (claude_request("alpha", "juniper_tide", "not-a-uuid"), 422),
        (
            claude_request("alpha", "juniper_tide", &RESET_KEY.to_uppercase()),
            422,
        ),
        (claude_request("../alpha", "juniper_tide", RESET_KEY), 422),
        (
            json!({ "account": "alpha", "program": "juniper_tide", "idempotency_key": RESET_KEY, "extra": 1 }),
            422,
        ),
        (
            json!({ "account": "alpha", "program": 1, "idempotency_key": RESET_KEY }),
            422,
        ),
        (claude_request("bravo", "juniper_tide", RESET_KEY), 403),
    ] {
        let (status, text) = serve.post("/claude/reset/v1", Some(TOKEN), &body);
        assert_eq!(status, expected, "{body} -> {text}");
        assert_no_secret(&text);
    }
    assert!(stubs.calls("claude-cli", "auth").is_empty());
}

#[test]
fn claude_reset_redeems_once_and_replays_the_recorded_outcome() {
    let (tmp, stubs) = setup();
    let serve = claude_reset_serve(&tmp, &stubs);
    serve.usage("/usage/v1");
    assert_eq!(stubs.calls("claude-cli", "diag").len(), 1);
    let request = claude_request("alpha", "cedar_ember", RESET_KEY);

    let (status, text) = serve.post("/claude/reset/v1", Some(TOKEN), &request);
    assert_eq!(status, 200, "{text}");
    assert_no_secret(&text);
    let body: Value = serde_json::from_str(&text).expect("reset json");
    assert_eq!(body, fixture("edge-claude-reset.json"));
    assert_eq!(
        stubs.calls("claude-cli", "auth"),
        vec![format!(
            "auth reset-rate-limits --yes --program cedar_ember --request-id {RESET_KEY} --format json alpha"
        )]
    );
    // A recorded reset refreshes the Claude usage slot.
    stubs.wait_for_calls("claude-cli", "diag", 2);

    // Same key, account, and program: replay without a second redemption.
    let (status, text) = serve.post("/claude/reset/v1", Some(TOKEN), &request);
    assert_eq!(status, 200, "{text}");
    let replay: Value = serde_json::from_str(&text).expect("replay json");
    let mut expected = fixture("edge-claude-reset.json");
    expected["replayed"] = json!(true);
    assert_eq!(replay, expected);
    assert_eq!(stubs.calls("claude-cli", "auth").len(), 1);

    // The same key for another program or account is a conflict.
    for other in [
        claude_request("alpha", "juniper_tide", RESET_KEY),
        claude_request("charlie", "cedar_ember", RESET_KEY),
    ] {
        let (status, text) = serve.post("/claude/reset/v1", Some(TOKEN), &other);
        assert_eq!(status, 409, "{text}");
        assert!(text.contains("idempotency-key-reused"), "{text}");
    }
    assert_eq!(stubs.calls("claude-cli", "auth").len(), 1);
    // serve bounds the CLI's status read and POST inside its own kill deadline.
    let env_log = fs::read_to_string(stubs.dir.join("claude-cli.env.log")).expect("env log");
    assert!(env_log.contains("timeouts post=25 status=5"), "{env_log}");

    // Codex and Claude keep separate replay records: the same key is a fresh
    // Codex redemption, not a Claude replay or a conflict.
    let (status, text) = serve.post(
        "/codex/reset/v1",
        Some(TOKEN),
        &json!({ "account": "alpha", "idempotency_key": RESET_KEY }),
    );
    assert_eq!(status, 200, "{text}");
    let codex: Value = serde_json::from_str(&text).expect("codex reset json");
    assert_eq!(codex["replayed"], json!(false), "{text}");
    assert_eq!(stubs.calls("codex-cli", "account").len(), 1);
}

#[test]
fn claude_reset_reports_an_unavailable_program_without_posting() {
    let (tmp, stubs) = setup();
    let serve = claude_reset_serve(&tmp, &stubs);
    stubs.answer(
        "claude-reset",
        &json!({
            "schema_version": "claude-cli.auth.reset-rate-limits.v1",
            "command": "auth reset-rate-limits",
            "ok": true,
            "result": {
                "provider": "claude", "program": "juniper_tide", "outcome": "unavailable",
                "posted": false, "reason": "not_at_wall", "resets_left": null,
                "next_available_at": null, "cooldown_until": null, "weekly_resets_at": null
            }
        }),
        0,
    );

    let (status, text) = serve.post(
        "/claude/reset/v1",
        Some(TOKEN),
        &claude_request("charlie", "juniper_tide", OTHER_KEY),
    );
    assert_eq!(status, 200, "{text}");
    let body: Value = serde_json::from_str(&text).expect("reset json");
    assert_eq!(
        body,
        json!({
            "schema_version": "agent-console.claude-limit-reset.v1",
            "program": "juniper_tide",
            "outcome": "unavailable",
            "posted": false,
            "reason": "not_at_wall",
            "resets_left": null,
            "next_available_at": null,
            "cooldown_until": null,
            "weekly_resets_at": null,
            "replayed": false,
            "machine": MACHINE
        })
    );
}

#[test]
fn claude_reset_failure_surfaces_a_safe_cli_code_and_is_not_recorded() {
    let (tmp, stubs) = setup();
    let serve = claude_reset_serve(&tmp, &stubs);
    let request = claude_request("alpha", "cedar_ember", OTHER_KEY);

    for (cli_code, reason, retryable, expected_code) in [
        (
            "provider-unavailable",
            Some("rate_limited"),
            true,
            Some("provider-unavailable"),
        ),
        (
            "claude-auth-required",
            Some("auth_expired"),
            false,
            Some("claude-auth-required"),
        ),
        ("SECRET-MARKER-code", None, false, None),
    ] {
        stubs.answer(
            "claude-reset",
            &json!({
                "schema_version": "claude-cli.auth.reset-rate-limits.v1",
                "command": "auth reset-rate-limits",
                "ok": false,
                "error": {
                    "code": cli_code,
                    "message": "failed for /srv/SECRET-MARKER/alpha.json",
                    "details": { "retryable": retryable, "reason_code": reason }
                }
            }),
            3,
        );
        let (status, text) = serve.post("/claude/reset/v1", Some(TOKEN), &request);
        assert_eq!(status, 502, "{text}");
        assert_no_secret(&text);
        let body: Value = serde_json::from_str(&text).expect("error json");
        assert_eq!(body["ok"], false);
        assert_eq!(body["error"]["code"], "claude-reset-failed");
        match expected_code {
            Some(code) => assert_eq!(
                body["error"]["details"],
                json!({ "cli_code": code, "reason_code": reason, "retryable": retryable })
            ),
            None => assert!(body["error"].get("details").is_none(), "{body}"),
        }
    }

    for invalid in [
        json!({ "ok": true, "result": { "outcome": "reset" } }),
        {
            let mut body = fixture("claude-reset-cli.json");
            body["result"]["outcome"] = json!("consumed");
            body
        },
        {
            let mut body = fixture("claude-reset-cli.json");
            body["result"]["program"] = json!("juniper_tide");
            body
        },
        {
            let mut body = fixture("claude-reset-cli.json");
            body["result"]["reason"] = json!("Free Text SECRET-MARKER");
            body
        },
    ] {
        stubs.answer("claude-reset", &invalid, 0);
        let (status, text) = serve.post("/claude/reset/v1", Some(TOKEN), &request);
        assert_eq!(status, 502, "{text}");
        assert!(text.contains("claude-reset-invalid-response"), "{text}");
        assert_no_secret(&text);
    }

    // Nothing failed was recorded, so the same key still runs.
    stubs.answer("claude-reset", &fixture("claude-reset-cli.json"), 0);
    let (status, text) = serve.post("/claude/reset/v1", Some(TOKEN), &request);
    assert_eq!(status, 200, "{text}");
    assert_eq!(stubs.calls("claude-cli", "auth").len(), 8);
}

#[test]
fn a_disconnected_claude_reset_still_finishes_and_is_replayed() {
    let (tmp, stubs) = setup();
    let serve = claude_reset_serve(&tmp, &stubs);
    fs::write(stubs.dir.join("claude-reset.delay"), "2").expect("delay");
    let request = claude_request("alpha", "cedar_ember", RESET_KEY);

    let impatient = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(300))
        .build()
        .expect("client");
    assert!(
        serve
            .post_with(impatient, "/claude/reset/v1", Some(TOKEN), &request)
            .is_err(),
        "the first request should time out while the reset runs"
    );

    let (status, text) = serve.post("/claude/reset/v1", Some(TOKEN), &request);
    assert_eq!(status, 200, "{text}");
    let body: Value = serde_json::from_str(&text).expect("reset json");
    assert_eq!(body["replayed"], true);
    assert_eq!(body["outcome"], "reset");
    assert_eq!(stubs.calls("claude-cli", "auth").len(), 1);
}

//! Startup failures must cross the same create boundary as successful launches.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use pretty_assertions::{assert_eq, assert_ne};
use serde_json::Value;

#[path = "common/claude_env.rs"]
mod claude_env;
#[path = "common/serve_fixture.rs"]
mod serve_fixture;

struct Fixture {
    dir: nils_test_support::tempdir::ScopedTempDir,
    tmux: PathBuf,
    provider: PathBuf,
}

impl Fixture {
    fn new(body: &str) -> Self {
        let tmux_bin = nils_common::process::find_in_path("tmux")
            .expect("tmux is required for startup failure tests")
            .canonicalize()
            .expect("resolve parent tmux executable");
        Self::with_tmux(body, &tmux_bin)
    }

    fn with_tmux(body: &str, tmux_bin: &Path) -> Self {
        // The serve fixture also uses this directory as the app-server runtime root.
        let (dir, _) = nils_test_support::short_socket_path("socket");
        for name in ["repo", "home"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let tmux = dir.path().join("tmux");
        executable(
            &tmux,
            &format!(
                "#!/bin/sh\nexec {} -S {} \"$@\"\n",
                shell_words::quote(tmux_bin.to_str().expect("UTF-8 tmux executable path")),
                shell_words::quote(&dir.path().join("tmux.sock").to_string_lossy())
            ),
        );
        let provider = dir.path().join("provider");
        executable(&provider, &format!("#!/bin/sh\n{body}\n"));
        Self {
            dir,
            tmux,
            provider,
        }
    }

    fn command(&self) -> Command {
        let mut command =
            crate::claude_env::command(nils_test_support::bin::resolve("agent-session"));
        // No inherited session identity, account broker, or provider credentials.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("AGENT_SESSION_") {
                command.env_remove(key);
            }
        }
        command
            .env("HOME", self.dir.path().join("home"))
            .env("CODEX_HOME", self.dir.path().join("home"))
            .env("AGENT_HOME", self.dir.path().join("agent-home"))
            .env("XDG_STATE_HOME", self.dir.path().join("xdg-state"))
            .env_remove("CLAUDE_CONFIG_DIR")
            .args([
                "--state-dir",
                self.dir.path().join("state").to_str().unwrap(),
            ]);
        command
    }

    fn start_command(&self) -> Command {
        self.start_agent("codex")
    }

    fn start_agent(&self, agent: &str) -> Command {
        let mut command = self.command();
        command
            .args([
                "start",
                "--agent",
                agent,
                "--id",
                "startup-fixture",
                "--cwd",
            ])
            .arg(self.dir.path().join("repo"))
            .arg("--tmux-bin")
            .arg(&self.tmux)
            .arg("--agent-bin")
            .arg(&self.provider)
            .args(["--format", "json"])
            .stdin(Stdio::null());
        command
    }

    fn wait_for_exit(&self, agent: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while Command::new(&self.tmux)
            .args(["has-session", "-t", &format!("hs-{agent}-startup-fixture")])
            .output()
            .unwrap()
            .status
            .success()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "provider did not exit"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn start(&self) -> Output {
        self.start_command().output().unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = Command::new(&self.tmux).arg("kill-server").output();
    }
}

fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn startup_exit_returns_typed_failure_with_exit_code_and_redacted_stderr() {
    let fixture = Fixture::new(
        "printf '%s\\n' 'provider configuration unavailable token=fixture-secret' >&2\nexit 23",
    );
    let output = fixture.start();
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["ok"], false, "{body}");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(body["error"]["code"], "start-failed");
    let details = &body["error"]["details"];
    assert_eq!(details["reason"], "runtime-exited-during-startup");
    assert_eq!(details["provider_exit_code"], 23);
    assert_eq!(details["retryable"], true, "{details}");
    assert_eq!(details["startup"]["state"], "failed");
    assert!(
        details["stderr_tail"]
            .as_str()
            .unwrap()
            .contains("provider configuration unavailable")
    );
    assert!(!body.to_string().contains("fixture-secret"));
    assert!(
        !body
            .to_string()
            .contains(fixture.dir.path().to_str().unwrap())
    );
}

#[test]
fn exited_provider_is_detected_while_descendant_holds_stderr_open() {
    let fixture = Fixture::new("sleep 2 &\nprintf '%s\\n' 'startup stderr holder' >&2\nexit 23");
    let output = fixture
        .start_command()
        .env("AGENT_SESSION_CODEX_CAPTURE_TIMEOUT_MS", "250")
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["error"]["code"], "start-failed", "{body}");
    assert_eq!(body["error"]["details"]["provider_exit_code"], 23);
    assert_eq!(
        body["error"]["details"]["cleanup"]["state"], "completed",
        "{body}"
    );
    assert_eq!(body["error"]["details"]["retryable"], true);
}

#[test]
fn delayed_startup_exit_without_stderr_is_still_retryable() {
    let fixture = Fixture::new("sleep 3\nexit 1");
    let output = fixture
        .start_command()
        .env("AGENT_SESSION_CODEX_CAPTURE_TIMEOUT_MS", "30000")
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["error"]["code"], "start-failed", "{body}");
    assert_eq!(body["error"]["details"]["provider_exit_code"], 1);
    assert_eq!(body["error"]["details"]["retryable"], true);
}

#[test]
fn trust_prompt_fails_without_leaving_a_live_orphan() {
    let fixture = Fixture::new(
        "printf '%s\\n' 'Trust this folder?' '1. Yes, proceed' '2. No, exit'\nsleep 60",
    );
    let output = fixture
        .start_command()
        .args(["--prompt", "synthetic initial task"])
        .output()
        .unwrap();
    let receipt = fixture
        .dir
        .path()
        .join("state/sessions/startup-fixture/initial-prompt.json");
    if receipt.exists() {
        let value: Value = serde_json::from_slice(&fs::read(receipt).unwrap()).unwrap();
        assert_eq!(value["state"], "prepared");
    }
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["error"]["code"], "start-failed", "{body}");
    let details = &body["error"]["details"];
    assert_eq!(details["reason"], "startup-trust-required");
    assert_eq!(details["next_action"], "configure_provider_trust");
    assert_eq!(details["startup"]["state"], "failed");
    assert_eq!(details["cleanup"]["state"], "completed");
    assert_eq!(details["retryable"], false);
    let live = Command::new(&fixture.tmux)
        .args(["has-session", "-t", "hs-codex-startup-fixture"])
        .output()
        .unwrap();
    assert!(
        !live.status.success(),
        "startup prompt must not leave a live orphan"
    );
}

struct Daemon(std::process::Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn startup_fixture_uses_parent_tmux_with_isolated_path() {
    let parent_bin = tempfile::tempdir().unwrap();
    let bin_dir = parent_bin.path().join("parent's bin");
    fs::create_dir(&bin_dir).unwrap();
    let tmux_bin = bin_dir.join("tmux");
    executable(
        &tmux_bin,
        r#"#!/bin/sh
[ "$PATH" = /usr/bin:/bin ] && [ "$1" = -S ] && [ "$3" = -V ] || exit 1
printf 'fixture tmux\n'
"#,
    );
    let fixture = Fixture::with_tmux("exit 0", &tmux_bin);
    let output = Command::new(&fixture.tmux)
        .env_clear()
        .env("PATH", serve_fixture::SYSTEM_PATH)
        .arg("-V")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "fixture tmux\n");
}

#[test]
fn http_create_reports_app_server_exit_and_retains_reconcilable_session() {
    assert_http_startup_exit(23);
}

#[test]
fn http_create_preserves_zero_exit_before_app_server_socket() {
    assert_http_startup_exit(0);
}

fn assert_http_startup_exit(exit_code: u8) {
    let fixture = Fixture::new(&format!(
        r#"
case "$*" in
  --version) echo 'codex-cli 0.162.0'; exit 0 ;;
  'app-server --help') echo '  --listen <URL> unix://'; exit 0 ;;
esac
printf '%s\n' 'provider startup configuration unavailable' >&2
sleep 0.2 >&2 &
exit {exit_code}
"#
    ));
    // Let provider teardown finish before the first liveness observation. Delay
    // only that probe, and stay well under the one-second cleanup probe timeout:
    // a slower runner otherwise reads the delayed probe as an unverifiable cleanup.
    let tmux_script = fs::read_to_string(&fixture.tmux).unwrap();
    executable(
        &fixture.tmux,
        &tmux_script.replacen(
            "#!/bin/sh\n",
            "#!/bin/sh\ncase \"$1\" in has-session) [ -e \"$0.probed\" ] || { : > \"$0.probed\"; sleep 0.5; };; esac\n",
            1,
        ),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let root = fixture.dir.path();
    let mut daemon = Daemon(
        serve_fixture::command(
            root,
            nils_test_support::bin::resolve("agent-session"),
            &root.join("state"),
            &fixture.tmux,
            |command| {
                command
                    .args(["--bind", &address.to_string()])
                    .env("CODEX_HOME", root.join("home"))
                    .env("AGENT_SESSION_CODEX_BIN", &fixture.provider)
                    .env("AGENT_SESSION_CODEX_RUNTIME", "app-server")
                    .env("AGENT_SESSION_TOKEN", "fixture-token")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
            },
        )
        .spawn()
        .unwrap(),
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::net::TcpStream::connect(address).is_err() {
        assert!(daemon.0.try_wait().unwrap().is_none(), "daemon exited");
        assert!(
            std::time::Instant::now() < deadline,
            "daemon did not listen"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap();
    let url = format!("http://{address}/sessions");
    let response = client.post(&url).bearer_auth("fixture-token")
        .json(&serde_json::json!({"agent":"codex", "id":"startup-fixture", "cwd":fixture.dir.path().join("repo")}))
        .send().unwrap();
    assert_eq!(
        response.status(),
        reqwest::StatusCode::INTERNAL_SERVER_ERROR
    );
    let body: Value = response.json().unwrap();
    assert_eq!(body["error"]["code"], "start-failed", "{body}");
    let details = &body["error"]["details"];
    assert_eq!(details["session_id"], "startup-fixture");
    assert_eq!(details["provider_exit_code"], exit_code);
    assert_eq!(
        details["startup"]["failure_code"],
        "app-server-start-failed"
    );
    assert_eq!(details["retryable"], true, "{details}");
    assert!(
        details["stderr_tail"]
            .as_str()
            .unwrap()
            .contains("provider startup configuration unavailable")
    );
    let listed: Value = client
        .get(&url)
        .bearer_auth("fixture-token")
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(listed["data"]["sessions"][0]["startup"]["state"], "failed");
}

#[test]
fn zero_exit_before_readiness_is_a_start_failure() {
    let fixture = Fixture::new("exit 0");
    let output = fixture.start();
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["error"]["code"], "start-failed", "{body}");
    assert_eq!(body["error"]["details"]["provider_exit_code"], 0);
}

#[test]
fn normal_exit_after_the_composer_was_ready_remains_successful() {
    let fixture = Fixture::new("printf '› \\n\\n  status\\n'\nsleep 1\nexit 0");
    let output = fixture.start();
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["ok"], true, "{body}");
    assert_eq!(body["data"]["startup"]["state"], "ready");

    assert_eq!(output.status.code(), Some(0));
    fixture.wait_for_exit("codex");
    let listed = fixture
        .command()
        .env("AGENT_SESSION_TMUX_BIN", &fixture.tmux)
        .args(["list", "--format", "json"])
        .output()
        .unwrap();
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(listed["data"][0]["status"], "stopped");
    assert_eq!(listed["data"][0]["startup"]["state"], "ready");
}

#[test]
fn logs_keep_redacted_claude_stderr_after_the_pane_exits() {
    let fixture = Fixture::new(
        r#"
while [ ! -f release ]; do sleep 0.05; done
printf '%s\n' 'provider configuration unavailable token=fixture-secret' >&2
exit 1
"#,
    );
    let output = fixture
        .start_agent("claude")
        .env("AGENT_SESSION_CODEX_CAPTURE_TIMEOUT_MS", "250")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    fs::write(fixture.dir.path().join("repo/release"), "").unwrap();
    fixture.wait_for_exit("claude");

    let output = fixture
        .command()
        .args(["logs", "startup-fixture", "--tmux-bin"])
        .arg(&fixture.tmux)
        .args(["--format", "json"])
        .output()
        .unwrap();
    let logs: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(logs["data"]["source"], "diagnostic", "{logs}");
    let text = logs["data"]["text"].as_str().unwrap();
    assert!(
        text.contains("provider client exited with status 1"),
        "{text}"
    );
    assert!(text.contains("provider configuration unavailable"));
    assert!(!text.contains("fixture-secret"));
}

#[test]
fn stderr_tail_is_bounded_and_keeps_the_final_startup_reason() {
    let fixture = Fixture::new(
        r#"
printf '%s\n' 'PREFIX_MUST_BE_DROPPED' >&2
i=0
while [ "$i" -lt 4000 ]; do
  printf '%s\n' 'diagnostic padding line' >&2
  i=$((i + 1))
done
printf '%s\n' 'FINAL_STARTUP_REASON path=/private/example/config token=fixture-secret' >&2
exit 7
"#,
    );
    let started = std::time::Instant::now();
    let output = fixture.start();
    assert!(started.elapsed() < std::time::Duration::from_secs(15));
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["error"]["code"], "start-failed", "{body}");
    let details = &body["error"]["details"];
    assert_eq!(details["provider_exit_code"], 7);
    let tail = details["stderr_tail"].as_str().unwrap();
    assert!(tail.len() <= 4096);
    assert!(tail.contains("FINAL_STARTUP_REASON"), "{tail}");
    assert!(!tail.contains("PREFIX_MUST_BE_DROPPED"));
    assert!(!tail.contains("fixture-secret"));
    assert!(!tail.contains("/private/example"));
}

#[test]
fn sign_in_screen_has_a_typed_configuration_reason() {
    let fixture =
        Fixture::new("printf '%s\n' 'Sign in with ChatGPT' 'Use your own API key'\nsleep 60");
    let body: Value = serde_json::from_slice(&fixture.start().stdout).unwrap();
    assert_eq!(body["error"]["code"], "start-failed", "{body}");
    assert_eq!(
        body["error"]["details"]["reason"],
        "startup-prompt-required"
    );
    assert_eq!(
        body["error"]["details"]["next_action"],
        "configure_provider"
    );
}

#[test]
fn credentials_are_redacted_before_response_suffix_clipping() {
    let canary = "RESPONSE_BOUNDARY_CANARY";
    let reason = "\nSAFE_STARTUP_REASON";
    let padding_bytes = 4096 - canary.len() - 1 - reason.len();
    let mut padding = "é".repeat(padding_bytes / 2);
    if !padding_bytes.is_multiple_of(2) {
        padding.push('x');
    }
    let payload = format!("token={canary}\n{padding}{reason}");
    assert_eq!(payload.len(), 4102);
    let tail = assert_credential_boundary(&payload, canary);
    assert!(tail.contains('é'));
}

#[test]
fn partial_collector_line_cannot_expose_a_credential_without_its_key() {
    let canary = "COLLECTOR_BOUNDARY_CANARY";
    let payload = format!("token={}{canary}\nSAFE_STARTUP_REASON\n", "é".repeat(8192));
    assert!(payload.len() > 16384);
    assert_credential_boundary(&payload, canary);
}

fn assert_credential_boundary(payload: &str, canary: &str) -> String {
    let fixture = Fixture::new("cat \"$0.payload\" >&2\nexit 23");
    fs::write(fixture.provider.with_extension("payload"), payload).unwrap();
    let output = fixture.start();
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["error"]["code"], "start-failed", "{body}");
    let details = &body["error"]["details"];
    assert_eq!(details["provider_exit_code"], 23);
    let tail = details["stderr_tail"].as_str().unwrap();
    assert!(!tail.contains(canary), "synthetic credential leaked");
    assert!(tail.len() <= 4096);
    assert!(tail.contains("SAFE_STARTUP_REASON"));
    tail.to_owned()
}

#[test]
fn initial_prompt_exit_after_observation_timeout_retains_start_failure() {
    let fixture = Fixture::new("sleep 1\nprintf 'startup unavailable\\n' >&2\nexit 23");
    let output = fixture
        .start_command()
        .env("AGENT_SESSION_CODEX_CAPTURE_TIMEOUT_MS", "250")
        .args([
            "--prompt",
            "synthetic startup prompt",
            "--paste-delay-ms",
            "0",
        ])
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["error"]["code"], "start-failed", "{body}");
    let details = &body["error"]["details"];
    assert_eq!(details["reason"], "runtime-exited-during-startup");
    assert_eq!(details["provider_exit_code"], 23);
    assert_eq!(details["session_id"], "startup-fixture");
    assert_eq!(details["cleanup"]["state"], "completed");
    assert_eq!(details["safe_to_retry"], true);
    let record: Value = serde_json::from_slice(
        &fs::read(
            fixture
                .dir
                .path()
                .join("state/sessions/startup-fixture/session.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(record["startup"]["state"], "failed");
    assert_ne!(
        record["startup"]["failure_code"],
        "terminal-runtime-create-failed"
    );
}

//! Real CLI HTTP serialization and target launch, with disposable provider fixtures.
use super::super::daemon_teardown::{Daemon, TmuxGroups};
use super::*;
use nils_test_support::cmd::CmdOutput;
use pretty_assertions::assert_eq;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::process::CommandExt,
    process::{Child, Stdio},
    thread,
    time::{Duration, Instant},
};

const TOKEN: &str = "synthetic-runtime-capability-000000000000001";

fn private(path: &Path, value: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::set_permissions(path.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(path, value).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn seed_caller(f: &Fixture, url: &str) -> PathBuf {
    let digest = |value: &str| {
        Sha256::digest(value.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let capability = f.state.join(format!(
        "sessions/source/coordination/capability-{}",
        digest("source-runtime")
    ));
    private(&capability, TOKEN.as_bytes());
    fs::set_permissions(
        f.state.join("sessions/source"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    private(
        &f.state.join("sessions/source/coordination/heartbeat"),
        format!("source-runtime:{now}\n").as_bytes(),
    );
    private(&f.state.join("coordination/registry.json"),json!({"schema_version":"agent-session.coordination-registry.v1","brokers":{
        "source":{"session_id":"source","incarnation":"source-runtime","capability_digest":digest(TOKEN),"generation":1,
            "state":"ready","heartbeat_at":"2026-01-01T00:00:00Z","heartbeat_epoch":now}}}).to_string().as_bytes());
    private(
        &f.state.join("coordination/daemon-endpoint.json"),
        json!({"url":url}).to_string().as_bytes(),
    );
    capability
}

fn run_console(f: &Fixture, capability: &Path, extra: &[&str]) -> CmdOutput {
    let options = CmdOptions::new()
        .with_env_remove_prefix("AGENT_SESSION_")
        .with_env("HOME", f.tmp.path().to_str().unwrap())
        .with_env(
            "AGENT_HOME",
            f.tmp.path().join("agent-home").to_str().unwrap(),
        )
        .with_env("AGENT_SESSION_ID", "source")
        .with_env(
            "AGENT_SESSION_CAPABILITY_FILE",
            capability.to_str().unwrap(),
        );
    let mut args = vec![
        "--state-dir",
        f.state.to_str().unwrap(),
        "start",
        "--agent",
        "claude",
        "--via-console",
        "--machine",
        "target",
        "--resume",
        CONVERSATION,
        "--format",
        "json",
    ];
    args.extend_from_slice(extra);
    run_resolved("agent-session", &args, &options)
}

fn preflight() -> Value {
    json!({"schema_version":"cli.agent-session.resume-preflight.v1","ok":true,"data":{
        "agent":"claude","provider_session_id":CONVERSATION,"machine":"target","account":"original"}})
}

fn read_request(stream: &mut TcpStream) -> (String, Value) {
    // On macOS the accepted socket inherits the listener's non-blocking mode.
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut bytes = Vec::new();
    let (header_end, length) = loop {
        let mut chunk = [0; 4096];
        let n = stream.read(&mut chunk).unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&chunk[..n]);
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
            assert!(headers.contains(&format!("authorization: bearer {TOKEN}")));
            let length = headers
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            break (end + 4, length);
        }
    };
    while bytes.len() < header_end + length {
        let mut chunk = [0; 4096];
        let n = stream.read(&mut chunk).unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&chunk[..n]);
    }
    let path = String::from_utf8_lossy(&bytes[..header_end])
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned();
    (
        path,
        serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap(),
    )
}

fn stub(responses: Vec<(u16, Value)>) -> (String, thread::JoinHandle<Vec<(String, Value)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let worker = thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, body) in responses {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut stream = loop {
                if let Ok((stream, _)) = listener.accept() {
                    break stream;
                }
                assert!(Instant::now() < deadline, "expected CLI HTTP request");
                thread::sleep(Duration::from_millis(10));
            };
            requests.push(read_request(&mut stream));
            let body = if status == 299 {
                "not json".to_owned()
            } else if status == 404 && body.is_null() {
                String::new()
            } else {
                body.to_string()
            };
            write!(stream,"HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
        requests
    });
    (format!("http://{address}"), worker)
}

#[test]
fn cli_console_check_does_not_read_prompt_or_create_operation_and_rejects_old_or_misbound_answers()
{
    for (answer, expected, reason) in [
        (preflight(), None, None),
        {
            let mut answer = preflight();
            answer["data"]["history_scope"] = json!("shared");
            answer["data"]["stop_gaps"] = json!(["broker-active", "pending"]);
            (answer, None, None)
        },
        {
            let mut answer = preflight();
            answer["data"]["stop_gaps"] = json!(["pending", "untrusted-content"]);
            (
                answer,
                Some("resume-unsupported"),
                Some("preflight-binding-mismatch"),
            )
        },
        {
            let mut answer = preflight();
            answer["data"]["stop_gaps"] = json!(["pending", "pending"]);
            (
                answer,
                Some("resume-unsupported"),
                Some("preflight-binding-mismatch"),
            )
        },
        (
            json!({"schema_version":"agent-session.serve.v1","ok":true}),
            Some("resume-unsupported"),
            Some("preflight-schema-mismatch"),
        ),
        {
            let mut answer = preflight();
            answer["data"]["machine"] = json!("other-target");
            (
                answer,
                Some("resume-unsupported"),
                Some("preflight-binding-mismatch"),
            )
        },
        {
            let mut answer = preflight();
            answer["data"]["account"] = json!("/private/fixture-account");
            (
                answer,
                Some("resume-unsupported"),
                Some("preflight-binding-mismatch"),
            )
        },
        {
            let mut answer = preflight();
            answer["data"]["history_scope"] = json!("account");
            (answer, None, None)
        },
        {
            let mut answer = preflight();
            answer["data"]["history_scope"] = json!("shared");
            (answer, None, None)
        },
        {
            let mut answer = preflight();
            answer["data"]["history_scope"] = json!("unexpected");
            (
                answer,
                Some("resume-unsupported"),
                Some("preflight-binding-mismatch"),
            )
        },
    ] {
        let f = Fixture::new();
        let expected_success = answer.clone();
        let (url, worker) = stub(vec![(200, answer)]);
        let capability = seed_caller(&f, &url);
        let source = fs::read(f.record_path("source")).unwrap();
        let registry = fs::read(f.state.join("coordination/registry.json")).unwrap();
        let out = run_console(
            &f,
            &capability,
            &["--check-resume", "--prompt-file", "/nonexistent/prompt"],
        );
        let requests = worker.join().unwrap();
        assert_eq!(requests[0].0, "/sessions/source/resume-preflight/v1");
        assert_eq!(
            requests[0].1,
            json!({"machine":"target","session":{"agent":"claude","resume":CONVERSATION}})
        );
        match expected {
            None => assert_eq!(out.stdout_json(), expected_success, "{}", out.stderr_text()),
            Some(code) => {
                assert_eq!(out.stdout_json()["error"]["code"], code);
                assert_eq!(
                    out.stdout_json()["error"]["details"]["reason"],
                    reason.unwrap()
                );
                assert_eq!(
                    out.stdout_json()["error"]["details"]["session_created"],
                    false
                );
            }
        }
        assert_eq!(fs::read(f.record_path("source")).unwrap(), source);
        assert_eq!(
            fs::read(f.state.join("coordination/registry.json")).unwrap(),
            registry
        );
        assert_eq!(
            fs::read_dir(f.state.join("coordination")).unwrap().count(),
            2
        );
    }
}

#[test]
fn old_daemon_without_a_preflight_route_is_distinguishable_from_transport_failure() {
    let f = Fixture::new();
    let (url, worker) = stub(vec![(404, Value::Null), (404, Value::Null)]);
    let capability = seed_caller(&f, &url);
    let out = run_console(&f, &capability, &["--check-resume"]);
    let start = run_console(&f, &capability, &[]);
    assert_eq!(start.stdout_json()["error"]["code"], "resume-unsupported");
    assert_eq!(
        start.stdout_json()["error"]["details"]["session_created"],
        false
    );
    worker.join().unwrap();
    assert_eq!(out.stdout_json()["error"]["code"], "resume-unsupported");
    assert_eq!(
        out.stdout_json()["error"]["details"]["reason"],
        "daemon-route-missing"
    );
    assert_eq!(
        out.stdout_json()["error"]["details"]["safe_to_retry"],
        false
    );
}

#[test]
fn console_only_forwards_recognized_search_locations() {
    let trusted =
        "Searched projects/*/<id>.jsonl under the selected provider configuration directory";
    for hint in [trusted, "untrusted-content"] {
        let f = Fixture::new();
        let body = json!({"schema_version":"cli.agent-session.resume-preflight.v1","ok":false,
            "error":{"code":"resume-history-missing","hint":hint,
            "details":{"session_created":false,"safe_to_retry":false}}});
        let (url, worker) = stub(vec![(422, body)]);
        let caller = seed_caller(&f, &url);
        let out = run_console(&f, &caller, &["--check-resume"]);
        worker.join().unwrap();
        let error = &out.stdout_json()["error"];
        assert_eq!(error["code"], "resume-history-missing");
        assert_eq!(error["hint"].as_str(), (hint == trusted).then_some(trusted));
        assert!(!out.stdout_text().contains("untrusted-content"));
    }
}

#[test]
fn cli_preflight_reports_unreadable_and_forwarded_reasons_without_upstream_content() {
    for (status, body, reason) in [
        (299, Value::Null, "daemon-answer-unreadable"),
        (
            422,
            json!({"schema_version":"cli.agent-session.resume-preflight.v1","ok":false,"error":{"code":"resume-unsupported","details":{"session_created":false,"safe_to_retry":false,"reason":"relay-config-missing"}}}),
            "relay-config-missing",
        ),
        (
            422,
            json!({"schema_version":"cli.agent-session.resume-preflight.v1","ok":false,"error":{"code":"resume-unsupported","details":{"session_created":false,"safe_to_retry":false,"reason":"untrusted-content"}}}),
            "",
        ),
    ] {
        let f = Fixture::new();
        let (url, worker) = stub(vec![(status, body)]);
        let capability = seed_caller(&f, &url);
        let out = run_console(&f, &capability, &["--check-resume"]);
        worker.join().unwrap();
        let result = out.stdout_json();
        assert_eq!(result["error"]["code"], "resume-unsupported");
        assert_eq!(result["error"]["details"]["session_created"], false);
        assert_eq!(result["error"]["details"]["safe_to_retry"], false);
        if reason.is_empty() {
            assert!(result["error"]["details"].get("reason").is_none());
        } else {
            assert_eq!(result["error"]["details"]["reason"], reason);
        }
        assert!(!result.to_string().contains("untrusted-content"));
    }
}

#[test]
fn cli_console_start_forwards_resume_account_and_ordinary_context_and_terminal_refusals() {
    for code in [
        None,
        Some("resume-source-live"),
        Some("resume-preflight-unavailable"),
        Some("resume-account-transition-pending"),
    ] {
        let f = Fixture::new();
        let result = if let Some(code) = code {
            json!({"error":{"code":code,"message":"fixture refusal","details":{"session_created":false,"safe_to_retry":false}}})
        } else {
            json!({"schema_version":"agent-session.console-start.v1","machine":"target","session":{"id":"new-child","title_mode":"pinned","display_revision":1}})
        };
        let (url, worker) = stub(vec![(if code.is_some() { 422 } else { 201 }, result)]);
        let capability = seed_caller(&f, &url);
        let out = run_console(
            &f,
            &capability,
            &[
                "--account",
                "original",
                "--no-parent",
                "--role",
                "coordinator",
                "--workspace",
                "example",
                "--issue",
                "example/project#7",
                "--title",
                "Resume fixture",
                "--title-mode",
                "pinned",
                "--agent-arg=--model",
                "--agent-arg=fixture-model",
                "--prompt",
                "fixture bootstrap",
            ],
        );
        let requests = worker.join().unwrap();
        assert_eq!(requests[0].0, "/sessions/source/console-resume/v1");
        let request = &requests[0].1;
        assert_eq!(request["session"]["resume"], CONVERSATION);
        assert_eq!(request["session"]["account"], "original");
        assert_eq!(request["session"]["prompt"], "fixture bootstrap");
        assert_eq!(
            request["session"]["agent_args"],
            json!(["--model", "fixture-model"])
        );
        assert_eq!(request["role"], "coordinator");
        assert!(
            request["session"].get("cwd").is_none(),
            "omitted cwd resolves on the target"
        );
        assert_eq!(
            out.stdout_json()["schema_version"],
            "cli.agent-session.start.v1"
        );
        if let Some(code) = code {
            assert_eq!(out.stdout_json()["error"]["code"], code);
            assert_eq!(
                out.stdout_json()["error"]["details"]["safe_to_retry"],
                false
            );
        } else {
            assert_eq!(out.code, 0, "{}", out.stderr_text());
            assert_eq!(out.stdout_json()["data"]["session"]["id"], "new-child");
        }
    }
}

#[test]
fn daemon_guard_leaves_no_in_flight_child_running_after_it_drops() {
    use std::os::unix::process::ExitStatusExt;

    let sleeper = || {
        let mut command = std::process::Command::new("sleep");
        command
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    };
    let root = tempfile::tempdir().unwrap();
    let tmux = TmuxGroups::new(root.path(), &root.path().join("unused-tmux"));
    let daemon = Daemon::spawn(&mut sleeper(), tmux);
    let helper = sleeper().process_group(daemon.id()).spawn().unwrap();

    let reap_helper = |mut helper: Child| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = helper.try_wait().unwrap() {
                assert_eq!(
                    status.signal(),
                    Some(libc::SIGKILL),
                    "the daemon guard did not kill the helper"
                );
                return;
            }
            if Instant::now() >= deadline {
                let _ = helper.kill();
                let _ = helper.wait();
                panic!("the helper outlived the daemon guard");
            }
            thread::sleep(Duration::from_millis(2));
        }
    };

    if cfg!(target_os = "macos") {
        // Keep the helper unreaped during drop to exercise the window where
        // Darwin stops seeing an exiting group member but its PID still exists.
        drop(daemon);
        reap_helper(helper);
    } else {
        // Linux keeps reporting zombie group members until they are reaped.
        let reaper = thread::spawn(move || reap_helper(helper));
        drop(daemon);
        reaper.join().unwrap();
    }
}

fn resume_daemon(f: &Fixture, config_dir: &Path, codex: bool) -> (Daemon, std::net::SocketAddr) {
    super::super::cli::fake_tmux(f.tmp.path());
    if !codex {
        super::super::cli::fake_agent(f.tmp.path(), "provider");
    }
    spawn_resume_daemon(
        f.tmp.path(),
        config_dir,
        codex.then(|| f.tmp.path().join("provider")),
    )
}

fn spawn_resume_daemon(
    root: &Path,
    config_dir: &Path,
    codex_bin: Option<PathBuf>,
) -> (Daemon, std::net::SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    // Bounded tmux probes start in separate process groups. Drain their log
    // writers before the fixture removes the home directory.
    let tmux = TmuxGroups::new(root, &root.join("tmux"));
    let mut command = crate::serve_fixture::command(
        root,
        nils_test_support::bin::resolve("agent-session"),
        &root.join("state"),
        &tmux.bin,
        |command| {
            if let Some(bin) = codex_bin {
                command
                    .env("CODEX_HOME", config_dir)
                    .env("AGENT_SESSION_CODEX_BIN", bin)
                    .env(
                        "AGENT_SESSION_CODEX_ACCOUNT_BROKER",
                        json!([root.join("broker")]).to_string(),
                    );
            }
            command
                .args([
                    "--bind",
                    &address.to_string(),
                    "--machine",
                    "target",
                    "--token",
                    TOKEN,
                ])
                .env("HOME", root)
                .env("CLAUDE_CONFIG_DIR", config_dir)
                .env(
                    "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER",
                    json!([root.join("broker")]).to_string(),
                )
                .env("AGENT_SESSION_CLAUDE_BIN", root.join("provider"))
                .env("AGENT_SESSION_FAKE_TMUX_LOG", root.join("tmux.log"))
                .env("AGENT_SESSION_FAKE_TMUX_ABSENT_BEFORE_LAUNCH", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
        },
    );
    let daemon = Daemon::spawn(&mut command, tmux);
    let deadline = Instant::now() + Duration::from_secs(15);
    while TcpStream::connect(address).is_err() {
        assert!(!daemon.exited().unwrap());
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    (daemon, address)
}

pub(crate) fn deleted_codex_check(root: &Path) -> Value {
    let (_daemon, address) = spawn_resume_daemon(
        root,
        &root.join("provider"),
        Some(root.join("provider-bin")),
    );
    reqwest::blocking::Client::new()
        .post(format!("http://{address}/resume-preflight/v1"))
        .bearer_auth(TOKEN)
        .json(&json!({"agent":"codex","resume":CONVERSATION,"account":"original"}))
        .send()
        .unwrap()
        .json()
        .unwrap()
}

fn request_archive(address: std::net::SocketAddr) -> reqwest::blocking::Response {
    reqwest::blocking::Client::new()
        .post(format!("http://{address}/sessions/source/archive"))
        .bearer_auth(TOKEN)
        .json(&json!({"expected_session_incarnation":"source-runtime"}))
        .send()
        .unwrap()
}

fn archive_source(f: &Fixture, address: std::net::SocketAddr) -> Value {
    let archive: Value = request_archive(address).json().unwrap();
    assert_eq!(archive["ok"], true, "{archive}");
    assert!(!f.record_path("source").exists());
    archive["data"]["archived"].clone()
}

fn assert_invalid_binding_refused(f: Fixture, provider: &str) {
    let source = f.record_path("source");
    let mut record: Value = serde_json::from_slice(&fs::read(&source).unwrap()).unwrap();
    let binding = format!("{provider}_account_binding");
    record[&binding]["schema_version"] = json!("invalid");
    fs::write(&source, record.to_string()).unwrap();

    let (_daemon, address) = resume_daemon(&f, &f.root, provider == "codex");
    let response = request_archive(address);
    let status = response.status();
    let result: Value = response.json().unwrap();
    assert_eq!(
        result["error"]["code"],
        format!("{provider}-account-binding-invalid")
    );
    assert_eq!(status.as_u16(), 422);
    let retained: Value = serde_json::from_slice(&fs::read(source).unwrap()).unwrap();
    assert_eq!(retained[&binding], record[&binding]);
    let archives = f.state.join("history/archives");
    assert!(!archives.exists() || fs::read_dir(archives).unwrap().next().is_none());
}

#[test]
fn history_archive_rejects_invalid_claude_binding() {
    assert_invalid_binding_refused(Fixture::new(), "claude");
}

#[test]
fn history_archive_rejects_invalid_codex_binding() {
    assert_invalid_binding_refused(codex::configure(Fixture::new()), "codex");
}

fn resume_history(address: std::net::SocketAddr, archive: &Value) -> reqwest::blocking::Response {
    let history = archive["history_id"].as_str().unwrap();
    reqwest::blocking::Client::new()
        .post(format!(
            "http://{address}/history/sessions/{history}/resume"
        ))
        .bearer_auth(TOKEN)
        .send()
        .unwrap()
}

#[test]
fn history_resume_keeps_archived_claude_account() {
    check_keeps_archived_claude_account(false);
    check_keeps_archived_claude_account(true);
}

fn check_keeps_archived_claude_account(required: bool) {
    let f = Fixture::new();
    // The host catalog can see the same ID, but only the archived account has the right cwd.
    let host = f.tmp.path().join("host");
    let project = host.join("projects/project");
    fs::create_dir_all(&project).unwrap();
    let history = json!({"sessionId": CONVERSATION, "cwd": host, "type": "user"});
    fs::write(
        project.join(format!("{CONVERSATION}.jsonl")),
        format!("{history}\n"),
    )
    .unwrap();
    let (_daemon, address) = resume_daemon(&f, &host, false);
    let archive = archive_source(&f, address);
    if required {
        require_claude_account(&f);
    }
    let result: Value = resume_history(address, &archive).json().unwrap();
    assert_eq!(result["ok"], true, "{result}");
    let session = &result["data"]["session"];
    assert_eq!(session["claude_account"]["selected_account"], "original");
    assert_eq!(result["data"]["original_account_known"], true);
    assert_eq!(archive["account"], json!({"named":"original"}));
    let record: Value =
        serde_json::from_slice(&fs::read(f.record_path("source")).unwrap()).unwrap();
    assert_eq!(record["cwd"], json!(f.tmp.path()));
    assert_eq!(
        record["claude_account_binding"]["config_dir"],
        json!(f.root)
    );
    assert_eq!(record["provider_resume"]["provider"], "claude");
    assert_eq!(
        record["provider_resume"]["session_id"],
        archive["provider_session_id"]
    );
    assert!(record["runtime"].get("agy_acp_home").is_none());
    let launch = fs::read_to_string(f.tmp.path().join("tmux.log")).unwrap();
    assert!(launch.contains(&format!("CLAUDE_CONFIG_DIR={}", f.root.display())));
}

#[test]
fn history_resume_restores_codex_binding_before_launch() {
    // The daemon's private runtime directory must also fit a Unix socket.
    let (runtime, _) = nils_test_support::short_socket_path("resume.sock");
    let tmp = tempfile::tempdir_in(runtime.path()).unwrap();
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let f = codex::configure(Fixture::in_dir(tmp));
    let (_daemon, address) = resume_daemon(&f, &f.root, true);
    let archive = archive_source(&f, address);
    let result: Value = resume_history(address, &archive).json().unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(
        result["data"]["session"]["codex_account"]["selected_account"],
        "original"
    );
    let record: Value =
        serde_json::from_slice(&fs::read(f.record_path("source")).unwrap()).unwrap();
    assert_eq!(
        record["codex_account_binding"]["selected_account"],
        "original"
    );
    assert_eq!(record["provider_resume"]["provider"], "codex");
    assert_eq!(
        record["provider_resume"]["session_id"],
        archive["provider_session_id"]
    );
    assert!(record["runtime"].get("agy_acp_home").is_none());
    assert_eq!(record["codex_account_binding"]["state"], "pending");
}

#[test]
fn history_resume_refuses_missing_account_before_launch() {
    check_refuses_missing_account_before_launch(false);
    check_refuses_missing_account_before_launch(true);
}

fn check_refuses_missing_account_before_launch(required: bool) {
    let f = Fixture::new();
    f.write_source("source", "unavailable");
    let (_daemon, address) = resume_daemon(&f, &f.root, false);
    let archive = archive_source(&f, address);
    if required {
        require_claude_account(&f);
    }
    let response = resume_history(address, &archive);
    let status = response.status();
    let result: Value = response.json().unwrap();
    assert_eq!(
        result["error"]["code"],
        "history-resume-account-unavailable"
    );
    assert_eq!(status.as_u16(), 503);
    assert!(!f.record_path("source").exists());
    assert!(
        !fs::read_to_string(f.tmp.path().join("tmux.log"))
            .unwrap()
            .contains("new-session")
    );
}

#[test]
fn history_resume_does_not_treat_a_corrupt_binding_as_missing_metadata() {
    let f = Fixture::new();
    let (_daemon, address) = resume_daemon(&f, &f.root, false);
    let mut archive = archive_source(&f, address);
    archive["account"] = json!({"named":false});
    let history = archive["history_id"].as_str().unwrap();
    fs::write(
        f.state.join(format!("history/archives/{history}.json")),
        archive.to_string(),
    )
    .unwrap();
    let result: Value = resume_history(address, &archive).json().unwrap();
    assert_eq!(result["error"]["code"], "history-read-failed");
    assert!(!f.record_path("source").exists());
}

fn require_claude_account(f: &Fixture) {
    fs::write(
        f.state.join("admission.json"),
        r#"{"require_claude_account":true}"#,
    )
    .unwrap();
}

#[test]
fn history_resume_distinguishes_default_from_unknown_account() {
    for known in [true, false] {
        let f = Fixture::new();
        let source = f.record_path("source");
        let mut record: Value = serde_json::from_slice(&fs::read(&source).unwrap()).unwrap();
        record
            .as_object_mut()
            .unwrap()
            .remove("claude_account_binding");
        fs::write(&source, record.to_string()).unwrap();
        let (_daemon, address) = resume_daemon(&f, &f.root, false);
        let mut archive = archive_source(&f, address);
        assert_eq!(archive["account"], "default");
        if !known {
            archive.as_object_mut().unwrap().remove("account");
            let history = archive["history_id"].as_str().unwrap();
            fs::write(
                f.state.join(format!("history/archives/{history}.json")),
                archive.to_string(),
            )
            .unwrap();
        }
        require_claude_account(&f);
        let refused = resume_history(address, &archive);
        let status = refused.status();
        let error: Value = refused.json().unwrap();
        assert_eq!(error["error"]["code"], "claude-account-required", "{error}");
        assert_eq!(status.as_u16(), 422);
        assert!(!source.exists());
        assert!(
            !fs::read_to_string(f.tmp.path().join("tmux.log"))
                .unwrap()
                .contains("new-session")
        );
        fs::remove_file(f.state.join("admission.json")).unwrap();
        let result: Value = resume_history(address, &archive).json().unwrap();
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["data"]["original_account_known"], known);
        let resumed: Value = serde_json::from_slice(&fs::read(&source).unwrap()).unwrap();
        assert!(resumed.get("claude_account_binding").is_none());
    }
}

#[test]
fn target_http_resume_creates_new_identity_and_preserves_account_context_and_prompt() {
    let f = Fixture::new();
    let (_daemon, address) = resume_daemon(&f, &f.tmp.path().join("unrelated-default"), false);
    let before = fs::read(f.record_path("source")).unwrap();
    let response=reqwest::blocking::Client::new().post(format!("http://{address}/sessions/resume/v1")).bearer_auth(TOKEN)
        .json(&json!({"agent":"claude","resume":CONVERSATION,"id":"http-child","role":"coordinator","workspace":"example",
            "title":"Resume fixture","title_mode":"pinned","agent_args":["--model","fixture-model"],"prompt":"fixture bootstrap",
            "origin":{"parent":{"machine":"origin","session_id":"caller"}},
            "work":{"issues":[{"provider":"github","repository":"example/project","number":7}],"inherited":false}})).send().unwrap();
    let status = response.status();
    let result: Value = response.json().unwrap();
    assert!(status.is_success(), "{result}");
    let created = &result["data"]["session"];
    assert_eq!(created["id"], "http-child");
    assert_eq!(created["provider_resume"]["session_id"], CONVERSATION);
    assert_eq!(created["claude_account"]["selected_account"], "original");
    assert_eq!(created["role"], "coordinator");
    assert_eq!(created["workspace"], "example");
    assert_eq!(created["title_mode"], "pinned");
    assert_eq!(
        fs::read_to_string(f.state.join("sessions/http-child/prompt.md")).unwrap(),
        "fixture bootstrap"
    );
    assert_eq!(fs::read(f.record_path("source")).unwrap(), before);
}

// This origin-daemon fixture retains an operation result. A later admission
// request is deliberately refused; a replay must reach the receipt instead.
fn operation_stub(outage: bool) -> (String, thread::JoinHandle<Vec<(String, Value)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let worker = thread::spawn(move || {
        let mut requests = Vec::new();
        let mut created = false;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(_) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(_) => break,
            };
            let (path, request) = read_request(&mut stream);
            let stop = path == "/stop";
            let (status, body) = if stop {
                (200, json!({}))
            } else if path.ends_with("/resume-preflight/v1") {
                if created {
                    (
                        if outage { 503 } else { 422 },
                        json!({"schema_version":"cli.agent-session.resume-preflight.v1","ok":false,
                        "error":{"code":if outage {"resume-preflight-unavailable"} else {"resume-source-live"},
                            "details":{"session_created":false,"safe_to_retry":false}}}),
                    )
                } else {
                    (200, preflight())
                }
            } else {
                let mut result = json!({"schema_version":"agent-session.console-start.v1","machine":"target","session":{"id":"new-child"}});
                if created {
                    result["reconciliation"] = json!({"state":"created","safe_to_retry":false});
                }
                created = true;
                (201, result)
            };
            let body = body.to_string();
            write!(stream,"HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            if stop {
                break;
            }
            requests.push((path, request));
        }
        requests
    });
    (format!("http://{address}"), worker)
}

fn assert_console_replay(outage: bool) {
    let f = Fixture::new();
    let (url, worker) = operation_stub(outage);
    let capability = seed_caller(&f, &url);
    let operation = uuid::Uuid::now_v7().to_string();
    let args = [
        "--operation-id",
        operation.as_str(),
        "--prompt",
        "fixture bootstrap",
    ];
    let first = run_console(&f, &capability, &args);
    let second = run_console(&f, &capability, &args);
    reqwest::blocking::Client::new()
        .post(format!("{url}/stop"))
        .bearer_auth(TOKEN)
        .json(&json!({}))
        .send()
        .unwrap();
    let requests = worker.join().unwrap();
    assert_eq!(first.code, 0, "{}", first.stdout_text());
    assert_eq!(
        second.code,
        0,
        "replay must return the known child: {}",
        second.stdout_text()
    );
    assert_eq!(first.stdout_json()["data"]["session"]["id"], "new-child");
    assert_eq!(second.stdout_json()["data"]["session"]["id"], "new-child");
    assert_eq!(
        requests.len(),
        2,
        "CLI replay must not repeat provider admission"
    );
    for (path, request) in requests {
        assert_eq!(path, "/sessions/source/console-resume/v1");
        assert_eq!(request["operation_id"], operation);
        assert_eq!(request["session"]["resume"], CONVERSATION);
    }
}

#[test]
fn console_replay_returns_created_child_when_the_conversation_is_now_live() {
    assert_console_replay(false);
}

#[test]
fn console_replay_returns_created_child_during_a_later_preflight_outage() {
    assert_console_replay(true);
}

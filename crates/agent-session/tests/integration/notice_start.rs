//! Modeled launch proves the notice encoder reaches the existing initial prompt staging path.
use nils_test_support::cmd::run_resolved;
use pretty_assertions::assert_eq;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Server {
    child: Child,
    _tmux_calls: FakeTmuxCalls,
}

impl Server {
    fn spawn(root: &Path, state: &Path, tmux: &Path, configure: impl FnOnce(&mut Command)) -> Self {
        let tmux_dir = tmux.parent().unwrap();
        let calls_lock = tmux_dir.join("serve-calls.lock");
        let tmux_calls = FakeTmuxCalls(fs::File::create_new(&calls_lock).unwrap());
        let serve_tmux = tmux_dir.join("serve-tmux");
        super::cli::write_executable(
            &serve_tmux,
            r#"#!/usr/bin/env python3
import fcntl, os, sys
with open(os.environ["FIXTURE_TMUX_CALLS"], "rb") as calls:
    fcntl.flock(calls, fcntl.LOCK_SH)
    if calls.read(1):
        sys.exit(1)
    # Keep the lock through exec and in the fake tmux logger subprocess.
    os.set_inheritable(calls.fileno(), True)
    os.environ["NILS_TEST_FAKE_TMUX_CALLS_FD"] = str(calls.fileno())
    tmux = os.environ["FIXTURE_TMUX_INNER"]
    os.execv(tmux, [tmux, *sys.argv[1:]])
"#,
        );
        let mut command = super::serve_fixture::command(
            root,
            nils_test_support::bin::resolve("agent-session"),
            state,
            &serve_tmux,
            |command| {
                command
                    .env("FIXTURE_TMUX_CALLS", &calls_lock)
                    .env("FIXTURE_TMUX_INNER", tmux)
                    // The system Python must not write __pycache__ into the
                    // fixture root (sympoies/nils-cli#4456).
                    .env("PYTHONDONTWRITEBYTECODE", "1");
                configure(command);
            },
        );
        Self {
            child: command.spawn().unwrap(),
            _tmux_calls: tmux_calls,
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Stop the server before the completion guard drains its tmux calls.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct FakeTmuxCalls(fs::File);

impl Drop for FakeTmuxCalls {
    fn drop(&mut self) {
        // The server has stopped spawning calls. Wait for every inherited
        // shared lock to close, then reject any wrapper still starting up.
        self.0.lock().expect("drain fake tmux calls");
        self.0.write_all(b"closed").expect("close fake tmux calls");
    }
}

fn get(addr: std::net::SocketAddr, path: &str) -> serde_json::Value {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(stream, "GET {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer synthetic-token\r\nConnection: close\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[test]
fn console_target_notice_start_writes_launch_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let state = root.join("state");
    let (tmux, log) = super::cli::fake_tmux(root);
    let agent = super::cli::fake_agent(root, "claude");
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let _server = Server::spawn(root, &state, &tmux, |command| {
        command
            .args(["--bind", &addr.to_string(), "--token", "synthetic-token"])
            .env("HOME", root)
            .env("CODEX_HOME", root.join("codex-config"))
            .env("CLAUDE_CONFIG_DIR", root.join("provider-config"))
            .env("AGENT_SESSION_CLAUDE_BIN", &agent)
            .env("AGENT_SESSION_FAKE_TMUX_LOG", &log)
            .env("AGENT_SESSION_NOTICE_WRITERS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    while TcpStream::connect(addr).is_err() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    // The Console relay delivers an already encoded prompt, plus explicit metadata.
    let prompt = agent_session::notice::NoticeEnvelope::new(
        "dispatch.bootstrap",
        "scheduler",
        Some("dispatch-example"),
    )
    .unwrap()
    .encode("Synthetic task\n")
    .unwrap();
    let invalid: serde_json::Value = reqwest::blocking::Client::new()
        .post(format!("http://{addr}/sessions"))
        .bearer_auth("synthetic-token")
        .json(&serde_json::json!({
            "agent":"claude", "cwd":root, "id":"invalid-notice", "prompt":prompt,
            "notice_kind":"dispatch.bootstrap", "notice_source":"different",
        }))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(invalid["error"]["code"], "launch-notice-invalid");
    assert!(!state.join("sessions/invalid-notice").exists());
    let response: serde_json::Value = reqwest::blocking::Client::new()
        .post(format!("http://{addr}/sessions"))
        .bearer_auth("synthetic-token")
        .json(&serde_json::json!({
            "agent":"claude", "cwd":root, "id":"console-notice", "title":"Task",
            "prompt":prompt, "notice_kind":"dispatch.bootstrap", "notice_source":"scheduler",
            "notice_id":"dispatch-example",
        }))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(response["ok"], true, "{response}");
    let session = state.join("sessions/console-notice");
    assert_eq!(
        fs::read_to_string(session.join("prompt.md")).unwrap(),
        prompt
    );
    assert!(
        session.join("launch-notice.json").is_file(),
        "target start lost notice metadata"
    );
    assert_eq!(response["data"]["session"]["launch_notice"], "written");
    // Omitted optional notice fields are the current plain-start contract.
    let response: serde_json::Value = reqwest::blocking::Client::new()
        .post(format!("http://{addr}/sessions"))
        .bearer_auth("synthetic-token")
        .json(&serde_json::json!({"agent":"claude", "cwd":root, "id":"plain", "prompt":"Task"}))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(
        response["data"]["session"]["launch_notice"],
        "not-requested"
    );
    assert!(!state.join("sessions/plain/launch-notice.json").exists());
    assert_submitted(
        &state.join("sessions/plain/initial-prompt.json"),
        "claude",
        "Task",
    );
}

#[test]
fn claimed_launch_paste_projects_as_notice_but_unclaimed_paste_remains_user() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let state = root.join("state");
    let config = root.join("provider-config");
    let tmux_dir = root.join("fake-tmux");
    fs::create_dir(&tmux_dir).unwrap();
    let (tmux, log) = super::cli::fake_tmux(&tmux_dir);
    let agent = super::cli::fake_agent(root, "claude");
    let inner_tmux = tmux_dir.join("tmux-inner");
    fs::rename(&tmux, &inner_tmux).unwrap();
    fs::write(
        &tmux,
        r##"#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys
result = subprocess.run([os.environ['FIXTURE_TMUX_INNER'], *sys.argv[1:]])
if result.returncode == 0 and sys.argv[1] == 'paste-buffer':
    state = pathlib.Path(os.environ['FIXTURE_STATE'])
    record = json.loads((state / 'sessions/synthetic/session.json').read_text())
    provider = record['provider_resume']['session_id']
    envelope = (state / 'sessions/synthetic/prompt.md').read_text()
    wrapped = '\n\n<pasted_content id="abcd">\n' + envelope + '</pasted_content id="abcd">\n'
    row = {'type':'user','sessionId':provider,'uuid':'11111111-1111-4111-8111-111111111111',
        'cwd':record['cwd'],'version':'2.1.317','isSidechain':False,
        'timestamp':'2026-01-01T00:00:00Z','message':{'role':'user','content':wrapped}}
    project = pathlib.Path(os.environ['CLAUDE_CONFIG_DIR']) / 'projects/synthetic'
    project.mkdir(parents=True, exist_ok=True)
    (project / (provider + '.jsonl')).write_text(json.dumps(row) + '\n')
sys.exit(result.returncode)
"##,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let body = "Synthetic initial task\nSecond line\n";
    let envelope =
        agent_session::notice::NoticeEnvelope::new("dispatch.bootstrap", "scheduler", None)
            .unwrap()
            .encode(body)
            .unwrap();
    let output = run_resolved(
        "agent-session",
        &[
            "--state-dir",
            state.to_str().unwrap(),
            "--host",
            "example.invalid",
            "start",
            "--agent",
            "claude",
            "--cwd",
            root.to_str().unwrap(),
            "--id",
            "synthetic",
            "--prompt-stdin",
            "--notice-kind",
            "dispatch.bootstrap",
            "--notice-source",
            "scheduler",
            "--tmux-bin",
            tmux.to_str().unwrap(),
            "--agent-bin",
            agent.to_str().unwrap(),
            "--paste-delay-ms",
            "0",
            "--format",
            "json",
        ],
        &super::hermetic_provider_options(root)
            .with_env_remove_prefix("AGENT_SESSION_")
            .with_env("AGENT_SESSION_NOTICE_WRITERS", "1")
            .with_env("AGENT_SESSION_FAKE_TMUX_LOG", log.to_str().unwrap())
            .with_env("CLAUDE_CONFIG_DIR", config.to_str().unwrap())
            .with_env("FIXTURE_STATE", state.to_str().unwrap())
            .with_env("FIXTURE_TMUX_INNER", inner_tmux.to_str().unwrap())
            // Keep the fixture temp dir free of Python bytecode caches (#4456).
            .with_env("PYTHONDONTWRITEBYTECODE", "1")
            .with_stdin_str(body),
    );
    assert_eq!(output.code, 0, "{}", output.stderr_text());
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("sessions/synthetic/session.json")).unwrap())
            .unwrap();
    let provider = record["provider_resume"]["session_id"].as_str().unwrap();
    let wrapped =
        format!("\n\n<pasted_content id=\"abcd\">\n{envelope}</pasted_content id=\"abcd\">\n");
    let row = |uuid: &str| {
        serde_json::json!({"type":"user", "sessionId":provider,
        "uuid":uuid, "cwd":root, "version":"2.1.317", "isSidechain":false,
        "timestamp":"2026-01-01T00:00:00Z", "message":{"role":"user","content":wrapped}})
    };
    let project = config.join("projects/synthetic");
    fs::create_dir_all(&project).unwrap();
    let mut transcript = fs::OpenOptions::new()
        .append(true)
        .open(project.join(format!("{provider}.jsonl")))
        .unwrap();
    let mut unclaimed_in_session = row("22222222-2222-4222-8222-222222222222");
    unclaimed_in_session["message"]["content"] =
        serde_json::json!(wrapped.replace("Second line", "Human line"));
    writeln!(transcript, "{unclaimed_in_session}").unwrap();
    writeln!(
        transcript,
        "{}",
        row("66666666-6666-4666-8666-666666666666")
    )
    .unwrap();
    let mut human = row("55555555-5555-4555-8555-555555555555");
    human["message"]["content"] = serde_json::json!("actual human request");
    writeln!(transcript, "{human}").unwrap();
    let unclaimed_id = "33333333-3333-4333-8333-333333333333";
    let mut unclaimed = row("44444444-4444-4444-8444-444444444444");
    unclaimed["sessionId"] = serde_json::json!(unclaimed_id);
    fs::write(
        project.join(format!("{unclaimed_id}.jsonl")),
        format!("{unclaimed}\n"),
    )
    .unwrap();
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let _server = Server::spawn(root, &state, &inner_tmux, |command| {
        command
            .args(["--bind", &addr.to_string(), "--token", "synthetic-token"])
            .env("HOME", root)
            .env("CODEX_HOME", root.join("codex-config"))
            .env("CLAUDE_CONFIG_DIR", &config)
            .env("AGENT_SESSION_FAKE_TMUX_LOG", &log)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    while TcpStream::connect(addr).is_err() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    let sessions = get(addr, "/history/sessions?provider=claude");
    let list = sessions["data"]["sessions"].as_array().unwrap();
    let id = list
        .iter()
        .find(|s| s["provider_session_id"] == provider)
        .unwrap_or_else(|| panic!("missing launch history: {sessions}"))["id"]
        .as_str()
        .unwrap();
    let unclaimed_history = list
        .iter()
        .find(|s| s["provider_session_id"] == unclaimed_id)
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let claimed = list
        .iter()
        .find(|s| s["provider_session_id"] == provider)
        .unwrap();
    for field in ["first_user_prompt_preview", "prompt_preview"] {
        assert!(
            claimed[field].as_str().unwrap().contains("Human line"),
            "{field}"
        );
    }
    assert_eq!(claimed["last_user_prompt_preview"], "actual human request");
    let unclaimed_session = list
        .iter()
        .find(|s| s["provider_session_id"] == unclaimed_id)
        .unwrap();
    assert!(
        unclaimed_session["first_user_prompt_preview"]
            .as_str()
            .unwrap()
            .contains("pasted_content")
    );
    let page = get(
        addr,
        &format!("/history/sessions/{id}/messages?direction=forward"),
    );
    assert_eq!(page["data"]["messages"][0]["role"], "notice");
    assert_eq!(page["data"]["messages"][1]["role"], "user");
    assert_eq!(page["data"]["messages"][2]["role"], "user");
    assert_eq!(page["data"]["messages"][2]["text"], wrapped);
    assert_eq!(page["data"]["messages"][3]["role"], "user");
    let latest = get(
        addr,
        &format!("/history/sessions/{id}/messages?direction=latest"),
    );
    assert_eq!(latest["data"]["messages"][0]["role"], "notice");
    assert_eq!(latest["data"]["messages"][1]["role"], "user");
    assert_eq!(latest["data"]["messages"][2]["role"], "user");
    assert_eq!(latest["data"]["messages"][3]["role"], "user");
    let latest = get(
        addr,
        &format!("/history/sessions/{id}/messages?direction=latest&limit=1"),
    );
    assert_eq!(latest["data"]["messages"][0]["role"], "user");
    let cursor = latest["data"]["older_cursor"].as_str().unwrap();
    let older = get(
        addr,
        &format!("/history/sessions/{id}/messages?direction=older&limit=1&cursor={cursor}"),
    );
    assert_eq!(older["data"]["messages"][0]["role"], "user");
    let cursor = older["data"]["older_cursor"].as_str().unwrap();
    let older = get(
        addr,
        &format!("/history/sessions/{id}/messages?direction=older&limit=1&cursor={cursor}"),
    );
    assert_eq!(older["data"]["messages"][0]["role"], "user");
    let cursor = older["data"]["older_cursor"].as_str().unwrap();
    let older = get(
        addr,
        &format!("/history/sessions/{id}/messages?direction=older&limit=1&cursor={cursor}"),
    );
    assert_eq!(older["data"]["messages"][0]["role"], "notice");
    let page = get(
        addr,
        &format!("/history/sessions/{unclaimed_history}/messages?direction=forward"),
    );
    assert_eq!(page["data"]["messages"][0]["role"], "user");
    let receipt_path = state.join("sessions/synthetic/launch-notice.json");
    let original_receipt = fs::read(&receipt_path).unwrap();
    let mut receipt: serde_json::Value = serde_json::from_slice(&original_receipt).unwrap();
    receipt["source"] = serde_json::json!("other");
    fs::write(&receipt_path, serde_json::to_vec(&receipt).unwrap()).unwrap();
    let page = get(
        addr,
        &format!("/history/sessions/{id}/messages?direction=forward"),
    );
    assert_eq!(page["data"]["messages"][0]["role"], "user");
    fs::write(&receipt_path, &original_receipt).unwrap();
    let mut record: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("sessions/synthetic/session.json")).unwrap())
            .unwrap();
    record["runtime"]["generation"] = serde_json::json!(2);
    fs::write(
        state.join("sessions/synthetic/session.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    let page = get(
        addr,
        &format!("/history/sessions/{id}/messages?direction=forward"),
    );
    assert_eq!(page["data"]["messages"][0]["role"], "notice");
    record["runtime"]["generation"] = serde_json::json!(1);
    fs::write(
        state.join("sessions/synthetic/session.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    let mut wrong_provider: serde_json::Value = serde_json::from_slice(&original_receipt).unwrap();
    wrong_provider["provider_session_id"] = serde_json::json!("different-provider-session");
    fs::write(&receipt_path, serde_json::to_vec(&wrong_provider).unwrap()).unwrap();
    let page = get(
        addr,
        &format!("/history/sessions/{id}/messages?direction=forward"),
    );
    assert_eq!(page["data"]["messages"][0]["role"], "user");
    fs::write(&receipt_path, &original_receipt).unwrap();
    let mut changed = row("11111111-1111-4111-8111-111111111111");
    changed["message"]["content"] = serde_json::json!(wrapped.replace("Second line", "Other line"));
    fs::write(
        project.join(format!("{provider}.jsonl")),
        format!("{changed}\n"),
    )
    .unwrap();
    let page = get(
        addr,
        &format!("/history/sessions/{id}/messages?direction=forward"),
    );
    assert_eq!(page["data"]["messages"][0]["role"], "user");
}

#[test]
fn notice_start_stages_exact_encoded_stdin_for_both_providers() {
    let body = "  Synthetic initial task\r\n\nUnicode 本文\n";
    let expected =
        agent_session::notice::NoticeEnvelope::new("dispatch.bootstrap", "scheduler", None)
            .unwrap()
            .encode(body)
            .unwrap();
    for provider in ["claude", "codex"] {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let (tmux, log) = super::cli::fake_tmux(temp.path());
        let agent = super::cli::fake_agent(temp.path(), provider);
        let output = run_resolved(
            "agent-session",
            &[
                "--state-dir",
                state.to_str().unwrap(),
                "--host",
                "example.invalid",
                "start",
                "--agent",
                provider,
                "--cwd",
                temp.path().to_str().unwrap(),
                "--id",
                "synthetic",
                "--prompt-stdin",
                "--notice-kind",
                "dispatch.bootstrap",
                "--notice-source",
                "scheduler",
                "--tmux-bin",
                tmux.to_str().unwrap(),
                "--agent-bin",
                agent.to_str().unwrap(),
                "--paste-delay-ms",
                "0",
                "--format",
                "json",
            ],
            &super::hermetic_provider_options(temp.path())
                .with_env_remove_prefix("AGENT_SESSION_")
                .with_env("AGENT_SESSION_NOTICE_WRITERS", "1")
                .with_env("AGENT_SESSION_FAKE_TMUX_LOG", log.to_str().unwrap())
                // Keep the fixture temp dir free of Python bytecode caches (#4456).
                .with_env("PYTHONDONTWRITEBYTECODE", "1")
                .with_stdin_str(body),
        );
        assert_eq!(
            output.code,
            0,
            "{} {}",
            output.stdout_text(),
            output.stderr_text()
        );
        assert_eq!(
            fs::read(state.join("sessions/synthetic/prompt.md")).unwrap(),
            expected.as_bytes()
        );
        assert!(!output.stdout_text().contains(body));
        let origin_path = state
            .join("input-origin")
            .join(format!("{}.json", super::coordination::digest("synthetic")));
        let records: serde_json::Value =
            serde_json::from_slice(&fs::read(origin_path).unwrap()).unwrap();
        assert_eq!(records[0]["kind"], "notice");
        assert_eq!(records[0]["hash"], super::coordination::digest(&expected));
        let receipt = state.join("sessions/synthetic/launch-notice.json");
        assert!(
            receipt.is_file(),
            "{provider} must write launch-notice.json"
        );
        assert_eq!(output.stdout_json()["data"]["launch_notice"], "written");
        let receipt_json: serde_json::Value =
            serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
        assert_submitted(&receipt, provider, &expected);
        assert_eq!(receipt_json["launch"]["session_id"], "synthetic");
        assert_eq!(receipt_json["kind"], "dispatch.bootstrap");
        assert_eq!(receipt_json["source"], "scheduler");
        assert_eq!(receipt_json["bytes"], expected.len());
        assert_eq!(
            receipt_json["sha256"],
            super::coordination::digest(&expected)
        );
        if provider == "claude" {
            assert!(
                receipt_json["provider_session_id"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty()),
                "claude launch receipt must pin provider_session_id: {receipt_json}"
            );
        } else {
            assert!(
                receipt_json["provider_session_id"].is_null(),
                "fresh codex launch receipt starts unbound until conversation id capture: {receipt_json}"
            );
        }
        assert!(
            super::cli::tmux_calls(&log)
                .iter()
                .any(|call| call[0] == "load-buffer")
        );
    }
}

#[test]
fn session_list_skips_only_receipt_bound_launch_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let state = root.join("state");
    let config = root.join("provider-config");
    let (tmux, log) = super::cli::fake_tmux(root);
    let agent = super::cli::fake_agent(root, "claude");
    let inner_tmux = root.join("tmux-inner");
    fs::rename(&tmux, &inner_tmux).unwrap();
    fs::write(
        &tmux,
        r##"#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys
result = subprocess.run([os.environ['FIXTURE_TMUX_INNER'], *sys.argv[1:]])
if result.returncode == 0 and sys.argv[1] == 'paste-buffer':
    state = pathlib.Path(os.environ['FIXTURE_STATE'])
    record = json.loads((state / 'sessions/synthetic/session.json').read_text())
    provider = record['provider_resume']['session_id']
    envelope = (state / 'sessions/synthetic/prompt.md').read_text()
    wrapped = '\n\n<pasted_content id="abcd">\n' + envelope + '</pasted_content id="abcd">\n'
    row = {'type':'user','sessionId':provider,'uuid':'11111111-1111-4111-8111-111111111111',
        'cwd':record['cwd'],'version':'2.1.317','isSidechain':False,
        'timestamp':'2026-01-01T00:00:00Z','message':{'role':'user','content':wrapped}}
    project = pathlib.Path(os.environ['CLAUDE_CONFIG_DIR']) / 'projects/synthetic'
    project.mkdir(parents=True, exist_ok=True)
    (project / (provider + '.jsonl')).write_text(json.dumps({'type':'mode','sessionId':provider,'cwd':record['cwd'],'isSidechain':False}) + '\n')
    (state / 'launch-row.jsonl').write_text(json.dumps(row) + '\n')
sys.exit(result.returncode)
"##,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let body = "Synthetic initial task\nSecond line\n";
    let envelope =
        agent_session::notice::NoticeEnvelope::new("dispatch.bootstrap", "scheduler", None)
            .unwrap()
            .encode(body)
            .unwrap();
    let output = run_resolved(
        "agent-session",
        &[
            "--state-dir",
            state.to_str().unwrap(),
            "--host",
            "example.invalid",
            "start",
            "--agent",
            "claude",
            "--cwd",
            root.to_str().unwrap(),
            "--id",
            "synthetic",
            "--prompt-stdin",
            "--notice-kind",
            "dispatch.bootstrap",
            "--notice-source",
            "scheduler",
            "--tmux-bin",
            tmux.to_str().unwrap(),
            "--agent-bin",
            agent.to_str().unwrap(),
            "--paste-delay-ms",
            "0",
            "--format",
            "json",
        ],
        &super::hermetic_provider_options(root)
            .with_env_remove_prefix("AGENT_SESSION_")
            .with_env("AGENT_SESSION_NOTICE_WRITERS", "1")
            .with_env("AGENT_SESSION_FAKE_TMUX_LOG", log.to_str().unwrap())
            .with_env("CLAUDE_CONFIG_DIR", config.to_str().unwrap())
            .with_env("FIXTURE_STATE", state.to_str().unwrap())
            .with_env("FIXTURE_TMUX_INNER", inner_tmux.to_str().unwrap())
            // Keep the fixture temp dir free of Python bytecode caches (#4456).
            .with_env("PYTHONDONTWRITEBYTECODE", "1")
            .with_stdin_str(body),
    );
    assert_eq!(output.code, 0, "{}", output.stderr_text());
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("sessions/synthetic/session.json")).unwrap())
            .unwrap();
    let provider = record["provider_resume"]["session_id"].as_str().unwrap();
    let wrapped =
        format!("\n\n<pasted_content id=\"abcd\">\n{envelope}</pasted_content id=\"abcd\">\n");
    let row = |uuid: &str| {
        serde_json::json!({"type":"user", "sessionId":provider,
        "uuid":uuid, "cwd":root, "version":"2.1.317", "isSidechain":false,
        "timestamp":"2026-01-01T00:00:00Z", "message":{"role":"user","content":wrapped}})
    };
    let project = config.join("projects/synthetic");
    fs::create_dir_all(&project).unwrap();
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let identity = &record["delete_tmux_identity"];
    let pane = format!(
        "{}|1|99|{}|100|{}|{}|0|0",
        record["tmux_session"].as_str().unwrap(),
        identity["session_id"].as_str().unwrap(),
        identity["pane_id"].as_str().unwrap(),
        identity["pane_pid"],
    );
    let inventory_tmux = root.join("tmux-with-inventory");
    let inner = shell_words::quote(inner_tmux.to_str().unwrap());
    let pane = shell_words::quote(&pane);
    super::cli::write_executable(
        &inventory_tmux,
        &format!(
            r#"#!/bin/sh
if [ "$1" = list-panes ]; then
    printf '%s\n' {pane}
    exit 0
fi
exec {inner} "$@"
"#,
        ),
    );
    let _server = Server::spawn(root, &state, &inventory_tmux, |command| {
        command
            .args(["--bind", &addr.to_string(), "--token", "synthetic-token"])
            .env("HOME", root)
            .env("CODEX_HOME", root.join("codex-config"))
            .env("CLAUDE_CONFIG_DIR", &config)
            .env("AGENT_SESSION_FAKE_TMUX_LOG", &log)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    while TcpStream::connect(addr).is_err() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let sessions = get(addr, "/sessions");
        let session = &sessions["data"]["sessions"][0];
        if session["last_prompt_state"] == "current" {
            assert!(
                session.get("last_prompt").is_none(),
                "launch row leaked: {session}"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "projection did not become current: {session}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut launch_transcript = fs::OpenOptions::new()
        .append(true)
        .open(project.join(format!("{provider}.jsonl")))
        .unwrap();
    launch_transcript
        .write_all(&fs::read(state.join("launch-row.jsonl")).unwrap())
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let sessions = get(addr, "/sessions");
        let session = &sessions["data"]["sessions"][0];
        if session["last_prompt_state"] == "current" {
            assert!(
                session.get("last_prompt").is_none(),
                "late launch row leaked: {session}"
            );
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut transcript = fs::OpenOptions::new()
        .append(true)
        .open(project.join(format!("{provider}.jsonl")))
        .unwrap();
    let mut unclaimed_in_session = row("22222222-2222-4222-8222-222222222222");
    unclaimed_in_session["message"]["content"] =
        serde_json::json!(wrapped.replace("Second line", "Human line"));
    writeln!(transcript, "{unclaimed_in_session}").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let sessions = get(addr, "/sessions");
        let session = &sessions["data"]["sessions"][0];
        if session["last_prompt"]["text"]
            .as_str()
            .is_some_and(|text| text.contains("Human line"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "unclaimed prompt not projected: {session}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn recovery_f1_resume_pins_late_first_capture_before_generation_change() {
    assert_late_first_capture(false);
}

#[test]
fn submitted_notice_resume_pins_late_first_capture_before_generation_change() {
    assert_late_first_capture(true);
}

fn assert_late_first_capture(submitted: bool) {
    use serde_json::{Value, json};
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let state = root.join("state");
    let home = root.join("codex-home");
    let (tmux, log) = super::cli::fake_tmux(root);
    let agent = super::cli::fake_agent(root, "codex");
    let session = super::cli::write_resumable_session_record_with_agent_bin(
        &state,
        "late",
        "codex",
        "hs-codex-late",
        root,
        &[],
        Some(&agent),
    );
    let path = session.join("session.json");
    let read = |path: &Path| serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap();
    let mut record = read(&path);
    record.as_object_mut().unwrap().remove("provider_resume");
    fs::write(&path, record.to_string()).unwrap();
    let text = "<!-- agent-notice:v1 kind=runtime.resume source=fixture -->\n\nLaunch\n";
    let receipt = session.join("launch-notice.json");
    let mut binding = json!({
        "launch":{"session_id":"late","incarnation":record["runtime"]["launch_id"],"generation":1,"profile":null},
        "kind":"runtime.resume","source":"fixture","bytes":text.len(),"sha256":super::coordination::digest(text)
    });
    if submitted {
        binding["schema_version"] = json!("agent-session.initial-prompt.v1");
        binding["state"] = json!("submitted");
        binding["provider"] = json!("codex");
    }
    fs::write(&receipt, binding.to_string()).unwrap();
    fs::set_permissions(&receipt, fs::Permissions::from_mode(0o600)).unwrap();
    fs::create_dir_all(home.join("sessions")).unwrap();
    let meta = json!({"type":"session_meta","timestamp":"2000-01-01T00:00:30Z",
        "payload":{"id":"late-thread","cwd":root,"source":"cli","timestamp":"2000-01-01T00:00:30Z"}});
    fs::write(home.join("sessions/late.jsonl"), format!("{meta}\n")).unwrap();
    let result = super::cli::run(
        root,
        &[
            "--state-dir",
            state.to_str().unwrap(),
            "resume",
            "late",
            "--tmux-bin",
            tmux.to_str().unwrap(),
            "--format",
            "json",
        ],
        &[
            ("CODEX_HOME", home.to_str().unwrap()),
            ("AGENT_SESSION_FAKE_TMUX_LOG", log.to_str().unwrap()),
            ("AGENT_SESSION_FAKE_TMUX_HAS_SESSION", "0"),
        ],
    );
    assert_eq!(result.code, 0, "{}", result.stdout_text());
    let resumed = read(&path);
    assert_eq!(resumed["runtime"]["generation"], 2);
    assert_eq!(resumed["provider_resume"]["session_id"], "late-thread");
    binding["provider_session_id"] = json!("late-thread");
    assert_eq!(read(&receipt), binding);
}

fn assert_submitted(path: &Path, provider: &str, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    assert!(path.is_file());
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let raw = fs::read_to_string(path).unwrap();
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value["schema_version"], "agent-session.initial-prompt.v1");
    assert_eq!(value["provider"], provider);
    assert_eq!(value["state"], "submitted");
    assert_eq!(value["sha256"], super::coordination::digest(text));
    assert_eq!(value["bytes"], text.len());
    assert!(value.get("offset").is_none());
    assert!(value.get("row_sha256").is_none());
    assert!(!raw.contains(text));
}

#[test]
fn ordinary_initial_prompt_records_the_staged_bytes_without_notice_intent() {
    let prompt =
        "<!-- agent-notice:v1 kind=dispatch.bootstrap source=fixture -->\n\nOrdinary input";
    for provider in ["claude", "codex"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let state = root.join("state");
        let (tmux, log) = super::cli::fake_tmux(root);
        let agent = super::cli::fake_agent(root, provider);
        let output = run_resolved(
            "agent-session",
            &[
                "--state-dir",
                state.to_str().unwrap(),
                "--host",
                "example.invalid",
                "start",
                "--agent",
                provider,
                "--cwd",
                root.to_str().unwrap(),
                "--id",
                "plain",
                "--prompt-stdin",
                "--tmux-bin",
                tmux.to_str().unwrap(),
                "--agent-bin",
                agent.to_str().unwrap(),
                "--paste-delay-ms",
                "0",
                "--format",
                "json",
            ],
            &super::hermetic_provider_options(root)
                .with_env_remove_prefix("AGENT_SESSION_")
                .with_env("AGENT_SESSION_FAKE_TMUX_LOG", log.to_str().unwrap())
                .with_env("PYTHONDONTWRITEBYTECODE", "1")
                .with_stdin_str(prompt),
        );
        assert_eq!(output.code, 0, "{}", output.stderr_text());
        assert_eq!(
            output.stdout_json()["data"]["launch_notice"],
            "not-requested"
        );
        let dir = state.join("sessions/plain");
        assert!(!dir.join("launch-notice.json").exists());
        assert_submitted(&dir.join("initial-prompt.json"), provider, prompt);
    }
}

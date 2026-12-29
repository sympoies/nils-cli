use super::cli::{
    data, fake_tmux, run, tmux_calls, write_executable,
    write_resumable_session_record_with_agent_bin,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::fs;

fn launch(
    dir: &std::path::Path,
    command: &str,
    args: &[&str],
) -> (nils_test_support::cmd::CmdOutput, Vec<Vec<String>>) {
    let state = dir.join("state");
    let (tmux, log) = fake_tmux(dir);
    let agent = dir.join("codex");
    write_executable(
        &agent,
        r#"#!/bin/sh
touch "$CODEX_HOME/invoked"
[ "$1" = --help ] || exit 1
echo '  --no-daemon  Run locally' >&2
"#,
    );
    let mut argv = vec![
        "--state-dir",
        state.to_str().unwrap(),
        command,
        "--agent",
        "codex",
        "--id",
        "options",
        "--prompt",
        "fixture",
        "--format",
        "json",
        "--agent-bin",
        agent.to_str().unwrap(),
        "--tmux-bin",
        tmux.to_str().unwrap(),
    ];
    if command == "start" {
        argv.extend(["--paste-delay-ms", "0"]);
    }
    for arg in args {
        argv.extend(["--agent-arg", arg]);
    }
    let output = run(
        dir,
        &argv,
        &[
            ("AGENT_SESSION_FAKE_TMUX_LOG", log.to_str().unwrap()),
            ("CODEX_HOME", dir.to_str().unwrap()),
            ("AGENT_SESSION_CODEX_CAPTURE_TIMEOUT_MS", "10"),
        ],
    );
    (output, tmux_calls(&log))
}

fn refused(command: &str, args: &[&str]) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let (output, calls) = launch(dir, command, args);
    assert_eq!(output.code, 64, "{args:?}");
    let error = &output.stdout_json()["error"];
    assert_eq!(error["code"], "reserved-agent-arg");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("only options") && message.contains("start --resume"));
    assert!(!output.stdout_text().contains("CANARY"));
    assert!(!output.stderr_text().contains("CANARY"));
    assert!(!dir.join("state/sessions/options/session.json").exists());
    assert!(!dir.join("invoked").exists());
    assert!(!calls.iter().any(|call| call[0] == "new-session"));
}

#[test]
fn start_accepts_only_options_and_their_values() {
    for args in [
        &["resume", "CANARY"][..],
        &["exec"],
        &["CANARY"],
        &[""],
        &["-"],
        &["--"],
        &["--", "CANARY"],
        &["--oss", "CANARY"],
        &["--model=m", "CANARY"],
        &["-m", "m", "CANARY"],
        &["--unknown", "CANARY"],
        &["-x", "CANARY"],
        &["--unknown=m", "CANARY"],
        &["-m", "--", "CANARY"],
        &["-m", "--search", "CANARY"],
        &["-c", "-"],
        &["--output-schema", "CANARY"],
        &["--image=one", "CANARY"],
        &["-i", "one", "two", "--search", "CANARY"],
        &["--=CANARY"],
    ] {
        refused("start", args);
    }
}

#[test]
fn run_accepts_only_options_and_their_values() {
    refused("run", &["--output-schema", "schema.json", "CANARY"]);
    refused("run", &["--ask-for-approval", "CANARY"]);
}

#[test]
fn run_preserves_codex_exec_options() {
    preserved(
        "run",
        &[
            "-s",
            "read-only",
            "--thread-source",
            "example",
            "--cyber-access-program",
            "example",
            "--output-schema",
            "schema.json",
            "--color",
            "never",
            "-o",
            "result.txt",
            "--output-last-message",
            "other.txt",
        ],
    );
}

#[test]
fn start_isolates_configured_codex_once_and_leaves_remote_connections_alone() {
    for (args, expected) in [
        (&["-c", "model=example"][..], 1),
        (&["--no-daemon"], 1),
        (&["--remote", "unix://"], 0),
        (&["--remote=unix://"], 0),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (output, calls) = launch(tmp.path(), "start", args);
        assert_eq!(output.code, 0, "{}", output.stdout_text());
        let launch = calls.iter().find(|call| call[0] == "new-session").unwrap();
        assert_eq!(
            launch.iter().filter(|arg| *arg == "--no-daemon").count(),
            expected,
            "{args:?}"
        );
        assert_eq!(&launch[launch.len() - args.len()..], args);
    }
}

#[test]
fn start_preserves_codex_options_and_values() {
    let mut args = vec![
        "-m",
        "first",
        "--model",
        "second",
        "--model=third",
        "-mfourth",
        "-cmodel=inline",
        "--config=model=long",
        "--config",
        "model=example",
        "--enable",
        "apps",
        "--disable",
        "multi_agent",
        "--future",
        "--future=value",
        "--search",
        "--oss",
        "--image",
        "one.png",
        "two.png",
        "--remote",
        "unix://",
        "--remote-auth-token-env",
        "EXAMPLE",
        "--env",
        "example",
        "--local-provider",
        "ollama",
        "-p",
        "example",
        "--sandbox",
        "read-only",
        "-a",
        "never",
        "--add-dir",
        ".",
    ];
    for setting in [
        "model='test model'",
        "model_reasoning_effort=high",
        "model_auto_compact_token_limit=40000",
        "model_context_window=64000",
        "model_provider=example",
        "web_search=disabled",
        "model_providers.example.name='Example'",
        "model_providers.example.wire_api=responses",
        "model_providers.example.requires_openai_auth=false",
        "model_providers.example.base_url='https://example.invalid'",
        "features.default_mode_request_user_input=true",
        "features.apps=true",
        "features.multi_agent=false",
        "shell_environment_policy.set.EXAMPLE='two words; $(literal)'",
        "mcp_servers.example={ command = 'example' }",
        "mcp_servers.example.enabled=false",
        "model='test model'",
    ] {
        args.extend(["-c", setting]);
    }
    preserved("start", &args);
}

fn preserved(command: &str, args: &[&str]) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let (output, calls) = launch(dir, command, args);
    assert_eq!(
        output.code,
        0,
        "{} {}",
        output.stdout_text(),
        output.stderr_text()
    );
    let record: Value =
        serde_json::from_slice(&fs::read(dir.join("state/sessions/options/session.json")).unwrap())
            .unwrap();
    assert_eq!(record["agent_args"], json!(args));
    let launch = calls
        .into_iter()
        .find(|call| call[0] == "new-session")
        .unwrap();
    if command == "run" {
        assert!(launch.last().unwrap().contains(&args.join(" ")));
        assert!(!launch.last().unwrap().contains("--no-daemon"));
    } else {
        assert_eq!(&launch[launch.len() - args.len()..], args);
    }
}

#[test]
fn stored_record_requires_options() {
    stored("record");
}

#[test]
fn stored_sidecar_requires_options() {
    stored("sidecar");
}

#[test]
fn stored_options_checked_before_history_capture() {
    stored("history");
}

fn stored(source: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let state = dir.join("state");
    let (tmux, log) = fake_tmux(dir);
    let agent = dir.join("codex");
    write_executable(&agent, "#!/bin/sh\ntouch \"$CODEX_HOME/invoked\"\nexit 1\n");
    let session = write_resumable_session_record_with_agent_bin(
        &state,
        "stored",
        "codex",
        "hs-stored",
        dir,
        &[
            "resume",
            "resume-session-id",
            "--cd",
            dir.to_str().unwrap(),
            "--no-alt-screen",
        ],
        Some(&agent),
    );
    let path = session.join("session.json");
    let sidecar = session.join("resume.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["agent_args"] = json!(["--model", "example", "CANARY"]);
    if source == "sidecar" {
        let saved = json!({
            "schema_version":"agent-session.resume.v1",
            "provider_resume":record["provider_resume"],
            "agent_args":record["agent_args"]
        });
        fs::write(&sidecar, saved.to_string()).unwrap();
        record["agent_args"] = json!([]);
    } else if source == "history" {
        record.as_object_mut().unwrap().remove("provider_resume");
        record["runtime"]["generation"] = json!(2);
        fs::create_dir_all(dir.join("sessions")).unwrap();
        let meta = json!({"type":"session_meta","payload":{
            "id":"resume-session-id","cwd":dir,"source":"cli","timestamp":"2000-01-01T00:00:30Z"
        }});
        fs::write(dir.join("sessions/example.jsonl"), meta.to_string()).unwrap();
    }
    fs::write(&path, record.to_string()).unwrap();
    let before = fs::read(&path).unwrap();
    let sidecar_before = fs::read(&sidecar).ok();
    let env = [
        ("CODEX_HOME", dir.to_str().unwrap()),
        ("AGENT_SESSION_TMUX_BIN", tmux.to_str().unwrap()),
        ("AGENT_SESSION_FAKE_TMUX_LOG", log.to_str().unwrap()),
        ("AGENT_SESSION_FAKE_TMUX_HAS_SESSION", "0"),
    ];
    let resume = run(
        dir,
        &[
            "--state-dir",
            state.to_str().unwrap(),
            "resume",
            "stored",
            "--format",
            "json",
        ],
        &env,
    );
    if source == "history" {
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    assert_eq!(resume.code, 65);
    let error = &resume.stdout_json()["error"];
    assert_eq!(error["code"], "session-not-resumable");
    assert!(error["message"].as_str().unwrap().contains("only options"));
    assert!(!resume.stdout_text().contains("CANARY"));
    assert!(!resume.stderr_text().contains("CANARY"));
    let list = run(
        dir,
        &[
            "--state-dir",
            state.to_str().unwrap(),
            "list",
            "--format",
            "json",
        ],
        &env,
    );
    assert_eq!(list.code, 0);
    assert_eq!(data(&list.stdout_json())[0]["resumable"], false);
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(fs::read(sidecar).ok(), sidecar_before);
    assert!(!dir.join("invoked").exists());
    assert!(!tmux_calls(&log).iter().any(|call| call[0] == "new-session"));
}

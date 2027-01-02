//! Hook and notify capture into the conversation archive, through the real
//! `activity hook` and `activity notify` commands.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};

use nils_test_support::cmd::{CmdOutput, run_resolved};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::cli::{data, fake_agent, fake_tmux, run};

/// The hook stops after 150 ms, also when its row is not stored yet. A debug
/// build with this waits for the row. Keep the production deadline for the slow
/// and blocked storage probes.
pub(super) const WAIT_FOR_ARCHIVE: (&str, &str) = ("NILS_AGENT_SESSION_TEST_WAIT_FOR_ARCHIVE", "1");

struct Session {
    tmp: tempfile::TempDir,
    id: String,
    runtime_id: String,
    provider_id: Option<String>,
    state_arg: String,
    archive: PathBuf,
}

fn start(agent: &str) -> Session {
    start_with(agent, &["--role", "aide"])
}

fn start_with(agent: &str, role: &[&str]) -> Session {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let state_dir = tmp.path().join("state");
    let cwd = tmp.path().join("repo");
    fs::create_dir_all(&cwd).expect("repo dir");
    let (tmux_bin, tmux_log) = fake_tmux(tmp.path());
    let agent_bin = fake_agent(tmp.path(), agent);
    let state_arg = state_dir.to_string_lossy().to_string();
    let cwd = cwd.to_string_lossy();
    let (tmux_arg, agent_arg) = (tmux_bin.to_string_lossy(), agent_bin.to_string_lossy());
    let base: &[&str] = &[
        "--state-dir",
        &state_arg,
        "start",
        "--agent",
        agent,
        "--cwd",
        &cwd,
        "--tmux-bin",
        &tmux_arg,
        "--agent-bin",
        &agent_arg,
        "--paste-delay-ms",
        "0",
        "--format",
        "json",
    ];
    let args = [base, role].concat();
    let output = run(
        tmp.path(),
        &args,
        &[(
            "AGENT_SESSION_FAKE_TMUX_LOG",
            tmux_log.to_string_lossy().as_ref(),
        )],
    );
    assert_eq!(output.code, 0, "stderr={}", output.stderr_text());
    let id = data(&output.stdout_json())["id"]
        .as_str()
        .expect("id")
        .to_string();
    let record: Value = serde_json::from_str(
        &fs::read_to_string(state_dir.join("sessions").join(&id).join("session.json"))
            .expect("record"),
    )
    .expect("record json");
    let runtime_id = record["runtime"]["launch_id"]
        .as_str()
        .expect("runtime id")
        .to_string();
    let archive = tmp.path().join("archive");
    Session {
        tmp,
        id,
        runtime_id,
        provider_id: record["provider_resume"]["session_id"]
            .as_str()
            .map(str::to_owned),
        state_arg,
        archive,
    }
}

impl Session {
    fn hook(&self, agent: &str, payload: &Value) -> CmdOutput {
        let archive = self.archive.to_string_lossy().to_string();
        let envs = [
            ("AGENT_SESSION_ID", self.id.as_str()),
            ("AGENT_SESSION_RUNTIME_ID", self.runtime_id.as_str()),
            ("AGENT_SESSION_STATE_DIR", self.state_arg.as_str()),
            ("AGENT_SESSION_ARCHIVE_DIR", archive.as_str()),
            WAIT_FOR_ARCHIVE,
            ("AGENT_SESSION_ARCHIVE_ROLES", "aide"),
        ];
        let options = super::hermetic_provider_options(self.tmp.path())
            .with_env(
                "XDG_CONFIG_HOME",
                self.tmp.path().join("config").to_str().unwrap(),
            )
            .with_envs(&envs)
            .with_stdin_str(&payload.to_string());
        run_resolved(
            "agent-session",
            &["activity", "hook", "--agent", agent],
            &options,
        )
    }

    fn notify(&self, payload: &Value) -> CmdOutput {
        let archive = self.archive.to_string_lossy().to_string();
        let envs = [
            ("AGENT_SESSION_ID", self.id.as_str()),
            ("AGENT_SESSION_RUNTIME_ID", self.runtime_id.as_str()),
            ("AGENT_SESSION_STATE_DIR", self.state_arg.as_str()),
            ("AGENT_SESSION_ARCHIVE_DIR", archive.as_str()),
            WAIT_FOR_ARCHIVE,
            ("AGENT_SESSION_ARCHIVE_ROLES", "aide"),
        ];
        run(
            self.tmp.path(),
            &[
                "activity",
                "notify",
                "--agent",
                "codex",
                &payload.to_string(),
            ],
            &envs,
        )
    }

    /// The helper call that agent-hook makes for the archive alone.
    fn archive_hook(&self, agent: &str, payload: &Value, envs: &[(&str, &str)]) -> CmdOutput {
        let options = super::hermetic_provider_options(self.tmp.path())
            .with_env("AGENT_SESSION_ID", &self.id)
            .with_env("AGENT_SESSION_RUNTIME_ID", &self.runtime_id)
            .with_env("AGENT_SESSION_STATE_DIR", &self.state_arg)
            .with_env("AGENT_SESSION_ARCHIVE_DIR", self.archive.to_str().unwrap())
            .with_env("AGENT_SESSION_ARCHIVE_ROLES", "aide")
            .with_envs(envs)
            .with_stdin_str(&payload.to_string());
        run_resolved(
            "agent-session",
            &[
                "activity",
                "hook",
                "--agent",
                agent,
                "--event",
                "ConversationArchive",
            ],
            &options,
        )
    }

    /// The same call, left running so that the test can stop it. Keep the
    /// returned home until the child has exited.
    fn spawn_archive_hook(
        &self,
        agent: &str,
        payload: &Value,
    ) -> (Child, nils_test_support::hermetic::HermeticHome) {
        use std::io::Write;
        let (mut command, home) =
            nils_test_support::hermetic::command(nils_test_support::bin::resolve("agent-session"));
        let mut child = command
            .args(["activity", "hook", "--agent", agent])
            .args(["--event", "ConversationArchive"])
            .current_dir(self.tmp.path())
            .env("AGENT_SESSION_ID", &self.id)
            .env("AGENT_SESSION_RUNTIME_ID", &self.runtime_id)
            .env("AGENT_SESSION_STATE_DIR", &self.state_arg)
            .env("AGENT_SESSION_ARCHIVE_DIR", &self.archive)
            .env("AGENT_SESSION_ARCHIVE_ROLES", "aide")
            .env(WAIT_FOR_ARCHIVE.0, WAIT_FOR_ARCHIVE.1)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(payload.to_string().as_bytes()).unwrap();
        (child, home)
    }

    /// Finished rows in the spool, without the temporary file of a row that is
    /// still being written.
    fn receipts(&self) -> usize {
        fs::read_dir(self.tmp.path().join("archive.spool"))
            .into_iter()
            .flatten()
            .filter(|entry| {
                let path = entry.as_ref().unwrap().path();
                path.extension()
                    .is_some_and(|extension| extension == "json")
            })
            .count()
    }

    fn spooled(&self) -> usize {
        fs::read_dir(self.tmp.path().join("archive.spool"))
            .into_iter()
            .flatten()
            .count()
    }

    fn turn_file(&self) -> PathBuf {
        Path::new(&self.state_arg)
            .join("sessions")
            .join(&self.id)
            .join("archive-turn.json")
    }

    fn rows(&self) -> Vec<Value> {
        let mut rows = Vec::new();
        collect(&self.archive, &mut rows);
        rows
    }
}

fn collect(dir: &Path, rows: &mut Vec<Value>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect(&path, rows);
        } else if path.extension().is_some_and(|ext| ext == "jsonl") {
            for line in fs::read_to_string(&path).expect("read").lines() {
                rows.push(serde_json::from_str(line).expect("row"));
            }
        }
    }
}

#[test]
fn codex_hook_and_notify_for_one_turn_archive_one_prompt_and_one_final_answer() {
    let session = start("codex");
    let prompt = json!({
        "hook_event_name": "UserPromptSubmit", "session_id": "thread-1", "turn_id": "turn-1",
        "prompt": "List the open follow-ups.", "model": "example-model"
    });
    let stop = json!({
        "hook_event_name": "Stop", "session_id": "thread-1", "turn_id": "turn-1",
        "last_assistant_message": "Two follow-ups are open.", "model": "example-model"
    });
    assert_eq!(session.hook("codex", &prompt).code, 0);
    assert_eq!(session.hook("codex", &stop).code, 0);
    let notify = session.notify(&json!({
        "type": "agent-turn-complete", "thread-id": "thread-1", "turn-id": "turn-1",
        "input-messages": ["List the open follow-ups."],
        "last-assistant-message": "Two follow-ups are open."
    }));
    assert_eq!(notify.code, 0, "stderr={}", notify.stderr_text());
    let rows = session.rows();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["cls"], "human");
    assert_eq!(rows[1]["cls"], "final");
    assert_eq!(rows[1]["text"], "Two follow-ups are open.");
    assert_eq!(rows[1]["harness"], "codex");
    assert_eq!(rows[1]["stop_reason"], Value::Null);
    assert_eq!(rows[0]["role"], "aide");
    assert_eq!(rows[0]["session_id"], session.id.as_str());
}

#[test]
fn claude_prompt_and_stop_hooks_archive_one_prompt_and_one_final_answer_and_replays_add_nothing() {
    let session = start("claude");
    let prompt = json!({
        "hook_event_name": "UserPromptSubmit", "session_id": session.provider_id,
        "prompt_id": "prompt-1", "prompt": "Summarize the release notes.", "effort": {"level": "high"}
    });
    let stop = json!({
        "hook_event_name": "Stop", "session_id": session.provider_id, "prompt_id": "prompt-1",
        "last_assistant_message": "Three fixes and one feature.", "model":"sample", "effort": {"level": "high"}
    });
    for _ in 0..2 {
        assert_eq!(session.hook("claude", &prompt).code, 0);
        assert_eq!(session.hook("claude", &stop).code, 0);
    }
    let rows = session.rows();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["turn_id"], rows[1]["turn_id"]);
    assert_eq!(rows[1]["effort"], "high");
    assert_eq!(rows[1]["model"], "sample");
    assert_eq!(rows[1]["harness"], "claude");
    assert_eq!(rows[0]["turn_id"], "prompt-1");
    assert_eq!(
        rows[0]["provider_session_id"],
        session.provider_id.as_deref().expect("bound provider")
    );
    for row in rows {
        let ts = row["ts"].as_str().unwrap();
        assert_eq!(ts.len(), 24);
        assert!(ts.ends_with('Z') && ts.as_bytes()[19] == b'.');
    }
}

#[test]
fn an_unwritable_archive_never_fails_the_hook_and_the_row_waits_in_the_spool() {
    let session = start("codex");
    fs::create_dir_all(&session.archive).expect("archive dir");
    fs::set_permissions(&session.archive, fs::Permissions::from_mode(0o500)).expect("lock");
    let prompt = json!({
        "hook_event_name": "UserPromptSubmit", "session_id": "thread-1", "turn_id": "turn-1",
        "prompt": "hello"
    });
    let output = session.hook("codex", &prompt);
    assert_eq!(output.code, 0, "stderr={}", output.stderr_text());
    let spool = session.tmp.path().join("archive.spool");
    assert_eq!(fs::read_dir(&spool).into_iter().flatten().count(), 1);

    fs::set_permissions(&session.archive, fs::Permissions::from_mode(0o700)).expect("unlock");
    let stop = json!({
        "hook_event_name": "Stop", "session_id": "thread-1", "turn_id": "turn-1",
        "last_assistant_message": "hi"
    });
    assert_eq!(session.hook("codex", &stop).code, 0);
    assert_eq!(session.rows().len(), 2);
    assert_eq!(fs::read_dir(&spool).expect("spool").count(), 0);
}

#[test]
fn interrupt_keeps_only_supplied_text() {
    let session = start("claude");
    let payload =
        json!({"hook_event_name":"Interrupt","session_id":session.provider_id,"prompt_id":"p"});
    assert_eq!(session.hook("claude", &payload).code, 0);
    let rows = session.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["stop_reason"], "cancelled");
    assert_eq!(rows[0]["text"], "");
}

#[test]
fn notify_alone_keeps_each_prompt_and_only_the_final_answer() {
    let session = start("codex");
    let payload = json!({"type":"agent-turn-complete","thread-id":"thread","turn-id":"t",
        "input-messages":["first","second"],"last-assistant-message":"answer"});
    assert_eq!(session.notify(&payload).code, 0);
    let rows = session.rows();
    assert_eq!(
        rows.iter()
            .map(|r| r["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["first", "second", "answer"]
    );
}

#[test]
fn stop_excludes_thinking_tools_and_commentary() {
    let session = start("claude");
    let transcript = session.tmp.path().join("fixture.jsonl");
    fs::write(
        &transcript,
        include_str!("../../../agent-memory/tests/fixtures/transcripts/claude-main.jsonl"),
    )
    .unwrap();
    let payload = json!({"hook_event_name":"Stop","session_id":session.provider_id,"prompt_id":"p",
        "last_assistant_message":"answer", "transcript_path":transcript,
        "thinking":"hidden","tool_call":"hidden","tool_result":"hidden","commentary":"hidden"});
    assert_eq!(session.hook("claude", &payload).code, 0);
    let rows = session.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["text"], "answer");
    assert!(!rows[0].to_string().contains("hidden"));
}

fn hold_month_lock(session: &Session) -> (PathBuf, fs::File) {
    let role = session.archive.join("aide");
    fs::create_dir_all(&role).unwrap();
    let host = String::from_utf8(
        std::process::Command::new("hostname")
            .env_clear()
            .arg("-s")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let base = role.join(format!(
        "{}.{}",
        jiff::Timestamp::now().strftime("%Y-%m"),
        host.trim()
    ));
    let lock = fs::File::create(format!("{}.lock", base.display())).unwrap();
    lock.lock().unwrap();
    (base, lock)
}

#[test]
fn contended_notify_spools_every_input_and_final_before_exit() {
    let session = start("codex");
    let (_, lock) = hold_month_lock(&session);
    let payload = json!({"type":"agent-turn-complete","thread-id":"thread","turn-id":"t",
        "input-messages":["first","second"],"last-assistant-message":"answer"});
    assert_eq!(session.notify(&payload).code, 0);
    let spool = session.tmp.path().join("archive.spool");
    assert_eq!(fs::read_dir(&spool).unwrap().count(), 3);
    drop(lock);
    assert_eq!(session.notify(&payload).code, 0);
    assert_eq!(session.rows().len(), 3);
    assert_eq!(fs::read_dir(spool).unwrap().count(), 0);
}

#[test]
fn lock_contention_spools_a_private_redacted_row_and_recovers() {
    let session = start("claude");
    let (base, lock) = hold_month_lock(&session);
    let secret = format!("ghp_{}", "a1B2".repeat(9));
    let body = format!("{secret} --password fixture-option-value");
    let prompt = json!({"hook_event_name":"UserPromptSubmit","session_id":session.provider_id,"prompt_id":"p","prompt":body});
    let start = std::time::Instant::now();
    assert_eq!(session.hook("claude", &prompt).code, 0);
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
    let spool = session.tmp.path().join("archive.spool");
    let files: Vec<_> = fs::read_dir(&spool)
        .into_iter()
        .flatten()
        .flatten()
        .map(|f| f.path())
        .collect();
    assert_eq!(files.len(), 1);
    let row: Value = serde_json::from_slice(&fs::read(&files[0]).unwrap()).unwrap();
    assert!(row["redactions"].as_u64().unwrap() >= 1);
    assert_eq!(
        files[0],
        spool.join(format!("{}.json", row["id"].as_str().unwrap()))
    );
    assert_eq!(
        fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fn check_tree(dir: &Path, secret: &str) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                check_tree(&path, secret);
            } else {
                let stored = fs::read_to_string(path).unwrap();
                assert!(!stored.contains(secret));
                assert!(!stored.contains("fixture-option-value"));
            }
        }
    }
    check_tree(&spool, &secret);
    check_tree(&session.archive, &secret);
    drop(lock);
    let file = PathBuf::from(format!("{}.jsonl", base.display()));
    fs::write(&file, b"{\"cut").unwrap();
    assert_eq!(session.hook("claude", &prompt).code, 0);
    assert_eq!(session.rows(), vec![row]);
    assert_eq!(fs::read_dir(spool).unwrap().count(), 0);
    check_tree(&session.archive, &secret);
}

#[test]
fn config_disables_prompt_without_disabling_final() {
    let session = start("claude");
    let dir = session.tmp.path().join("config/agent-session");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("archive.toml"), "[archive]\nuser = false\n").unwrap();
    for event in ["UserPromptSubmit", "Stop"] {
        let payload = json!({"hook_event_name":event,"session_id":session.provider_id,"prompt_id":"p",
            "prompt":"private","last_assistant_message":"answer"});
        assert_eq!(session.hook("claude", &payload).code, 0);
    }
    let rows = session.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["cls"], "final");
}

#[test]
fn concurrent_hooks_write_private_utc_month_file_without_loss() {
    let session = start("claude");
    std::thread::scope(|scope| {
        for n in 0..8 {
            let session = &session;
            scope.spawn(move || {
                let payload = json!({"hook_event_name":"UserPromptSubmit","session_id":session.provider_id,
                    "prompt_id":format!("p-{n}"), "prompt":"test"});
                assert_eq!(session.hook("claude", &payload).code, 0);
            });
        }
    });
    let rows = session.rows();
    assert_eq!(rows.len(), 8);
    let ids: std::collections::HashSet<_> =
        rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 8);
    for row in rows {
        let month = &row["ts"].as_str().unwrap()[..7];
        let host = row["host"].as_str().unwrap();
        let file = session
            .archive
            .join("aide")
            .join(format!("{month}.{host}.jsonl"));
        assert_eq!(
            fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn notice_requires_opt_in_and_uses_the_envelope_id() {
    let session = start("claude");
    let payload = json!({"hook_event_name":"UserPromptSubmit","session_id":session.provider_id,"prompt_id":"p",
        "prompt":"<!-- agent-notice:v1 kind=mailbox.wake source=agent-session id=note-1 -->\n\nnotice body"});
    assert_eq!(session.hook("claude", &payload).code, 0);
    assert!(session.rows().is_empty());
    let dir = session.tmp.path().join("config/agent-session");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("archive.toml"), "[archive]\nnotice = true\n").unwrap();
    assert_eq!(session.hook("claude", &payload).code, 0);
    let rows = session.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["cls"], "notice");
    assert_eq!(rows[0]["source"]["msg_id"], "note-1");
    assert_eq!(rows[0]["text"], "notice body");
}

#[test]
fn opted_in_mail_is_archived_on_send_and_body_read() {
    use super::coordination::{capability, seed_brokers};
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    fs::create_dir(&state).unwrap();
    seed_brokers(
        &state,
        &[
            (
                "sender",
                "sender-incarnation",
                "synthetic-sender-capability-material",
            ),
            (
                "receiver",
                "receiver-incarnation",
                "synthetic-receiver-capability-material",
            ),
        ],
    );
    for id in ["sender", "receiver"] {
        let path = state.join("sessions").join(id).join("session.json");
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["role"] = "aide".into();
        fs::write(&path, record.to_string()).unwrap();
    }
    let archive = tmp.path().join("archive");
    let body = tmp.path().join("body");
    fs::write(&body, "synthetic mail").unwrap();
    let invoke = |session: &str, command: &[&str]| {
        let cap = capability(&state, session);
        let mut args = vec!["--state-dir", state.to_str().unwrap(), "message"];
        args.extend_from_slice(command);
        args.extend(["--capability-file", &cap, "--format", "json"]);
        let output = run_resolved(
            "agent-session",
            &args,
            &super::hermetic_provider_options(tmp.path())
                .without_ambient_managed_session_env()
                .with_envs(&[WAIT_FOR_ARCHIVE])
                .with_env("AGENT_SESSION_ARCHIVE_DIR", archive.to_str().unwrap())
                .with_env("AGENT_SESSION_ARCHIVE_ROLES", "aide")
                .with_env("AGENT_SESSION_ARCHIVE_MAIL_IN", "1")
                .with_env("AGENT_SESSION_ARCHIVE_MAIL_OUT", "1"),
        );
        assert_eq!(
            output.code,
            0,
            "{:?}",
            output.stdout_json()["error"]["code"]
        );
        data(&output.stdout_json()).clone()
    };
    let event = json!({"hook_event_name":"UserPromptSubmit","session_id":"thread","turn_id":"raw-turn","prompt":"fixture"});
    let options = super::hermetic_provider_options(tmp.path())
        .with_env("AGENT_SESSION_ID", "sender")
        .with_env("AGENT_SESSION_RUNTIME_ID", "sender-incarnation")
        .with_env("AGENT_SESSION_STATE_DIR", state.to_str().unwrap())
        .with_envs(&[WAIT_FOR_ARCHIVE])
        .with_env("AGENT_SESSION_ARCHIVE_DIR", archive.to_str().unwrap())
        .with_env("AGENT_SESSION_ARCHIVE_ROLES", "aide")
        .with_env("AGENT_SESSION_ARCHIVE_MAIL_OUT", "1")
        .with_stdin_str(&event.to_string());
    let output = run_resolved(
        "agent-session",
        &["activity", "hook", "--agent", "codex"],
        &options,
    );
    assert_eq!(output.code, 0);
    let sent = invoke(
        "sender",
        &[
            "send",
            "--from",
            "sender",
            "--to",
            "receiver",
            "--body-file",
            body.to_str().unwrap(),
            "--idempotency-key",
            "archive-mail",
        ],
    );
    let id = sent["message_id"].as_str().unwrap();
    for _ in 0..2 {
        invoke(
            "receiver",
            &["show", "--session", "receiver", "--message", id],
        );
    }
    let mut rows = Vec::new();
    collect(&archive, &mut rows);
    let prompt = rows.remove(
        rows.iter()
            .position(|r| r["cls"] == "human")
            .expect("prompt"),
    );
    assert_eq!(prompt["turn_id"], "raw-turn");
    assert_eq!(rows.len(), 2);
    rows.sort_by_key(|r| r["speaker"].as_str().unwrap().to_owned());
    assert_eq!(rows[0]["turn_id"], prompt["turn_id"]);
    assert_eq!(rows[0]["speaker"], "agent");
    assert_eq!(rows[0]["who"], Value::Null);
    assert_eq!(rows[1]["speaker"], "user");
    assert_eq!(rows[1]["who"], "sender");
    for row in rows {
        assert_eq!(row["cls"], "peer");
        assert_eq!(row["text"], "synthetic mail");
        assert_eq!(row["source"], json!({"kind":"mailbox","msg_id":id}));
    }
}

#[test]
fn reject_foreign_provider_on_hook_and_notify() {
    let session = start("codex");
    let path = Path::new(&session.state_arg)
        .join("sessions")
        .join(&session.id)
        .join("session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["provider_resume"] = json!({"provider":"codex", "session_id":"bound",
        "captured_at":"2026-12-01T00:00:00Z","capture_method":"fixture","resume_args":["resume","bound"]});
    fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
    for thread in ["nested", "bound"] {
        let hook = json!({"hook_event_name":"Stop","session_id":thread,"turn_id":"a",
            "last_assistant_message":"fixture"});
        let notify = json!({"type":"agent-turn-complete","thread-id":thread,"turn-id":"b",
            "input-messages":["question"],"last-assistant-message":"answer"});
        session.hook("codex", &hook);
        session.notify(&notify);
    }
    let rows = session.rows();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row["provider_session_id"] == "bound"));
}

#[test]
fn large_month_keeps_the_row_on_append_or_in_the_spool() {
    use std::io::Write;
    let session = start("claude");
    let (base, lock) = hold_month_lock(&session);
    let path = PathBuf::from(format!("{}.jsonl", base.display()));
    let mut month = fs::File::create(&path).unwrap();
    let line = format!(
        "{{\"text\":\"{}\",\"id\":\"{}\"}}\n",
        "a".repeat(16384),
        "f".repeat(64)
    );
    for _ in 0..4096 {
        month.write_all(line.as_bytes()).unwrap();
    }
    let before = month.metadata().unwrap().len();
    drop(lock);
    let event = json!({"hook_event_name":"UserPromptSubmit","session_id":session.provider_id,"prompt_id":"t","prompt":"synthetic"});
    let kept = || month.metadata().unwrap().len() > before || session.receipts() == 1;

    // A deadline can end the hook anywhere in the month scan. Stop it there by
    // hand: on a slow host the clock can end it before it has saved the row,
    // and such a loss is allowed. The turn file appears between the two steps.
    let (mut hook, _home) = session.spawn_archive_hook("claude", &event);
    while !session.turn_file().exists() && hook.try_wait().unwrap().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    hook.kill().unwrap();
    hook.wait().unwrap();
    assert!(kept(), "a deadline must not drop the row");

    // A replay under the real deadline succeeds and keeps the row as well.
    assert_eq!(session.archive_hook("claude", &event, &[]).code, 0);
    assert!(kept(), "a replay must not drop the row");
    let turn: Value = serde_json::from_slice(&fs::read(session.turn_file()).unwrap()).unwrap();
    assert_eq!(turn["turn_id"], "t", "mail must join the running turn");
}

/// Build a shim. `LD_PRELOAD` takes the returned path.
#[cfg(target_os = "linux")]
pub(super) fn shim(dir: &Path, name: &str) -> String {
    let shim = dir.join(format!("{name}.so"));
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/integration/conversation_archive")
        .join(format!("{name}.c"));
    let compiled = std::process::Command::new("cc")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .args(["-shared", "-fPIC", "-o"])
        .args([&shim, &source])
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    shim.into_os_string().into_string().unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn a_slow_turn_write_does_not_lose_the_row() {
    let session = start("claude");
    let shim = shim(session.tmp.path(), "slow_sync_shim");
    let event = json!({"hook_event_name":"UserPromptSubmit","session_id":session.provider_id,"prompt_id":"t","prompt":"synthetic"});
    let output = session.archive_hook("claude", &event, &[("LD_PRELOAD", &shim)]);
    assert_eq!(output.code, 0);
    assert_eq!(
        session.rows().len().max(session.spooled()),
        1,
        "slow storage must not drop the row"
    );
    let turn: Value = serde_json::from_slice(&fs::read(session.turn_file()).unwrap()).unwrap();
    assert_eq!(turn["turn_id"], "t");
    assert_eq!(
        fs::metadata(session.turn_file())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_blocked_turn_file_does_not_lose_the_row() {
    let session = start("claude");
    let shim = shim(session.tmp.path(), "slow_sync_shim");
    let event = json!({"hook_event_name":"UserPromptSubmit","session_id":session.provider_id,"prompt_id":"t","prompt":"synthetic"});
    let output = session.archive_hook(
        "claude",
        &event,
        &[("LD_PRELOAD", &shim), ("SLOW_NEW_FILES_IN", "/sessions/")],
    );
    assert_eq!(output.code, 0);
    assert!(
        !session.turn_file().exists(),
        "the shim did not delay the turn file"
    );
    assert_eq!(
        session.rows().len().max(session.spooled()),
        1,
        "the row must be saved before the turn file"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_spooled_row_does_not_replace_one_that_a_later_writer_saved_meanwhile() {
    let session = start("claude");
    let shim = shim(session.tmp.path(), "spool_race_shim");
    let stop = |text: &str| json!({"hook_event_name":"Stop","session_id":session.provider_id,"prompt_id":"t","last_assistant_message":text});
    // An unusable archive directory keeps the first answer in the spool.
    fs::write(&session.archive, "").unwrap();
    session.archive_hook("claude", &stop("first answer"), &[WAIT_FOR_ARCHIVE]);
    fs::remove_file(&session.archive).unwrap();
    let spool = session.archive.with_extension("spool");
    let stored = fs::read_dir(&spool)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut row: Value = serde_json::from_slice(&fs::read(&stored).unwrap()).unwrap();
    row["text"] = "last answer".into();
    row["ts"] = "2999-01-01T00:00:00.000Z".into();
    let later = session.tmp.path().join("later.json");
    fs::write(&later, row.to_string()).unwrap();

    let output = session.archive_hook(
        "claude",
        &stop("second answer"),
        &[
            ("LD_PRELOAD", &shim),
            WAIT_FOR_ARCHIVE,
            ("SPOOL_STORED", stored.to_str().unwrap()),
            ("SPOOL_LATER", later.to_str().unwrap()),
        ],
    );
    assert_eq!(output.code, 0);
    let mut kept: Vec<Value> = session.rows();
    kept.extend(
        fs::read_dir(&spool).unwrap().map(|entry| {
            serde_json::from_slice(&fs::read(entry.unwrap().path()).unwrap()).unwrap()
        }),
    );
    let has = |text: &str| kept.iter().any(|row| row["text"] == text);
    assert!(has("second answer"), "{kept:?}");
    // The later writer gets its turn only if this one leaves a gap for it.
    assert!(later.exists() || has("last answer"), "{kept:?}");
}

/// The role of a session, the `[archive]` table and whether it is archived.
const ROLES: [(&[&str], &str, bool); 5] = [
    (
        &["--role", "role-a"],
        "roles = [\"role-c\", \"role-a\"]",
        true,
    ),
    (&["--role", "role-b"], "roles = [\"role-a\"]", false),
    (&[], "roles = [\"role-a\"]", false),
    (&["--role", "role-a"], "roles = []", false),
    (&["--role", "role-a"], "", false),
];

fn hooks_with_list(session: &Session, table: &str, turn: &str) {
    let dir = session.tmp.path().join("roles/agent-session");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("archive.toml"), format!("[archive]\n{table}\n")).unwrap();
    let config = session.tmp.path().join("roles");
    // An empty variable counts as not set, so the file decides.
    let envs = [
        WAIT_FOR_ARCHIVE,
        ("AGENT_SESSION_ARCHIVE_ROLES", ""),
        // With mail on, only the role keeps a hook from writing a turn file.
        ("AGENT_SESSION_ARCHIVE_MAIL_IN", "1"),
        ("XDG_CONFIG_HOME", config.to_str().unwrap()),
    ];
    for event in [
        json!({"hook_event_name": "UserPromptSubmit", "session_id": session.provider_id,
            "prompt_id": turn, "prompt": "question"}),
        json!({"hook_event_name": "Stop", "session_id": session.provider_id,
            "prompt_id": turn, "last_assistant_message": "answer"}),
    ] {
        let output = session.archive_hook("claude", &event, &envs);
        assert_eq!(output.code, 0, "{}", output.stderr_text());
    }
}

#[test]
fn a_hook_stores_only_a_session_whose_role_is_on_the_list() {
    for (role, table, archived) in ROLES {
        let session = start_with("claude", role);
        hooks_with_list(&session, table, "p-1");
        let expected = if archived { 2 } else { 0 };
        assert_eq!(session.rows().len(), expected, "{role:?} {table}");
        assert_eq!(session.archive.exists(), archived, "{role:?} {table}");
        assert_eq!(session.spooled(), 0, "{role:?} {table}");
        assert_eq!(session.turn_file().exists(), archived, "{role:?} {table}");
    }
}

#[test]
fn a_role_that_leaves_the_list_keeps_its_rows_and_gets_no_new_ones() {
    let session = start_with("claude", &["--role", "role-a"]);
    hooks_with_list(&session, "roles = [\"role-a\"]", "p-1");
    let stored = session.rows();
    assert_eq!(stored.len(), 2);
    hooks_with_list(&session, "roles = [\"role-b\"]", "p-2");
    assert_eq!(session.rows(), stored);
    assert_eq!(session.spooled(), 0);
}

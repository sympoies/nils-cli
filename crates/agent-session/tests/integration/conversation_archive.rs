//! Hook and notify capture into the conversation archive, through the real
//! `activity hook` and `activity notify` commands.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use nils_test_support::cmd::{CmdOptions, CmdOutput, run_resolved};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::cli::{data, fake_agent, fake_tmux, run};

struct Session {
    tmp: tempfile::TempDir,
    id: String,
    runtime_id: String,
    state_arg: String,
    archive: PathBuf,
}

fn start(agent: &str) -> Session {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let state_dir = tmp.path().join("state");
    let cwd = tmp.path().join("repo");
    fs::create_dir_all(&cwd).expect("repo dir");
    let (tmux_bin, tmux_log) = fake_tmux(tmp.path());
    let agent_bin = fake_agent(tmp.path(), agent);
    let state_arg = state_dir.to_string_lossy().to_string();
    let output = run(
        tmp.path(),
        &[
            "--state-dir",
            &state_arg,
            "start",
            "--agent",
            agent,
            "--cwd",
            &cwd.to_string_lossy(),
            "--tmux-bin",
            &tmux_bin.to_string_lossy(),
            "--agent-bin",
            &agent_bin.to_string_lossy(),
            "--paste-delay-ms",
            "0",
            "--format",
            "json",
        ],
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
        ];
        let options = CmdOptions::new()
            .with_cwd(self.tmp.path())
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
    assert_eq!(rows[0]["role"], "_unassigned");
    assert_eq!(rows[0]["session_id"], session.id.as_str());
}

#[test]
fn claude_prompt_and_stop_hooks_archive_one_prompt_and_one_final_answer_and_replays_add_nothing() {
    let session = start("claude");
    let prompt = json!({
        "hook_event_name": "UserPromptSubmit", "session_id": "claude-session-1",
        "prompt_id": "prompt-1", "prompt": "Summarize the release notes.", "effort": {"level": "high"}
    });
    let stop = json!({
        "hook_event_name": "Stop", "session_id": "claude-session-1", "prompt_id": "prompt-1",
        "last_assistant_message": "Three fixes and one feature.", "effort": {"level": "high"}
    });
    for _ in 0..2 {
        assert_eq!(session.hook("claude", &prompt).code, 0);
        assert_eq!(session.hook("claude", &stop).code, 0);
    }
    let rows = session.rows();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["turn_id"], rows[1]["turn_id"]);
    assert_eq!(rows[1]["effort"], "high");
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
    assert_eq!(fs::read_dir(&spool).expect("spool").count(), 1);

    fs::set_permissions(&session.archive, fs::Permissions::from_mode(0o700)).expect("unlock");
    let stop = json!({
        "hook_event_name": "Stop", "session_id": "thread-1", "turn_id": "turn-1",
        "last_assistant_message": "hi"
    });
    assert_eq!(session.hook("codex", &stop).code, 0);
    assert_eq!(session.rows().len(), 2);
    assert_eq!(fs::read_dir(&spool).expect("spool").count(), 0);
}

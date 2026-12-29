//! `archive import` and `archive close-month` through the real command, on
//! committed synthetic transcripts only.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use nils_test_support::cmd::{CmdOptions, CmdOutput, run_resolved};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::cli::data;

pub(super) const AGY: &str = "a0000000-0000-4000-8000-000000000001";
const AGY_LOG: &str = ".system_generated/logs/transcript_full.jsonl";
const SECRET: &str = "sk-fixture-secret-0123456789";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../agent-memory/tests/fixtures/transcripts")
        .join(name)
}

pub(super) struct Host {
    pub(super) tmp: tempfile::TempDir,
}

pub(super) type Tree = BTreeMap<PathBuf, Vec<u8>>;

impl Host {
    pub(super) fn new() -> Self {
        let host = Self {
            tmp: tempfile::tempdir().unwrap(),
        };
        fs::create_dir_all(host.path("state/sessions")).unwrap();
        let tmux = host.path("tmux");
        let script = format!(
            r#"#!/bin/sh
case "$1" in
  list-windows) cat '{root}/live' ;;
  show-environment)
    printf 'AGENT_SESSION_ID=%s\nAGENT_SESSION_STATE_DIR=%s/state\nAGENT_SESSION_RUNTIME_ID=%s-launch\n' "$3" '{root}' "$3" ;;
esac
exit 0
"#,
            root = host.tmp.path().display()
        );
        fs::write(&tmux, script).unwrap();
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
        host.live(&[]);
        host.archived_roles("roles = [\"aide\", \"builder\"]");
        host
    }

    /// Replace the `[archive]` table of the configuration file.
    pub(super) fn archived_roles(&self, table: &str) {
        let dir = self.path("config/agent-session");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("archive.toml"), format!("[archive]\n{table}\n")).unwrap();
    }

    /// The sessions that tmux reports as running.
    pub(super) fn live(&self, ids: &[&str]) {
        let windows: String = ids.iter().map(|id| format!("{id}|1796000000\n")).collect();
        fs::write(self.path("live"), windows).unwrap();
    }

    pub(super) fn path(&self, relative: &str) -> PathBuf {
        self.tmp.path().join(relative)
    }

    /// A session record as the registry stores it, with its provider binding.
    pub(super) fn record(
        &self,
        id: &str,
        agent: &str,
        role: Option<&str>,
        provider: &str,
    ) -> Value {
        const TIME: &str = "2026-12-01T00:00:00Z";
        let mut record = json!({
            "schema_version": "agent-session.session.v1", "id": id, "agent": agent,
            "mode": "interactive", "title": null, "cwd": "/fixture/work", "tmux_session": id,
            "prompt_file": null, "log_file": null, "created_at": TIME, "updated_at": TIME,
            "runtime": {"kind": "tmux", "tmux_session": id, "generation": 1,
                "started_at": TIME, "launch_id": format!("{id}-launch")},
            "provider_resume": {"provider": agent, "session_id": provider, "captured_at": TIME,
                "capture_method": "fixture", "resume_args": []},
        });
        if let Some(role) = role {
            record["role"] = role.into();
        }
        if agent == "agy" {
            record["provider_resume"]["capture_method"] = "agy-acp-session-new".into();
            record["runtime"]["agy_acp_home"] = self.path("home").to_str().unwrap().into();
        }
        self.write_record(&record);
        record
    }

    pub(super) fn session_dir(&self, id: &str) -> PathBuf {
        self.path("state/sessions").join(id)
    }

    pub(super) fn write_record(&self, record: &Value) {
        let dir = self.session_dir(record["id"].as_str().unwrap());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("session.json"), record.to_string()).unwrap();
    }

    /// The history entry that `archive` keeps after it deletes a session.
    pub(super) fn deleted(
        &self,
        id: &str,
        role: Option<&str>,
        provider: &str,
        profile: Option<&str>,
    ) {
        const TIME: &str = "2026-12-01T00:00:00Z";
        let dir = self.path("state/history/archives");
        fs::create_dir_all(&dir).unwrap();
        let history = format!("h-{}", hex(&format!("{provider}{profile:?}")));
        let mut entry = json!({
            "schema_version": "agent-session.history-archive.v1", "history_id": history,
            "provider": "claude", "provider_session_id": provider, "session_id": id,
            "cwd": "/fixture/work", "created_at": TIME, "updated_at": TIME, "archived_at": TIME,
        });
        for (key, value) in [("role", role), ("agent_profile", profile)] {
            if let Some(value) = value {
                entry[key] = value.into();
            }
        }
        fs::write(dir.join(format!("{history}.json")), entry.to_string()).unwrap();
    }

    fn claude(&self, project: &str, id: &str, name: &str) -> PathBuf {
        self.install(
            &format!("home/.claude/projects/{project}/{id}.jsonl"),
            &fixture(name),
        )
    }

    pub(super) fn codex(&self, id: &str) -> PathBuf {
        self.install(
            &format!("home/.codex/sessions/2026/12/02/rollout-2026-12-02T08-00-00-{id}.jsonl"),
            &fixture("codex-rollout.jsonl"),
        )
    }

    pub(super) fn agy(&self, id: &str) -> PathBuf {
        self.install(
            &format!("home/.gemini/antigravity-cli/brain/{id}/{AGY_LOG}"),
            &fixture("agy-transcript.jsonl"),
        )
    }

    fn install(&self, relative: &str, from: &Path) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(from, &path).unwrap();
        path
    }

    pub(super) fn options(&self) -> CmdOptions {
        super::hermetic_provider_options(self.tmp.path())
            .without_ambient_managed_session_env()
            .with_env("HOME", self.path("home").to_str().unwrap())
            .with_env("XDG_CONFIG_HOME", self.path("config").to_str().unwrap())
            .with_env(
                "AGENT_SESSION_STATE_DIR",
                self.path("state").to_str().unwrap(),
            )
            .with_env(
                "AGENT_SESSION_ARCHIVE_DIR",
                self.path("archive").to_str().unwrap(),
            )
            .with_env(
                "AGENT_SESSION_TMUX_BIN",
                self.path("tmux").to_str().unwrap(),
            )
    }

    pub(super) fn run_with(&self, args: &[&str], envs: &[(&str, &str)]) -> CmdOutput {
        let mut full = vec!["archive"];
        full.extend_from_slice(args);
        full.extend(["--format", "json"]);
        run_resolved("agent-session", &full, &self.options().with_envs(envs))
    }

    pub(super) fn import(&self, args: &[&str]) -> Value {
        let mut full = vec!["import", "--since", "2026-12-01"];
        full.extend_from_slice(args);
        succeeded(&self.run_with(&full, &[]))
    }

    /// Every row in the archive, by role directory.
    pub(super) fn rows(&self) -> Vec<(String, Value)> {
        let mut rows = Vec::new();
        for (path, bytes) in tree(&self.path("archive")) {
            if path.extension().is_some_and(|ext| ext == "jsonl") {
                let role = path.parent().unwrap().to_str().unwrap().to_owned();
                for line in String::from_utf8(bytes).unwrap().lines() {
                    rows.push((role.clone(), serde_json::from_str(line).unwrap()));
                }
            }
        }
        rows
    }

    pub(super) fn texts(&self) -> Vec<(String, String, String)> {
        self.rows()
            .into_iter()
            .map(|(role, row)| {
                let field = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
                (role, field("cls"), field("text"))
            })
            .collect()
    }
}

pub(super) fn succeeded(output: &CmdOutput) -> Value {
    assert_eq!(
        output.code,
        0,
        "stdout={} stderr={}",
        output.stdout_text(),
        output.stderr_text()
    );
    data(&output.stdout_json()).clone()
}

pub(super) fn tree(root: &Path) -> Tree {
    fn walk(root: &Path, dir: &Path, files: &mut Tree) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, files);
            } else {
                let name = path.strip_prefix(root).unwrap().to_owned();
                files.insert(name, fs::read(&path).unwrap());
            }
        }
    }
    let mut files = Tree::new();
    walk(root, root, &mut files);
    files
}

pub(super) fn month_file(role: &str, month: &str) -> String {
    let output = std::process::Command::new("hostname")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .arg("-s")
        .output()
        .unwrap();
    let host = String::from_utf8(output.stdout).unwrap();
    format!("archive/{role}/{month}.{}.jsonl", host.trim())
}

pub(super) fn text(role: &str, cls: &str, text: &str) -> (String, String, String) {
    (role.into(), cls.into(), text.into())
}

pub(super) fn hex(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(super) fn human_id(harness: &str, session: &str, turn: &str, text: &str) -> String {
    hex(&format!(
        "{harness}|{session}|{turn}#{}|human",
        &hex(text)[..16]
    ))
}

pub(super) fn populated() -> Host {
    let host = Host::new();
    host.record("claude-one", "claude", Some("builder"), "prov-claude-1");
    host.record("codex-one", "codex", Some("builder"), "prov-codex-1");
    host.record("agy-one", "agy", Some("aide"), AGY);
    host.claude("work", "prov-claude-1", "claude-main.jsonl");
    host.claude("work-moved", "prov-claude-1", "claude-rotated.jsonl");
    host.codex("prov-codex-1");
    host.agy(AGY);
    host
}

#[test]
fn import_writes_the_expected_rows_once_and_leaves_the_transcripts_alone() {
    let host = populated();
    let provider = tree(&host.path("home"));
    let report = host.import(&[]);
    assert_eq!(
        host.texts(),
        vec![
            text("aide", "human", "agy question"),
            text("aide", "final", "agy answer"),
            text("aide", "human", "agy question"),
            text("aide", "final", "second agy answer"),
            text("builder", "human", "first question"),
            text("builder", "final", "first answer"),
            text("builder", "human", "second question token=[redacted]"),
            text("builder", "human", "queued follow-up"),
            text("builder", "final", "second final answer"),
            text("builder", "human", "codex question"),
            text("builder", "final", "codex final answer"),
            text("builder", "human", "second codex question"),
            text("builder", "human", "added codex message"),
            text("builder", "final", "second codex answer"),
            text("builder", "human", "january question"),
            text("builder", "final", "january answer"),
        ]
    );
    let count = |role: &str, harness: &str, month: &str, written: usize| {
        json!({"role": role, "harness": harness, "month": month,
            "written": written, "skipped": 0, "unowned": 0})
    };
    assert_eq!(
        report["counts"],
        json!([
            count("aide", "agy", "2026-12", 4),
            count("builder", "claude", "2026-12", 5),
            count("builder", "claude", "2027-01", 2),
            count("builder", "codex", "2026-12", 5),
        ])
    );
    assert_eq!(report["written"], 16);

    let rows = host.rows();
    let row = |text: &str| {
        let found = rows.iter().find(|(_, row)| row["text"] == text);
        found.unwrap().1.clone()
    };
    let secret = row("second question token=[redacted]");
    assert_eq!(secret["redactions"], 1);
    assert_eq!(secret["session_id"], "claude-one");
    let codex = row("codex final answer");
    assert_eq!(
        (&codex["model"], &codex["effort"]),
        (&json!("gpt-test"), &json!("xhigh"))
    );
    // Two turns with the same prompt text in one conversation are both kept.
    let asked: Vec<_> = rows
        .iter()
        .filter(|(_, row)| row["text"] == "agy question")
        .map(|(_, row)| row["id"].clone())
        .collect();
    let expected = ["0", "7"].map(|turn| human_id("agy", AGY, turn, "agy question"));
    assert_eq!(asked, expected);
    let answer = row("second agy answer");
    assert_eq!(answer["id"], hex(&format!("agy|{AGY}|7|final")));
    assert_eq!(answer["model"], "agy-test");
    for (_, row) in &rows {
        assert_eq!(row["capture"], "import");
    }

    let archive = tree(&host.path("archive"));
    for bytes in archive.values() {
        let stored = String::from_utf8_lossy(bytes);
        for excluded in [
            SECRET,
            "THINKING",
            "TOOL",
            "AGY-",
            "COMMENTARY",
            "META-ROW",
            "SUMMARY",
        ] {
            assert!(!stored.contains(excluded), "stored {excluded}");
        }
    }
    let again = host.import(&[]);
    assert_eq!(
        (&again["written"], &again["skipped"]),
        (&json!(0), &json!(16))
    );
    assert_eq!(tree(&host.path("archive")), archive);
    assert_eq!(tree(&host.path("home")), provider);
}

#[test]
fn import_does_not_write_a_turn_that_live_capture_already_wrote() {
    let host = populated();
    let live = [
        (
            "builder",
            human_id("claude", "prov-claude-1", "p-1", "first question"),
            "first question",
        ),
        (
            "builder",
            hex("codex|prov-codex-1|turn-1|final"),
            "codex final answer",
        ),
        ("aide", hex(&format!("agy|{AGY}|0|final")), "agy answer"),
    ];
    for (role, id, text) in &live {
        let path = host.path(&month_file(role, "2026-12"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let row = json!({"v": 1, "id": id, "text": text, "capture": "hook"});
        let mut month = fs::read_to_string(&path).unwrap_or_default();
        month.push_str(&format!("{row}\n"));
        fs::write(&path, month).unwrap();
    }
    let report = host.import(&[]);
    assert_eq!(
        (&report["written"], &report["skipped"]),
        (&json!(13), &json!(3))
    );
    for (_, id, _) in &live {
        let rows = host.rows();
        assert_eq!(
            rows.iter()
                .filter(|(_, row)| row["id"] == id.as_str())
                .count(),
            1
        );
    }
}

#[test]
fn unowned_transcripts_are_counted_and_a_dry_run_writes_nothing() {
    let host = populated();
    host.claude("work", "prov-unowned", "claude-forked.jsonl");
    // Subagent rollouts and sidechain logs are not conversations of their own.
    let rollout =
        host.path("home/.codex/sessions/2026/12/02/rollout-2026-12-02T09-00-00-sub.jsonl");
    let header = json!({"type": "session_meta", "payload": {"id": "sub",
        "source": {"subagent": {"thread_spawn": {}}}}});
    fs::write(rollout, format!("{header}\n")).unwrap();
    let archive = host.path(&month_file("builder", "2026-12"));
    fs::create_dir_all(archive.parent().unwrap()).unwrap();
    fs::write(&archive, "{\"id\":\"existing\"}\n{\"cut").unwrap();
    fs::create_dir_all(host.path("archive.spool")).unwrap();
    fs::write(host.path("archive.spool/pending.json"), "{}").unwrap();
    let before = tree(host.tmp.path());

    let dry = host.import(&["--dry-run"]);
    assert_eq!(tree(host.tmp.path()), before);
    assert_eq!(
        (&dry["dry_run"], &dry["written"]),
        (&json!(true), &json!(16))
    );
    assert_eq!(dry["unowned_transcripts"], 1);
    assert_eq!(dry["unattributed"], 1);
    let unowned = json!({"role": null, "harness": "claude", "month": "2026-12",
        "written": 0, "skipped": 0, "unowned": 4});
    assert!(
        dry["counts"].as_array().unwrap().contains(&unowned),
        "{dry}"
    );

    let real = host.import(&[]);
    assert_eq!(real["written"], 16);
    assert!(
        !host
            .texts()
            .iter()
            .any(|(_, _, text)| text.contains("copied"))
    );
}

#[test]
fn injected_input_and_a_running_turn_are_not_imported_as_conversation() {
    let host = Host::new();
    host.record("claude-one", "claude", Some("aide"), "prov-injected");
    host.claude("work", "prov-injected", "claude-injected.jsonl");
    host.live(&["claude-one"]);
    let expected = vec![
        text("aide", "human", "typed question"),
        text("aide", "final", "typed answer"),
        text("aide", "final", "answer to the notice"),
        text("aide", "human", "question still running"),
    ];
    host.import(&[]);
    assert_eq!(host.texts(), expected);

    // The notice source is off by default. Opting in keeps its class and id.
    let args = ["import", "--since", "2026-12-01"];
    succeeded(&host.run_with(&args, &[("AGENT_SESSION_ARCHIVE_NOTICE", "1")]));
    let rows = host.rows();
    let (_, notice) = rows.iter().find(|(_, row)| row["cls"] == "notice").unwrap();
    assert_eq!(notice["text"], "NOTICE-BODY");
    assert_eq!(notice["id"], hex("claude|prov-injected|note-1|notice"));
    assert_eq!(rows.len(), expected.len() + 1);
}

#[test]
fn a_disabled_source_is_not_imported() {
    let host = populated();
    let args = ["import", "--since", "2026-12-01"];
    let report = succeeded(&host.run_with(&args, &[("AGENT_SESSION_ARCHIVE_USER", "0")]));
    assert_eq!(report["written"], 7);
    assert!(host.rows().iter().all(|(_, row)| row["cls"] == "final"));
}

#[test]
fn since_is_an_inclusive_utc_date() {
    let host = populated();
    let args = ["import", "--since", "2026-12-03"];
    let report = succeeded(&host.run_with(&args, &[]));
    assert_eq!(report["written"], 6);
    for since in ["2026-13-01", "yesterday", "20261203"] {
        let output = host.run_with(&["import", "--since", since], &[]);
        assert_eq!(output.code, 64, "{since}: {}", output.stdout_text());
        assert_eq!(
            output.stdout_json()["schema_version"],
            "cli.agent-session.archive-import.v1"
        );
    }
}

#[test]
fn a_cleared_conversation_still_belongs_to_its_session() {
    let host = Host::new();
    let mut record = host.record("claude-one", "claude", Some("builder"), "prov-now");
    record["provider_continuity"] = json!({
        "schema_version": "agent-session.provider-continuity.v1", "provider": "claude",
        "links": [{"kind": "clear", "from_incarnation": "claude-one-launch",
            "to_incarnation": "claude-one-launch", "from_conversation": "prov-injected",
            "to_conversation": "prov-now", "at_epoch": 1_796_000_000}],
    });
    host.write_record(&record);
    let receipts = host.session_dir("claude-one").join("clear-receipts");
    fs::create_dir_all(&receipts).unwrap();
    let receipt = json!({"schema_version": "agent-session.clear-receipt.v1", "id": "claude-one",
        "provider": "claude", "old_provider_session_id": "prov-claude-1"});
    fs::write(receipts.join("one.json"), receipt.to_string()).unwrap();
    host.claude("work", "prov-injected", "claude-injected.jsonl");
    host.claude("work", "prov-claude-1", "claude-main.jsonl");
    let report = host.import(&[]);
    assert_eq!(
        (&report["written"], &report["unowned_transcripts"]),
        (&json!(10), &json!(0))
    );
    // The clear ended the last turn of that conversation without an answer.
    let rows = host.rows();
    let incomplete: Vec<_> = rows
        .iter()
        .filter(|(_, row)| row["incomplete"] == true)
        .map(|(_, row)| &row["text"])
        .collect();
    assert_eq!(incomplete, ["PREAMBLE-OF-A-RUNNING-TURN"]);
    assert!(
        host.rows()
            .iter()
            .all(|(role, row)| role == "builder" && row["session_id"] == "claude-one")
    );
}

#[test]
fn conflicting_owners_are_not_resolved_by_guessing() {
    let refused = |host: &Host| {
        host.claude("work", "prov-claude-1", "claude-main.jsonl");
        let report = host.import(&[]);
        let field = |key: &str| report[key].as_u64();
        assert_eq!(
            (
                field("written"),
                field("unowned_transcripts"),
                field("conflicting_transcripts")
            ),
            (Some(0), Some(1), Some(1))
        );
    };
    let records = Host::new();
    records.record("claude-one", "claude", Some("builder"), "prov-claude-1");
    records.record("claude-two", "claude", Some("aide"), "prov-claude-1");
    refused(&records);

    // Two entries are never one owner, even when they agree on the role.
    let entries = Host::new();
    entries.deleted("claude-one", Some("builder"), "prov-claude-1", None);
    entries.deleted(
        "claude-two",
        Some("builder"),
        "prov-claude-1",
        Some("other"),
    );
    refused(&entries);

    let mixed = Host::new();
    mixed.record("claude-one", "claude", Some("aide"), "prov-claude-1");
    mixed.deleted("claude-two", Some("builder"), "prov-claude-1", None);
    refused(&mixed);
}

fn local_claude_dir(host: &Host) -> PathBuf {
    let parent = host.path("state/local-claude");
    let dir = parent.join(uuid::Uuid::new_v4().to_string());
    fs::create_dir_all(&dir).unwrap();
    for path in [&parent, &dir] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    dir
}

#[test]
fn local_claude_history_archive_import_after_record_removal() {
    let host = Host::new();
    host.deleted("claude-gone", Some("builder"), "prov-claude-1", None);
    let project = local_claude_dir(&host).join("projects/work");
    fs::create_dir_all(&project).unwrap();
    fs::copy(
        fixture("claude-main.jsonl"),
        project.join("prov-claude-1.jsonl"),
    )
    .unwrap();
    let foreign_uid = fs::metadata(&project)
        .unwrap()
        .uid()
        .wrapping_add(1)
        .to_string();
    let foreign = succeeded(&host.run_with(
        &["import", "--since", "2026-12-01", "--dry-run"],
        &[("NILS_AGENT_SESSION_TEST_EFFECTIVE_UID", &foreign_uid)],
    ));
    assert_eq!(foreign["written"], 0);
    assert_eq!(host.import(&[])["written"], 5);
    assert!(
        host.rows()
            .iter()
            .all(|(role, row)| role == "builder" && row["session_id"] == "claude-gone")
    );
}

#[test]
fn local_claude_history_previews_for_running_session() {
    let host = Host::new();
    let id = uuid::Uuid::new_v4().to_string();
    let dir = local_claude_dir(&host);
    let mut record = host.record("local", "claude", None, &id);
    record["runtime"]["local_claude_config_dir"] = json!(dir);
    host.write_record(&record);
    host.live(&["local"]);
    let project = dir.join("projects/work");
    fs::create_dir_all(&project).unwrap();
    let prompt = json!({"type":"user","sessionId":id,"cwd":"/fixture/work",
        "message":{"role":"user","content":"fixture question"}});
    let answer = json!({"type":"assistant","sessionId":id,
        "message":{"role":"assistant","content":[{"type":"text","text":"fixture reply"}]}});
    fs::write(
        project.join(format!("{id}.jsonl")),
        format!("{prompt}\n{answer}\n"),
    )
    .unwrap();
    let result = succeeded(&run_resolved(
        "agent-session",
        &["previews", "local", "--format", "json"],
        &host.options(),
    ));
    assert!(result.get("history_error").is_none());
    assert_eq!(result["start"][0]["text"], "fixture question");
    assert_eq!(result["latest"][1]["text"], "fixture reply");
}

#[test]
fn a_deleted_session_still_owns_its_last_conversation() {
    let host = Host::new();
    host.deleted("claude-gone", Some("builder"), "prov-claude-1", None);
    host.claude("work", "prov-claude-1", "claude-main.jsonl");
    // Only the exact conversation id counts, not the shared directory.
    host.claude("work", "prov-claude-10", "claude-injected.jsonl");
    let report = host.import(&[]);
    assert_eq!(
        (&report["written"], &report["unowned_transcripts"]),
        (&json!(5), &json!(1))
    );
    assert_eq!(report["conflicting_transcripts"], 0);
    assert!(
        host.rows()
            .iter()
            .all(|(role, row)| role == "builder" && row["session_id"] == "claude-gone")
    );
}

#[test]
fn a_copied_turn_stays_with_the_session_that_ran_it() {
    let host = Host::new();
    host.record("claude-origin", "claude", Some("builder"), "prov-claude-0");
    host.record("claude-fork", "claude", Some("aide"), "prov-claude-1");
    host.claude("work", "prov-claude-1", "claude-forked.jsonl");
    host.import(&[]);
    assert_eq!(
        host.texts(),
        vec![
            text("aide", "human", "question after resume"),
            text("aide", "final", "answer after resume"),
            text("builder", "human", "copied question"),
            text("builder", "final", "copied answer"),
        ]
    );
    assert!(
        host.rows()
            .iter()
            .all(|(role, row)| { (role == "builder") == (row["session_id"] == "claude-origin") })
    );
}

#[test]
fn import_stores_only_sessions_whose_role_is_on_the_list() {
    for (role, table, written) in [
        (Some("builder"), "roles = [\"builder\"]", 5),
        (Some("aide"), "roles = [\"builder\"]", 0),
        (None, "roles = [\"builder\"]", 0),
        (Some("builder"), "roles = []", 0),
        (Some("builder"), "", 0),
    ] {
        let host = Host::new();
        host.record("codex-one", "codex", role, "prov-codex-1");
        host.codex("prov-codex-1");
        host.archived_roles(table);
        assert_eq!(host.import(&["--dry-run"])["written"], written, "{table}");
        let report = host.import(&[]);
        assert_eq!(report["written"], written, "{role:?} {table}");
        assert_eq!(report["unowned_transcripts"], 0, "{role:?} {table}");
        assert_eq!(host.rows().len(), written, "{role:?} {table}");
        assert_eq!(host.path("archive").exists(), written > 0, "{table}");
    }
}

#[test]
fn a_copied_turn_follows_the_role_of_the_session_that_ran_it() {
    for (role, expected) in [
        ("aide", ["question after resume", "answer after resume"]),
        ("builder", ["copied question", "copied answer"]),
    ] {
        let host = Host::new();
        host.record("claude-origin", "claude", Some("builder"), "prov-claude-0");
        host.record("claude-fork", "claude", Some("aide"), "prov-claude-1");
        host.claude("work", "prov-claude-1", "claude-forked.jsonl");
        host.archived_roles(&format!("roles = [\"{role}\"]"));
        host.import(&[]);
        let texts: Vec<_> = host.texts().into_iter().map(|(_, _, text)| text).collect();
        assert_eq!(texts, expected, "{role}");
    }
}

#[test]
fn import_waits_for_a_month_that_live_capture_holds() {
    let host = populated();
    let month = host.path(&month_file("builder", "2026-12"));
    fs::create_dir_all(month.parent().unwrap()).unwrap();
    let lock = fs::File::create(month.with_extension("lock")).unwrap();
    lock.lock().unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(600));
        drop(lock);
    });
    let report = host.import(&[]);
    release.join().unwrap();
    assert_eq!(report["written"], 16);
}

#[test]
fn an_unreadable_transcript_is_reported_and_does_not_stop_the_others() {
    let host = populated();
    let path = host.codex("prov-codex-1");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let output = host.run_with(&["import", "--since", "2026-12-01"], &[]);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(output.code, 1, "{}", output.stdout_text());
    let error = &output.stdout_json()["error"];
    assert_eq!(error["code"], "archive-import-incomplete");
    assert_eq!(error["details"]["failures"].as_array().unwrap().len(), 1);
    assert_eq!(error["details"]["written"], 11);
    assert_eq!(host.rows().len(), 11);
}

#[test]
fn close_month_compresses_only_a_finished_month() {
    let host = Host::new();
    assert_eq!(
        succeeded(&host.run_with(&["close-month"], &[]))["closed"],
        json!([])
    );

    let current = jiff::Timestamp::now().strftime("%Y-%m").to_string();
    let old = host.path(&month_file("builder", "2020-01"));
    let open = host.path(&month_file("builder", &current));
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    fs::write(&old, "{\"id\":\"old\"}\n").unwrap();
    fs::write(&open, "{\"id\":\"open\"}\n").unwrap();
    let report = succeeded(&host.run_with(&["close-month"], &[]));
    let closed = old.with_extension("jsonl.zst");
    assert_eq!(report["closed"], json!([closed.to_str().unwrap()]));
    assert!(closed.exists() && !old.exists());
    assert_eq!(fs::read_to_string(&open).unwrap(), "{\"id\":\"open\"}\n");
}

#[test]
fn close_month_keeps_the_original_when_verification_fails() {
    let host = Host::new();
    let old = host.path(&month_file("builder", "2020-01"));
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    fs::write(&old, "{\"id\":\"old\"}\n").unwrap();
    // Compression and `zstd -t` succeed, but the content comes back different.
    let bin = host.path("bin");
    fs::create_dir_all(&bin).unwrap();
    let zstd = bin.join("zstd");
    fs::write(
        &zstd,
        "#!/bin/sh\ncase \" $* \" in *\" -d \"*) echo changed ;; esac\nexit 0\n",
    )
    .unwrap();
    fs::set_permissions(&zstd, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let output = host.run_with(&["close-month"], &[("PATH", &path)]);
    assert_eq!(output.code, 1, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["error"]["code"],
        "archive-close-failed"
    );
    assert_eq!(fs::read_to_string(&old).unwrap(), "{\"id\":\"old\"}\n");
    assert!(!old.with_extension("jsonl.zst").exists());
}

/// A provider can move its prompts to a record that the reader does not know.
/// The report must show that, not only store the answers.
#[test]
fn import_counts_answers_without_a_prompt() {
    let host = Host::new();
    host.record("codex-one", "codex", Some("builder"), "prov-codex-1");
    let path = host.codex("prov-codex-1");
    assert_eq!(host.import(&["--dry-run"])["answers_without_prompt"], 0);

    let known = fs::read_to_string(&path).unwrap();
    fs::write(&path, known.replace("user_message", "renamed_message")).unwrap();
    let report = host.import(&[]);
    assert_eq!(report["written"], 2);
    assert_eq!(report["answers_without_prompt"], 2);

    host.archived_roles("roles = [\"aide\"]");
    assert_eq!(host.import(&[])["answers_without_prompt"], 0);
}

#[test]
fn local_claude_collision_blocks_shared_cli_previews() {
    let host = Host::new();
    let id = uuid::Uuid::new_v4().to_string();
    host.record("shared", "claude", None, &id);
    host.live(&["shared"]);
    let write = |root: PathBuf, text: &str| {
        let project = root.join("projects/work");
        fs::create_dir_all(&project).unwrap();
        let row = json!({"type":"user","sessionId":id,"cwd":"/fixture/work",
            "message":{"role":"user","content":text}});
        fs::write(project.join(format!("{id}.jsonl")), format!("{row}\n")).unwrap();
    };
    let previews = || {
        succeeded(&run_resolved(
            "agent-session",
            &["previews", "shared", "--format", "json"],
            &host.options(),
        ))
    };
    write(host.path("home/.claude"), "shared question");
    assert_eq!(previews()["start"][0]["text"], "shared question");
    write(local_claude_dir(&host), "private question");
    let result = previews();
    assert_eq!(result["history_error"], "history-not-found");
    assert_eq!(result["start"], json!([]));
    assert_eq!(result["latest"], json!([]));
}

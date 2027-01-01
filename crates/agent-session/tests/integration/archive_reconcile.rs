//! `archive reconcile` through the real command and the daemon that runs it,
//! on synthetic transcripts only.

use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use nils_test_support::cmd::run_resolved;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::archive_commands::{Host, hex, human_id, month_file, populated, succeeded, text, tree};
use super::coordination::seed_activity_state;
use super::daemon_teardown::{Daemon, TmuxGroups};

/// Longer than any run here needs on a busy host.
const PATIENCE: Duration = Duration::from_secs(30);

impl Host {
    pub(super) fn reconcile(&self, args: &[&str]) -> Value {
        let mut full = vec!["reconcile"];
        full.extend_from_slice(args);
        succeeded(&self.run_with(&full, &[]))
    }

    /// Start a run that the test can stop.
    pub(super) fn spawn(&self, args: &[&str]) -> Child {
        Command::new(nils_test_support::bin::resolve("agent-session"))
            .arg("archive")
            .args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.path("home"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("AGENT_SESSION_STATE_DIR", self.path("state"))
            .env("AGENT_SESSION_ARCHIVE_DIR", self.path("archive"))
            .env("AGENT_SESSION_TMUX_BIN", self.path("tmux"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    /// Write a Claude transcript from `(type, text or tool, second)` lines.
    /// When the archive already has live rows for `id`, reuse each matching
    /// row's timestamp so reconcile checks the same month file regardless of
    /// calendar date or midnight/month-end crossings in UTC or local time.
    pub(super) fn transcript(&self, id: &str, lines: &[(&str, &str)]) {
        let mut live_timestamps = std::collections::HashMap::new();
        let mut turn_timestamps = std::collections::HashMap::new();
        for (path, bytes) in tree(&self.path("archive")) {
            if !path.extension().is_some_and(|ext| ext == "jsonl") {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            for line in text.lines() {
                let Ok(archived) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                if archived["provider_session_id"].as_str() != Some(id) {
                    continue;
                }
                let (Some(turn_id), Some(cls), Some(ts)) = (
                    archived["turn_id"].as_str(),
                    archived["cls"].as_str(),
                    archived["ts"].as_str(),
                ) else {
                    continue;
                };
                live_timestamps.insert((turn_id.to_owned(), cls.to_owned()), ts.to_owned());
                turn_timestamps
                    .entry(turn_id.to_owned())
                    .or_insert_with(|| ts.to_owned());
            }
        }

        let mut content = String::new();
        let mut turn = 0;
        for (index, (kind, value)) in lines.iter().enumerate() {
            if *kind == "ask" {
                turn += 1;
            }
            let turn_id = format!("p-{turn}");
            let cls = if *kind == "ask" { "human" } else { "final" };
            let timestamp = live_timestamps
                .get(&(turn_id.clone(), cls.to_owned()))
                .or_else(|| turn_timestamps.get(&turn_id))
                .cloned()
                .unwrap_or_else(|| format!("2026-12-08T10:00:{index:02}.000Z"));
            let mut row = json!({
                "uuid": format!("{id}-{index}"), "sessionId": id,
                "timestamp": timestamp,
            });
            if *kind == "ask" {
                row["type"] = "user".into();
                row["promptId"] = turn_id.into();
                row["turnPromptId"] = row["promptId"].clone();
                row["message"] = json!({"role": "user", "content": value});
            } else {
                let block = match *kind {
                    "tool" => json!({"type": "tool_use", "id": "t", "name": value, "input": {}}),
                    _ => json!({"type": "text", "text": value}),
                };
                row["type"] = "assistant".into();
                row["message"] = json!({"role": "assistant", "content": [block]});
            }
            content.push_str(&format!("{row}\n"));
        }
        let path = self.path(&format!("home/.claude/projects/work/{id}.jsonl"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// A row of live capture that waits in the spool.
    pub(super) fn spool(&self, id: &str, ts: &str, text: &str) {
        let row = json!({
            "v": 1, "id": id, "ts": ts, "turn_id": "t", "role": "builder", "session_id": "s",
            "provider_session_id": "p", "provider_msg_id": null, "host": short_host(),
            "harness": "claude", "speaker": "agent", "who": null, "cls": "final",
            "source": {"kind": "terminal", "msg_id": null}, "text": text, "capture": "hook",
            "redactions": 0, "model": null, "effort": null, "account": null, "stop_reason": null,
        });
        let spool = self.path("archive.spool");
        fs::create_dir_all(&spool).unwrap();
        fs::write(spool.join(format!("{id}.json")), row.to_string()).unwrap();
    }

    pub(super) fn spooled(&self) -> usize {
        tree(&self.path("archive.spool")).len()
    }

    /// Hold the lock of a month as another writer does.
    pub(super) fn hold(&self, month: &str) -> fs::File {
        let lock = self.path(month).with_extension("lock");
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let lock = fs::File::create(lock).unwrap();
        lock.lock().unwrap();
        lock
    }

    /// The real hook of the managed session `id`.
    pub(super) fn hook(&self, id: &str, event: &Value, archive_only: bool, envs: &[(&str, &str)]) {
        let options = self
            .options()
            .with_env("AGENT_SESSION_ID", id)
            .with_env("AGENT_SESSION_RUNTIME_ID", &format!("{id}-launch"))
            .with_envs(envs)
            .with_stdin_str(&event.to_string());
        let mut args = vec!["activity", "hook", "--agent", "claude"];
        if archive_only {
            args.extend(["--event", "ConversationArchive"]);
        }
        let output = run_resolved("agent-session", &args, &options);
        assert_eq!(output.code, 0, "{}", output.stderr_text());
    }

    pub(super) fn answers(&self) -> Vec<(String, bool)> {
        self.rows()
            .into_iter()
            .filter(|(_, row)| row["cls"] == "final")
            .map(|(_, row)| {
                let text = row["text"].as_str().unwrap().to_owned();
                (text, row["incomplete"] == true)
            })
            .collect()
    }
}

fn short_host() -> String {
    let month = month_file("r", "2026-12");
    let name = month.strip_prefix("archive/r/2026-12.").unwrap();
    name.strip_suffix(".jsonl").unwrap().to_owned()
}

pub(super) fn eventually(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub(super) fn answer(text: &str, incomplete: bool) -> (String, bool) {
    (text.into(), incomplete)
}

#[test]
fn reconcile_adds_the_missing_turns_of_each_harness_once() {
    let host = populated();
    // Live capture has one Codex answer already.
    let path = host.path(&month_file("builder", "2026-12"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let live = json!({"v": 1, "id": hex("codex|prov-codex-1|turn-1|final"),
        "cls": "final", "text": "codex final answer", "capture": "hook"});
    fs::write(&path, format!("{live}\n")).unwrap();

    let report = host.reconcile(&[]);
    assert_eq!(
        (&report["written"], &report["skipped"]),
        (&json!(15), &json!(1))
    );
    let rows = host.rows();
    for harness in ["claude", "codex", "agy"] {
        let of = rows.iter().filter(|(_, row)| row["harness"] == harness);
        assert!(of.clone().count() > 0, "{harness}");
        assert!(of.clone().all(|(_, row)| row["capture"] == "reconcile"));
    }
    let archive = tree(&host.path("archive"));
    let again = host.reconcile(&[]);
    assert_eq!(again["written"], 0);
    assert_eq!(tree(&host.path("archive")), archive);
}

#[test]
fn reconcile_can_be_limited_to_one_session() {
    let host = populated();
    let report = host.reconcile(&["--session", "codex-one"]);
    assert_eq!(report["written"], 5);
    let rows = host.rows();
    assert!(rows.iter().all(|(_, row)| row["session_id"] == "codex-one"));
}

/// The turns stay with the session that ran the conversation first, as in a run
/// without `--session`.
#[test]
fn a_session_that_resumed_the_conversation_of_another_one_can_be_selected() {
    let host = Host::new();
    host.record("first", "claude", Some("builder"), "prov-a");
    host.record("second", "claude", Some("builder"), "prov-a");
    host.transcript("prov-a", &[("ask", "QUESTION"), ("say", "ANSWER")]);

    let report = host.reconcile(&["--session", "second"]);
    assert_eq!(report["written"], 2);
    let rows = host.rows();
    assert!(rows.iter().all(|(_, row)| row["session_id"] == "first"));
    assert_eq!(host.reconcile(&[])["written"], 0);
}

#[test]
fn an_unknown_session_is_refused() {
    let host = Host::new();
    let mut new = host.record("new", "claude", Some("builder"), "prov-new");
    new.as_object_mut().unwrap().remove("provider_resume");
    host.write_record(&new);
    host.deleted("gone", Some("builder"), "prov-a", None);
    host.transcript("prov-a", &[("ask", "QUESTION"), ("say", "ANSWER")]);

    let output = host.run_with(&["reconcile", "--session", "absent"], &[]);
    assert_eq!(output.code, 65);
    assert_eq!(output.stdout_json()["error"]["code"], "session-not-found");

    assert_eq!(host.reconcile(&["--session", "new"])["written"], 0);
    assert_eq!(host.reconcile(&["--session", "gone"])["written"], 2);
}

#[test]
fn a_session_of_a_disputed_conversation_is_known() {
    let host = Host::new();
    host.deleted("gone", Some("builder"), "prov-a", None);
    host.deleted("later", Some("aide"), "prov-a", Some("work"));
    host.transcript("prov-a", &[("ask", "QUESTION"), ("say", "ANSWER")]);

    let report = host.reconcile(&["--session", "gone"]);
    assert_eq!(report["written"], 0);
    assert_eq!(report["conflicting_transcripts"], 1);
}

#[cfg(target_os = "linux")]
#[test]
fn a_row_that_the_hook_lost_at_its_deadline_is_added_once() {
    let host = populated();
    let shim = super::conversation_archive::shim(host.tmp.path(), "slow_sync_shim");
    let stop = json!({"hook_event_name": "Stop", "session_id": "prov-claude-1",
        "prompt_id": "p-1", "last_assistant_message": "first answer"});
    let slow = [
        ("LD_PRELOAD", shim.as_str()),
        ("SLOW_NEW_FILES_IN", ".spool/"),
    ];
    host.hook("claude-one", &stop, true, &slow);
    assert_eq!((host.rows().len(), host.spooled()), (0, 0));

    let id = hex("claude|prov-claude-1|p-1|final");
    for _ in 0..2 {
        host.reconcile(&["--session", "claude-one"]);
        let rows = host.rows();
        let found: Vec<_> = rows.iter().filter(|(_, row)| row["id"] == *id).collect();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1["text"], "first answer");
    }
}

#[test]
fn the_whole_spool_of_a_large_month_reaches_the_archive_in_one_run() {
    let host = Host::new();
    let month = host.path(&month_file("builder", "2026-12"));
    fs::create_dir_all(month.parent().unwrap()).unwrap();
    let filler = json!({"id": hex("filler"), "text": "x".repeat(1 << 20)});
    fs::write(&month, format!("{filler}\n").repeat(65)).unwrap();
    let ids: Vec<_> = (0..200).map(|n| hex(&format!("row {n}"))).collect();
    for id in &ids {
        host.spool(id, "2026-12-05T00:00:00.000Z", "spooled");
    }
    host.spool(&hex("other"), "2026-11-05T00:00:00.000Z", "other month");

    let report = host.reconcile(&[]);
    assert_eq!(report["spool"], json!({"drained": 201, "kept": 0}));
    assert_eq!(host.spooled(), 0);
    let stored: Vec<_> = host
        .rows()
        .into_iter()
        .map(|(_, row)| row["id"].clone())
        .collect();
    for id in &ids {
        assert_eq!(stored.iter().filter(|stored| *stored == id).count(), 1);
    }
}

#[test]
fn a_spool_file_that_changes_during_the_run_is_kept() {
    let host = Host::new();
    let id = hex("row");
    host.spool(&id, "2026-12-05T00:00:00.000Z", "first answer");
    let lock = host.hold(&month_file("builder", "2026-12"));
    let mut run = host.spawn(&["reconcile"]);
    // The run has read the spool when it waits for the month.
    let run_lock = host.path("state/archive-reconcile/run.lock");
    eventually("the run starts", || run_lock.exists());
    std::thread::sleep(Duration::from_secs(1));
    host.spool(&id, "2026-12-05T00:00:01.000Z", "later answer");
    drop(lock);
    assert!(run.wait().unwrap().success());
    assert_eq!(host.answers(), [answer("first answer", false)]);
    assert_eq!(host.spooled(), 1);

    assert_eq!(host.reconcile(&[])["spool"]["drained"], 1);
    assert_eq!(
        host.answers(),
        [answer("first answer", false), answer("later answer", false)]
    );
}

#[test]
fn an_unreadable_spool_file_stays_and_is_reported() {
    let host = populated();
    fs::create_dir_all(host.path("archive.spool")).unwrap();
    fs::write(host.path("archive.spool/broken.json"), "{").unwrap();
    let output = host.run_with(&["reconcile"], &[]);
    assert_eq!(output.code, 1, "{}", output.stdout_text());
    let error = &output.stdout_json()["error"];
    assert_eq!(error["code"], "archive-reconcile-incomplete");
    assert_eq!(error["details"]["written"], 16);
    let failures = error["details"]["failures"].as_array().unwrap();
    assert_eq!(failures.len(), 1);
    assert!(failures[0].as_str().unwrap().contains("broken.json"));
    assert_eq!(host.spooled(), 1);
}

#[test]
fn an_unfinished_turn_waits_for_a_live_session_and_is_stored_for_a_stopped_one() {
    let host = Host::new();
    host.record("claude-one", "claude", Some("aide"), "prov-a");
    let turn = [("ask", "question"), ("say", "so far"), ("tool", "Read")];
    host.transcript("prov-a", &turn);
    host.live(&["claude-one"]);
    host.reconcile(&[]);
    assert_eq!(host.texts(), [text("aide", "human", "question")]);

    host.live(&[]);
    host.reconcile(&[]);
    assert_eq!(host.answers(), [answer("so far", true)]);
    let archive = tree(&host.path("archive"));
    assert_eq!(host.reconcile(&[])["written"], 0);
    assert_eq!(tree(&host.path("archive")), archive);

    // The session is resumed and the turn ends, even with the same text.
    let mut done = turn.to_vec();
    done.push(("say", "so far"));
    host.transcript("prov-a", &done);
    host.live(&["claude-one"]);
    host.reconcile(&[]);
    assert_eq!(
        host.answers(),
        [answer("so far", true), answer("so far", false)]
    );
    assert_eq!(host.reconcile(&[])["written"], 0);
}

#[test]
fn a_codex_turn_that_never_ended_keeps_its_last_text() {
    let host = Host::new();
    host.record("codex-one", "codex", Some("aide"), "prov-codex-1");
    let path = host.codex("prov-codex-1");
    let event = |payload: Value| json!({"timestamp": "2026-12-02T09:00:00.000Z", "type": "event_msg", "payload": payload});
    let lines = [
        json!({"timestamp": "2026-12-02T08:59:00.000Z", "type": "session_meta",
            "payload": {"id": "prov-codex-1"}}),
        event(json!({"type": "task_started", "turn_id": "turn-9"})),
        event(json!({"type": "user_message", "message": "question"})),
        event(json!({"type": "agent_message", "phase": "commentary", "message": "so far"})),
    ];
    fs::write(&path, lines.map(|line| format!("{line}\n")).concat()).unwrap();
    host.live(&["codex-one"]);
    host.reconcile(&[]);
    assert_eq!(host.answers(), []);
    host.live(&[]);
    host.reconcile(&[]);
    assert_eq!(host.answers(), [answer("so far", true)]);
}

#[test]
fn the_last_answer_of_a_working_session_is_held_back() {
    let host = Host::new();
    host.record("claude-one", "claude", Some("aide"), "prov-a");
    host.transcript(
        "prov-a",
        &[("ask", "question"), ("say", "maybe more follows")],
    );
    host.live(&["claude-one"]);
    let idle = || {
        let none = Value::Null;
        let state = host.path("state");
        seed_activity_state(
            &state,
            "claude-one",
            "claude-one-launch",
            "waiting",
            none.clone(),
            none,
        );
    };
    idle();
    let prompt = json!({"hook_event_name": "UserPromptSubmit", "session_id": "prov-a",
        "prompt_id": "p-1", "prompt": "question"});
    host.hook("claude-one", &prompt, false, &[]);
    host.reconcile(&[]);
    assert_eq!(host.answers(), []);

    idle();
    host.reconcile(&[]);
    assert_eq!(host.answers(), [answer("maybe more follows", false)]);
}

#[test]
fn a_different_live_answer_stays_the_record_of_the_turn() {
    let host = Host::new();
    host.record("claude-one", "claude", Some("aide"), "prov-a");
    let stop = json!({"hook_event_name": "Stop", "session_id": "prov-a", "prompt_id": "p-1",
        "last_assistant_message": "live text"});
    // On a busy host the hook can give up before it stores the row. The row is
    // only the start of this test, so send the event again if it is missing.
    eventually("the live answer is stored", || {
        host.hook("claude-one", &stop, true, &[]);
        !host.answers().is_empty()
    });
    host.transcript("prov-a", &[("ask", "question"), ("say", "transcript text")]);
    host.reconcile(&[]);
    let archive = tree(&host.path("archive"));
    host.reconcile(&[]);
    assert_eq!(tree(&host.path("archive")), archive);
    let rows: Vec<_> = host.rows().into_iter().map(|(_, row)| row).collect();
    assert_eq!(rows.iter().filter(|row| row["cls"] == "final").count(), 2);
    let records = agent_memory::read::select_records(rows);
    let kept = records.iter().find(|row| row["cls"] == "final").unwrap();
    assert_eq!(
        (&kept["text"], &kept["capture"]),
        (&json!("live text"), &json!("hook"))
    );
}

#[test]
fn unchanged_transcripts_are_skipped_only_on_request() {
    let host = populated();
    let changed = |host: &Host| {
        let report = host.reconcile(&["--changed"]);
        let field = |key: &str| report[key].as_u64().unwrap();
        (field("written"), field("skipped"), field("unchanged"))
    };
    assert_eq!(changed(&host), (16, 0, 0));
    assert_eq!(changed(&host), (0, 0, 3));
    let path = host.path("home/.claude/projects/work/prov-claude-1.jsonl");
    let mut transcript = fs::read_to_string(&path).unwrap();
    for (kind, content) in [
        ("user", json!("new question")),
        ("assistant", json!([{"type": "text", "text": "new answer"}])),
    ] {
        let row = json!({"type": kind, "uuid": kind, "sessionId": "prov-claude-1", "promptId": "p-new",
            "timestamp": "2026-12-09T00:00:00.000Z", "message": {"role": kind, "content": content}});
        transcript.push_str(&format!("{row}\n"));
    }
    fs::write(&path, transcript).unwrap();
    assert_eq!(changed(&host), (2, 7, 2));
    // The shortcut does not hide rows that are missing from the archive.
    fs::remove_dir_all(host.path("archive")).unwrap();
    assert_eq!(host.reconcile(&[])["written"], 18);
}

#[test]
fn a_second_run_on_the_host_is_refused() {
    let host = populated();
    let dir = host.path("state/archive-reconcile");
    fs::create_dir_all(&dir).unwrap();
    let lock = fs::File::create(dir.join("run.lock")).unwrap();
    lock.lock().unwrap();
    let output = host.run_with(&["reconcile"], &[]);
    assert_eq!(output.code, 1, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["error"]["code"],
        "archive-reconcile-busy"
    );
    assert_eq!(host.rows().len(), 0);
}

#[test]
fn a_killed_run_leaves_whole_rows_and_the_next_run_completes() {
    let host = populated();
    // The first month is written, and the run waits for the second one.
    let lock = host.hold(&month_file("builder", "2027-01"));
    let mut run = host.spawn(&["reconcile"]);
    let first = host.path(&month_file("builder", "2026-12"));
    eventually("the first month is written", || {
        fs::read_to_string(&first).is_ok_and(|month| month.lines().count() == 10)
    });
    run.kill().unwrap();
    run.wait().unwrap();
    drop(lock);
    assert_eq!(host.rows().len(), 14);
    assert_eq!(host.reconcile(&["--changed"])["written"], 2);
    assert_eq!(host.rows().len(), 16);
}

/// `minutes` is the interval of the periodic run, or `None` for the default.
pub(super) fn serve(host: &Host, minutes: Option<&str>) -> (Daemon, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let root = host.tmp.path();
    let tmux = TmuxGroups::new(root, &host.path("tmux"));
    let mut command: Command = crate::serve_fixture::command(
        root,
        nils_test_support::bin::resolve("agent-session"),
        &host.path("state"),
        &tmux.bin,
        |command| {
            command
                .env("AGENT_SESSION_ARCHIVE_DIR", host.path("archive"))
                .args(["--bind", &addr.to_string(), "--token", "fixture-token"])
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Some(minutes) = minutes {
                command.env("AGENT_SESSION_ARCHIVE_RECONCILE_MINUTES", minutes);
            }
        },
    );
    let daemon = Daemon::spawn(&mut command, tmux);
    let health = format!("http://{addr}/healthz");
    eventually("the daemon answers", || healthy(&health));
    (daemon, health)
}

fn healthy(url: &str) -> bool {
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    client
        .get(url)
        .send()
        .is_ok_and(|response| response.status().is_success())
}

#[test]
fn the_daemon_reconciles_and_survives_a_failed_run() {
    let host = populated();
    let unreadable = host.codex("prov-codex-1");
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    let (_daemon, health) = serve(&host, Some("15"));
    eventually("the daemon writes the readable turns", || {
        host.rows().len() == 11
    });
    // The run ends after this file. A test that ends first removes the folder
    // under it.
    eventually("the run ends", || {
        Path::new(&host.path("state/archive-reconcile/unchanged.json")).exists()
    });
    assert!(healthy(&health));
}

/// The first run stores all old turns, so it needs a decision by the operator.
/// The list of roles alone does not start it.
#[test]
fn the_periodic_run_is_off_unless_an_interval_is_set() {
    let host = populated();
    for minutes in [None, Some("0")] {
        let (_daemon, _) = serve(&host, minutes);
        // A run would start right after the listener.
        std::thread::sleep(Duration::from_secs(2));
        assert!(!Path::new(&host.path("state/archive-reconcile")).exists());
        assert_eq!(host.rows().len(), 0, "{minutes:?}");
    }
    assert_eq!(host.reconcile(&[])["written"], 16);
}

#[test]
fn a_human_row_has_the_key_of_live_capture() {
    let host = Host::new();
    host.record("claude-one", "claude", Some("aide"), "prov-a");
    host.transcript("prov-a", &[("ask", "question")]);
    host.reconcile(&[]);
    assert_eq!(
        host.rows()[0].1["id"],
        human_id("claude", "prov-a", "p-1", "question")
    );
}

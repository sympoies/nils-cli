//! Conditional idle deletion through the CLI, against a live bridge and a
//! scripted stdio provider.

use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::turn_tests::{Harness, harness_with};
use super::{retire, send, send_tests, wake_tests};

const ID: &str = "agy-retire";

/// The scripted provider with a worker process below it, as agy runs one per
/// conversation. Its process ID is in `worker`. Writing to `late` makes the
/// provider report a tool call outside any turn. Nothing here starts processes
/// while idle, because Linux teardown refuses a changing process list.
fn harness() -> Harness {
    harness_with_worker("sleep 600")
}

fn harness_with_worker(worker: &str) -> Harness {
    let start = format!(
        r#"{worker} </dev/null >/dev/null 2>&1 &
echo $! > worker
mkfifo late
(
  read -r _ < late
  printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"'$SID'","update":{{"sessionUpdate":"tool_call","toolCallId":"late","status":"in_progress"}}}}}}'
) &
while IFS= read -r line; do
"#
    );
    harness_with(&wake_tests::PROVIDER.replace("while IFS= read -r line; do\n", &start))
}

fn worker(h: &Harness) -> libc::pid_t {
    let text = fs::read_to_string(h.root.join("worker")).unwrap();
    text.trim().parse().unwrap()
}

fn runs(pid: libc::pid_t) -> bool {
    super::control::process_identity(pid).unwrap().is_some()
}

fn session_file(h: &Harness, name: &str) -> std::path::PathBuf {
    h.context.state_dir.join("sessions").join(ID).join(name)
}

/// A session whose initial turn has completed.
fn finished(h: &Harness) -> String {
    h.start_with(ID, &["finish"]);
    h.wait_phase(ID, "waiting");
    // Recording the turn writes the activity once more under this lock. The
    // tests that edit it must not be overwritten.
    drop(crate::acquire_session_record_lock(&h.context, ID).unwrap());
    incarnation(h)
}

fn incarnation(h: &Harness) -> String {
    let record = crate::load_session_record(&h.context, ID).unwrap();
    record.runtime.unwrap().launch_id
}

fn delete(h: &Harness, incarnation: &str) -> Value {
    let output = Command::new(crate::current_runtime_helper().unwrap())
        .arg("--state-dir")
        .arg(&h.context.state_dir)
        .args(["delete", ID, "--if-idle", "--if-unread-empty"])
        .args(["--expected-incarnation", incarnation])
        .arg("--tmux-bin")
        .arg(&h.tmux.0)
        .args(["--format", "json"])
        .output()
        .unwrap();
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The refusal left the record, the bridge and the provider as they were.
fn assert_refused(h: &Harness, incarnation: &str, code: &str) -> Value {
    let result = delete(h, incarnation);
    assert_eq!(result["error"]["code"], code, "{result}");
    let record = crate::load_session_record(&h.context, ID).unwrap();
    assert_eq!(
        super::control::inspect(&h.context, &record)
            .err()
            .map(|e| e.code().to_string()),
        None
    );
    result["error"].clone()
}

#[test]
fn an_idle_session_is_retired_with_its_worker_after_its_workspace_is_gone() {
    let h = harness();
    let incarnation = finished(&h);
    let record = crate::load_session_record(&h.context, ID).unwrap();
    let worker = worker(&h);
    assert!(runs(worker));
    // A cleanup often removes the finished worktree before the session.
    fs::remove_dir_all(&h.root).unwrap();

    let result = delete(&h, &incarnation);

    assert_eq!(result["error"]["code"], Value::Null, "{result}");
    assert_eq!(result["data"]["deleted"], true);
    assert_eq!(result["data"]["killed"], true);
    assert!(crate::load_session_record(&h.context, ID).is_err());
    assert!(super::control::verify_stopped(&record).is_ok());
    assert!(!super::runtime_socket(&record).unwrap().exists());
    assert!(!runs(worker), "the worker outlived its session");
}

#[test]
fn an_active_turn_or_a_changed_incarnation_keeps_the_session() {
    let h = harness();
    h.start_with(ID, &[]);
    h.wait_phase(ID, "working");
    let incarnation = incarnation(&h);
    let error = assert_refused(&h, &incarnation, "session-state-mismatch");
    assert_eq!(error["details"]["state"], "working");
    h.touch("finish");
    h.wait_phase(ID, "waiting");
    assert_refused(&h, "another-launch", "session-incarnation-conflict");
}

/// The idle bridge settles the startup phase, but nothing recorded shows
/// that such a session is done, unlike for a clear.
#[test]
fn a_session_that_never_ran_a_turn_is_kept() {
    let h = harness();
    h.start_idle(ID);
    h.wait_phase(ID, "waiting");
    assert_refused(&h, &incarnation(&h), "session-status-unknown");
}

#[test]
fn a_message_that_arrived_after_the_turn_keeps_the_session() {
    let h = harness();
    let incarnation = finished(&h);
    wake_tests::queue_wake(&h, ID);
    assert_refused(&h, &incarnation, "session-mailbox-not-empty");
    let registry = h.context.state_dir.join("coordination/registry.json");
    let queued: Value = serde_json::from_slice(&fs::read(&registry).unwrap()).unwrap();
    assert_eq!(queued["messages"][0]["state"], "unread");
    fs::write(&registry, "{invalid").unwrap();
    assert_refused(&h, &incarnation, "session-mailbox-unknown");
}

/// The recorded activity still says waiting. Only the bridge knows that
/// something holds its input.
#[test]
fn input_held_at_the_bridge_keeps_the_session() {
    let h = harness();
    let incarnation = finished(&h);
    let record = crate::load_session_record(&h.context, ID).unwrap();
    let workspace = fs::File::open(&h.root).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let shell = runtime
        .block_on(super::shell::reserve(&h.context, &record, &workspace))
        .unwrap();
    assert!(shell.is_some());
    let error = assert_refused(&h, &incarnation, "session-state-mismatch");
    assert_eq!(error["details"]["state"], "working");
}

/// A bridge that cannot hold its input for the deletion proves nothing.
#[test]
fn a_bridge_without_the_capability_is_named_in_the_refusal() {
    let h = harness();
    let incarnation = finished(&h);
    let path = session_file(&h, "session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["runtime"]["agy_retire_v1"] = json!("an-earlier-launch");
    fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    let error = assert_refused(&h, &incarnation, "session-idle-delete-unsupported");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("resume it on the newer version"),
        "{error}"
    );
}

/// Activity of another conversation, or none, does not prove this one idle.
#[test]
fn activity_that_does_not_prove_idle_keeps_the_session() {
    let h = harness();
    let incarnation = finished(&h);
    let path = session_file(&h, "activity.json");
    let recorded = fs::read(&path).unwrap();
    let mut other: Value = serde_json::from_slice(&recorded).unwrap();
    other["provider_session_id"] = json!("another-conversation");
    fs::write(&path, other.to_string()).unwrap();
    assert_refused(&h, &incarnation, "session-status-unknown");
    fs::remove_file(&path).unwrap();
    assert_refused(&h, &incarnation, "session-status-unknown");
    fs::write(&path, recorded).unwrap();
    assert_eq!(delete(&h, &incarnation)["data"]["deleted"], true);
}

/// The client stays connected, but the bridge no longer vouches for idle.
#[test]
fn late_provider_work_ends_the_hold_and_keeps_the_session() {
    let h = harness();
    let incarnation = finished(&h);
    let record = crate::load_session_record(&h.context, ID).unwrap();
    let hold = retire::reserve(&h.context, &record).unwrap().unwrap();
    assert!(hold.held(&h.context, &record));
    let direct = send::dispatch(&h.context, &record, "direct", Duration::from_secs(1), None);
    assert_eq!(direct.unwrap_err(), send::SendRefusal::Busy);
    h.touch("late");
    let deadline = Instant::now() + Duration::from_secs(10);
    while send::readiness(&h.context, &record) != send::Readiness::Unobservable {
        assert!(Instant::now() < deadline, "the bridge never closed");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(!hold.held(&h.context, &record));
    drop(hold);
    assert_refused(&h, &incarnation, "session-status-unknown");
}

#[test]
fn a_send_during_the_deletion_reaches_no_provider() {
    let h = harness();
    let incarnation = finished(&h);
    // Stop at the first destructive tmux command, with every check passed.
    let tmux = fs::read_to_string(&h.tmux.0).unwrap();
    let (entered, release) = (h.home().join("entered"), h.home().join("release"));
    let barrier = format!(
        "#!/bin/sh\nif [ \"$1\" = if-shell ]; then : > {}; while [ ! -f {} ]; do sleep 0.02; done; fi\n",
        shell_words::quote(entered.to_str().unwrap()),
        shell_words::quote(release.to_str().unwrap()),
    );
    fs::write(&h.tmux.0, tmux.replace("#!/bin/sh\n", &barrier)).unwrap();

    let (deleted, sent) = std::thread::scope(|scope| {
        let deletion = scope.spawn(|| delete(&h, &incarnation));
        let deadline = Instant::now() + Duration::from_secs(8);
        while !entered.exists() && !deletion.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let sending = scope.spawn(|| send_tests::send(&h, ID, "guarded", &[]));
        std::thread::sleep(Duration::from_millis(200));
        let waited = !sending.is_finished();
        fs::write(&release, "").unwrap();
        let deleted = deletion.join().unwrap();
        (deleted, (waited, sending.join().unwrap().is_err()))
    });

    assert_eq!(deleted["data"]["deleted"], true, "{deleted}");
    assert_eq!(sent, (true, true));
    assert_eq!(wake_tests::prompts(&h).len(), 1);
}

/// agy may start short-lived processes while idle. Linux teardown refuses a
/// process list that changed under it, and the session must stay usable.
#[cfg(target_os = "linux")]
#[test]
fn a_deletion_refused_for_changing_processes_succeeds_once_they_settle() {
    let h = harness_with_worker(
        "sh -c 'while kill -0 $PPID && [ ! -f settle ]; do sleep 0.2 & sleep 0.002; done
         wait; : > settled; sleep 600'",
    );
    let incarnation = finished(&h);

    assert_refused(&h, &incarnation, "session-termination-failed");
    let record = crate::load_session_record(&h.context, ID).unwrap();
    assert_eq!(send::readiness(&h.context, &record), send::Readiness::Idle);

    h.touch("settle");
    h.wait_file("settled");
    let result = delete(&h, &incarnation);
    assert_eq!(result["data"]["deleted"], true, "{result}");
    assert!(crate::load_session_record(&h.context, ID).is_err());
}

/// The worker has its own process session and no session markers. On macOS
/// only its recorded descent ties it to the runtime. On Linux the control
/// group can end it with the rest, and then the deletion may succeed.
#[test]
fn a_deletion_succeeds_only_if_a_detached_worker_ended() {
    let h = harness_with_worker(
        "env -i /usr/bin/perl -MPOSIX -e 'POSIX::setsid(); $SIG{HUP}=\"IGNORE\"; sleep 600'",
    );
    let incarnation = finished(&h);
    let worker = worker(&h);
    let result = delete(&h, &incarnation);
    let survived = runs(worker);
    // SAFETY: kill takes no pointers; this test started the process.
    unsafe { libc::kill(worker, libc::SIGKILL) };
    if cfg!(target_os = "macos") {
        assert!(survived, "the fixture worker did not outlive the teardown");
    }
    if result["data"]["deleted"] == true {
        assert!(!survived, "{result}");
    } else {
        let error = &result["error"];
        assert_eq!(error["code"], "session-termination-failed", "{result}");
        assert_eq!(error["details"]["reason"], "process-still-running");
        assert!(crate::load_session_record(&h.context, ID).is_ok());
    }
}

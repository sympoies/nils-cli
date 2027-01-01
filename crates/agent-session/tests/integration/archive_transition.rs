//! The archive run before a delete, a clear, an account switch and a move, on
//! synthetic transcripts only.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use nils_test_support::cmd::{CmdOutput, run_resolved, run_with};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::archive_commands::{AGY, Host, succeeded, tree};
use super::archive_reconcile::{answer, eventually, serve};

const LAUNCH: &str = "11111111-1111-4111-8111-111111111111";
const LIMIT: Duration = Duration::from_secs(5);
const RUN_LOCK: &str = "state/archive-reconcile/run.lock";
const NOTES: &str = "state/archive-reconcile/deleted";

/// Every transition of the stopped session `one`. Only the delete succeeds.
/// The others are refused after the archive run, because nothing runs.
const TRANSITIONS: [(&[&str], &str); 4] = [
    (&["delete", "one"], ""),
    (&["clear", "one"], "session-not-running"),
    (
        &["account", "switch", "one", "--account", "work"],
        "claude-account-unsupported",
    ),
    (
        &[
            "resume-move",
            "stop",
            "--session",
            "one",
            "--incarnation",
            LAUNCH,
        ],
        "resume-source-unknown",
    ),
];

/// A stopped session whose only turn is not in the archive yet.
/// Reconcile is switched on.
fn stopped() -> Host {
    let host = Host::new();
    host.archived_roles("roles = [\"builder\"]\nreconcile_minutes = 15");
    let mut record = host.record("one", "claude", Some("builder"), "prov-a");
    record["runtime"]["launch_id"] = LAUNCH.into();
    record["tmux_runtime_never_launched"] = LAUNCH.into();
    host.write_record(&record);
    host.transcript("prov-a", &[("ask", "QUESTION"), ("say", "ANSWER")]);
    let script = "#!/bin/sh\n[ \"$1\" = has-session ] && { echo \"can't find session: one\" >&2; exit 1; }\nexit 0\n";
    fs::write(host.path("tmux"), script).unwrap();
    host
}

/// An agy session on conversation `id`, with reconcile switched on.
fn agy(id: &str) -> Host {
    let host = Host::new();
    host.archived_roles("roles = [\"builder\"]\nreconcile_minutes = 15");
    host.record("one", "agy", Some("builder"), id);
    host
}

fn transition(host: &Host, args: &[&str]) -> CmdOutput {
    let args = [args, &["--format", "json"]].concat();
    run_resolved("agent-session", &args, &host.options())
}

fn assert_outcome(output: &CmdOutput, code: &str) {
    if code.is_empty() {
        assert_eq!(succeeded(output)["deleted"], true);
    } else {
        assert_eq!(output.stdout_json()["error"]["code"], code);
    }
}

/// What the journal says about the archive run: `None` if there was none.
fn recorded(host: &Host) -> Option<Value> {
    let journal = fs::read_to_string(host.path("state/lifecycle/one/current.jsonl")).ok()?;
    let rows = journal
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap());
    let runs: Vec<_> = rows
        .filter(|row| row["operation"] == "archive-reconcile")
        .collect();
    assert!(runs.len() < 2, "{runs:?}");
    runs.first().map(|row| match &row["result"]["ok"] {
        Value::Bool(true) => "complete".into(),
        _ => row["result"]["code"].clone(),
    })
}

fn hold_run(host: &Host) -> fs::File {
    let path = host.path(RUN_LOCK);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let lock = fs::File::create(path).unwrap();
    lock.lock().unwrap();
    lock
}

#[test]
fn each_transition_first_stores_the_missing_turns() {
    for (args, code) in TRANSITIONS {
        let host = stopped();
        assert_outcome(&transition(&host, args), code);
        assert_eq!(host.answers(), [answer("ANSWER", false)], "{args:?}");
        assert_eq!(recorded(&host), Some("complete".into()), "{args:?}");
    }
}

#[test]
fn a_session_whose_role_is_not_on_the_list_has_no_run_and_no_note() {
    for (args, code) in TRANSITIONS {
        let host = stopped();
        host.archived_roles("roles = [\"aide\"]\nreconcile_minutes = 15");
        assert_outcome(&transition(&host, args), code);
        assert_eq!(recorded(&host), None, "{args:?}");
        assert!(!host.path("state/archive-reconcile").exists(), "{args:?}");
        assert_eq!(host.rows().len(), 0, "{args:?}");
    }
}

/// A run stores every old turn of the session, so it needs the same decision by
/// the operator as the periodic run.
#[test]
fn a_transition_has_no_run_while_reconcile_is_off() {
    for table in [
        "roles = [\"builder\"]",
        "roles = [\"builder\"]\nreconcile_minutes = 0",
    ] {
        for (args, code) in TRANSITIONS {
            let host = stopped();
            host.archived_roles(table);
            assert_outcome(&transition(&host, args), code);
            assert_eq!(recorded(&host), None, "{args:?} {table}");
            assert_eq!(host.rows().len(), 0, "{args:?} {table}");
            // The import that comes later still finds the owner.
            assert_eq!(host.import(&[])["written"], 2, "{args:?} {table}");
        }
    }
}

#[test]
fn a_failed_run_does_not_change_the_transition() {
    for (args, code) in TRANSITIONS {
        let host = stopped();
        fs::create_dir_all(host.path("archive.spool")).unwrap();
        fs::write(host.path("archive.spool/broken.json"), "{").unwrap();
        let output = transition(&host, args);
        assert_outcome(&output, code);
        assert_eq!(recorded(&host), Some("archive-reconcile-failed".into()));
        assert!(output.stderr_text().contains("archive-reconcile-failed"));
    }
}

#[test]
fn a_transition_continues_after_the_limit_and_a_later_run_adds_the_turns() {
    std::thread::scope(|scope| {
        for (args, code) in TRANSITIONS {
            scope.spawn(move || {
                let host = stopped();
                let lock = hold_run(&host);
                let started = Instant::now();
                let output = transition(&host, args);
                assert!(started.elapsed() >= LIMIT, "{args:?}");
                assert_outcome(&output, code);
                assert_eq!(recorded(&host), Some("archive-reconcile-timed-out".into()));
                assert_eq!(host.answers(), [], "{args:?}");
                drop(lock);

                eventually("the turns are stored", || {
                    let output = host.run_with(&["reconcile", "--changed"], &[]);
                    output.code == 0
                });
                let rows = host.rows();
                assert_eq!(rows.len(), 2, "{args:?}");
                assert!(
                    rows.iter()
                        .all(|(role, row)| role == "builder" && row["session_id"] == "one")
                );
            });
        }
    });
}

/// A run that is still writing when the limit passes must not write into the
/// state directory after the transition returns, because the transition stops
/// it. Without that, a slow child resurrects the fixture tree the test just
/// dropped, which the tempdir probe reports as a leak. `strace` holds the
/// `mkdir` of `state/archive-batches`, the child's first write after it takes
/// the run lock, for three seconds, so that write lands past the limit and the
/// race does not need load to show. `strace` also waits for every process it
/// traces, so a child that outlives the transition has finished writing by the
/// time the command returns.
#[test]
fn a_run_stalled_past_the_limit_writes_nothing_after_the_transition_returns() {
    let Ok(output) = Command::new("sh")
        .arg("-c")
        .arg("command -v strace")
        .output()
    else {
        eprintln!("skipping stalled-run test: strace is unavailable");
        return;
    };
    let strace = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || strace.is_empty() {
        eprintln!("skipping stalled-run test: strace is unavailable");
        return;
    }
    let host = stopped();
    let real = nils_test_support::bin::resolve("agent-session");
    let wrapper = host.path("strace-wrapper");
    fs::create_dir_all(&wrapper).unwrap();
    let script = format!(
        "#!/bin/sh\nexec {strace} -f -qq -P '{}' -e trace=mkdir,mkdirat \\
        -e inject=mkdir,mkdirat:delay_enter=3s \\
        {} \"$@\" 2>/dev/null\n",
        host.path("state/archive-batches").display(),
        real.display()
    );
    fs::write(wrapper.join("agent-session"), script).unwrap();
    fs::set_permissions(
        wrapper.join("agent-session"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();

    let lock = hold_run(&host);
    let started = Instant::now();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(4600));
            drop(lock);
        });
        let binary = wrapper.join("agent-session");
        let output = run_with(
            &binary,
            &["delete", "one", "--format", "json"],
            &host.options(),
        );
        assert!(started.elapsed() >= LIMIT);
        assert_outcome(&output, "");
        assert_eq!(recorded(&host), Some("archive-reconcile-timed-out".into()));
        assert!(
            !host.path("state/archive-batches").exists(),
            "the archive run wrote after the transition returned"
        );
    });
}

#[test]
fn a_transition_waits_for_an_active_run() {
    let host = stopped();
    let lock = hold_run(&host);
    std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            drop(lock);
        });
        assert_outcome(&transition(&host, &["delete", "one"]), "");
    });
    assert_eq!(recorded(&host), Some("complete".into()));
    assert_eq!(host.answers(), [answer("ANSWER", false)]);
}

/// An agy session clears through its bridge and not through its terminal. No
/// bridge runs here, so the clear is refused after the archive run.
#[test]
fn a_clear_of_an_agy_session_first_stores_the_missing_turns() {
    let host = agy(AGY);
    host.agy(AGY);
    let output = transition(&host, &["clear", "one"]);
    assert_eq!(output.stdout_json()["ok"], false);
    assert_eq!(recorded(&host), Some("complete".into()));
    assert_eq!(host.rows().len(), 4);
}

/// Each clear leaves a receipt that names the conversation it replaced.
#[test]
fn the_conversations_before_two_agy_clears_belong_to_their_session() {
    let second = AGY.replace("0001", "0002");
    let host = agy(&AGY.replace("0001", "0003"));
    let receipts = host.session_dir("one").join("clear-receipts");
    fs::create_dir_all(&receipts).unwrap();
    for id in [AGY, &second] {
        host.agy(id);
        let receipt = json!({"schema_version": "agent-session.clear-receipt.v1", "id": "one",
            "provider": "agy", "old_provider_session_id": id});
        fs::write(receipts.join(format!("{id}.json")), receipt.to_string()).unwrap();
    }
    let report = host.reconcile(&["--session", "one"]);
    assert_eq!(report["written"], 8);
    assert_eq!(report["unowned_transcripts"], 0);
}

#[test]
fn a_deleted_session_leaves_a_private_note_until_its_turns_are_stored() {
    let host = stopped();
    // An earlier conversation, which only the clear receipt names.
    let receipts = host.session_dir("one").join("clear-receipts");
    fs::create_dir_all(&receipts).unwrap();
    let receipt = json!({"schema_version": "agent-session.clear-receipt.v1", "id": "one",
        "provider": "claude", "old_provider_session_id": "prov-old"});
    fs::write(receipts.join("one.json"), receipt.to_string()).unwrap();
    host.transcript(
        "prov-old",
        &[("ask", "OLD QUESTION"), ("say", "OLD ANSWER")],
    );

    fs::write(
        host.session_dir("one").join(".retired-provider-failure"),
        b"failed",
    )
    .unwrap();
    let lock = hold_run(&host);
    assert_outcome(&transition(&host, &["delete", "one"]), "");
    assert!(!host.session_dir("one").exists());
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let notes = tree(&host.path(NOTES));
    assert_eq!(notes.len(), 1);
    let (path, bytes) = notes.first_key_value().unwrap();
    assert_eq!(
        (mode(&host.path(NOTES)), mode(&host.path(NOTES).join(path))),
        (0o700, 0o600)
    );
    let note = String::from_utf8(bytes.clone()).unwrap();
    assert!(note.contains("prov-a") && note.contains("prov-old"));
    assert!(!note.contains("QUESTION") && !note.contains("ANSWER"));
    drop(lock);

    // Another session's run leaves the note for the run that can use it.
    host.record("other", "claude", Some("builder"), "prov-other");
    host.reconcile(&["--session", "other"]);
    assert_eq!(tree(&host.path(NOTES)).len(), 1);
    host.reconcile(&["--changed"]);
    assert_eq!(host.rows().len(), 4);
    assert_eq!(tree(&host.path(NOTES)).len(), 0);
}

/// The note is the only record of the role, so no form of a delete may skip it.
#[test]
fn each_form_of_a_delete_leaves_a_note() {
    let forms: [&[&str]; 3] = [
        &[],
        &["--if-stopped", "--expected-incarnation", LAUNCH],
        &["--leave-processes"],
    ];
    let notes = forms.map(|form| {
        let host = stopped();
        host.archived_roles("roles = [\"builder\"]");
        assert_outcome(&transition(&host, &[&["delete", "one"], form].concat()), "");
        assert!(!host.session_dir("one").exists(), "{form:?}");
        tree(&host.path(NOTES)).len()
    });
    assert_eq!(notes, [1, 1, 1]);
}

#[test]
fn a_record_that_maintenance_removes_leaves_a_note() {
    let host = stopped();
    host.archived_roles("roles = [\"builder\"]");
    // Maintenance offers the removal only if the runtime cannot be identified.
    let path = host.session_dir("one").join("session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let fields = record.as_object_mut().unwrap();
    fields.remove("tmux_runtime_never_launched");
    host.write_record(&record);
    let (_daemon, health) = serve(&host, None);
    let url = health.replace("/healthz", "/sessions/one/maintenance");
    let schema = "agent-session.session-maintenance.v2";
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap();
    let send = |request: reqwest::blocking::RequestBuilder| {
        let reply = request.bearer_auth("fixture-token").send().unwrap();
        let (ok, body) = (reply.status().is_success(), reply.text().unwrap());
        assert!(ok, "{body}");
        serde_json::from_str::<Value>(&body).unwrap()
    };
    let query = format!("{url}?operation=delete&schema_version={schema}");
    let preview = send(client.get(query))["data"]["maintenance"].take();
    let action = json!({
        "schema_version": schema, "operation": "delete", "action": "remove_console_record",
        "expected_session_incarnation": preview["session_incarnation"],
        "expected_session_generation": preview["session_generation"],
        "expected_preview_digest": preview["preview_digest"], "confirmed": true,
    });
    send(client.post(format!("{url}/actions")).json(&action));
    assert!(!host.session_dir("one").exists());
    assert_eq!(tree(&host.path(NOTES)).len(), 1);
}

/// A failed delete keeps the record, which can get another role later.
#[test]
fn the_note_of_a_failed_delete_does_not_dispute_the_record() {
    let host = stopped();
    let path = host.session_dir("one").join("session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let lock = hold_run(&host);
    assert_outcome(&transition(&host, &["delete", "one"]), "");
    drop(lock);
    assert_eq!(tree(&host.path(NOTES)).len(), 1);

    record["role"] = "aide".into();
    host.write_record(&record);
    host.archived_roles("roles = [\"aide\", \"builder\"]");
    let report = host.reconcile(&[]);
    assert_eq!(report["conflicting_transcripts"], 0);
    let roles: Vec<_> = host.rows().into_iter().map(|(role, _)| role).collect();
    assert_eq!(roles, ["aide", "aide"]);
}

/// Move the delete of a note to 30 days and one hour ago.
fn age_note(host: &Host, name: &Path) {
    let path = host.path(NOTES).join(name);
    let mut note: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let old = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(24 * 30 + 1);
    note["deleted_at"] = old.to_string().into();
    fs::write(path, note.to_string()).unwrap();
}

#[test]
fn a_note_survives_an_incomplete_run_and_expires_after_30_days() {
    let host = stopped();
    fs::create_dir_all(host.path("archive.spool")).unwrap();
    fs::write(host.path("archive.spool/broken.json"), "{").unwrap();
    assert_outcome(&transition(&host, &["delete", "one"]), "");
    let failures = || {
        let output = host.run_with(&["reconcile"], &[]);
        assert_eq!(output.code, 1);
        output.stdout_json()["error"]["details"]["failures"].clone()
    };
    assert_eq!(failures().as_array().unwrap().len(), 1);
    let notes = tree(&host.path(NOTES));
    assert_eq!(notes.len(), 1);

    age_note(&host, notes.first_key_value().unwrap().0);
    let failures = failures();
    assert!(failures.to_string().contains("expired"), "{failures}");
    assert_eq!(tree(&host.path(NOTES)).len(), 0);
}

/// Without a periodic run, no other run removes an old note.
#[test]
fn the_daemon_removes_an_expired_note_while_reconcile_is_off() {
    let host = stopped();
    host.archived_roles("roles = [\"builder\"]");
    assert_outcome(&transition(&host, &["delete", "one"]), "");
    let name = tree(&host.path(NOTES)).into_keys().next().unwrap();
    let notes = host.path(NOTES);
    fs::copy(notes.join(&name), notes.join("new.json")).unwrap();
    age_note(&host, &name);

    let (_daemon, _) = serve(&host, None);
    eventually("the daemon removes the expired note", || {
        tree(&notes).into_keys().eq([PathBuf::from("new.json")])
    });
    assert_eq!(host.rows().len(), 0);
}

#[test]
fn a_delete_continues_when_its_note_cannot_be_written() {
    let host = stopped();
    fs::create_dir_all(host.path(NOTES).parent().unwrap()).unwrap();
    fs::write(host.path(NOTES), "").unwrap();
    let output = transition(&host, &["delete", "one"]);
    assert_outcome(&output, "");
    assert!(output.stderr_text().contains("archive-delete-note-failed"));
}

#[test]
fn the_daemon_stores_the_missing_turns_before_a_delete() {
    let host = stopped();
    let (_daemon, health) = serve(&host, Some("15"));
    eventually("the first periodic run ends", || {
        host.answers() == [answer("ANSWER", false)]
    });
    host.transcript(
        "prov-a",
        &[
            ("ask", "QUESTION"),
            ("say", "ANSWER"),
            ("ask", "NEXT"),
            ("say", "LATER"),
        ],
    );
    let url = health.replace("/healthz", "/sessions/one");
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap();
    let reply = client
        .delete(url)
        .bearer_auth("fixture-token")
        .send()
        .unwrap();
    assert!(reply.status().is_success(), "{}", reply.text().unwrap());
    assert_eq!(recorded(&host), Some("complete".into()));
    assert_eq!(
        host.answers(),
        [answer("ANSWER", false), answer("LATER", false)]
    );
}

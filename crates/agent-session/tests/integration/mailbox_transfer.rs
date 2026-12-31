//! Operator transfer of unread mail from a stopped session to its successor
//! (`sympoies/nils-cli#3968`). Every session here is synthetic and disposable.
use super::*;
use crate::coordination::{capability, load_coordination_registry, rewrite_registry, seed_brokers};
use pretty_assertions::{assert_eq, assert_ne};

#[path = "mailbox_transfer_remote.rs"]
mod remote;

const SOURCE: &str = "guarded-delete";
const SUCCESSOR: &str = "successor";
const SUCCESSOR_INCARNATION: &str = "successor-incarnation";

/// A source whose runtime has stopped, a live successor and a live sender. The
/// source broker stays registered until `retire_source_broker`.
struct Handoff {
    fixture: Fixture,
    incarnation: String,
}

impl Handoff {
    fn new() -> Self {
        let mut fixture = Fixture::new();
        let incarnation = fixture.mark_runtime_stopped();
        let record = fs::read(fixture.session.join("session.json")).unwrap();
        seed_brokers(
            &fixture.state,
            &[
                (
                    "sender",
                    "sender-incarnation",
                    "fixture-sender-capability-material",
                ),
                (SOURCE, &incarnation, "fixture-source-capability-material"),
                (
                    SUCCESSOR,
                    SUCCESSOR_INCARNATION,
                    "fixture-successor-capability-material",
                ),
                (
                    "relay",
                    "relay-incarnation",
                    "fixture-relay-capability-material",
                ),
            ],
        );
        fs::write(fixture.session.join("session.json"), record).unwrap();
        Self {
            fixture,
            incarnation,
        }
    }

    fn cli(&self, args: &[&str], envs: &[(&str, &str)]) -> nils_test_support::cmd::CmdOutput {
        let mut full = vec!["--state-dir", self.fixture.state.to_str().unwrap()];
        full.extend_from_slice(args);
        run(self.fixture._tmp.path(), &full, envs)
    }

    fn send(&self, from: &str, to: &str, key: &str, extra: &[&str]) -> String {
        let body = self.fixture._tmp.path().join(format!("{key}.txt"));
        fs::write(&body, format!("synthetic body {key}")).unwrap();
        let capability = capability(&self.fixture.state, from);
        let idempotency_key = format!("transfer-test-{key}");
        let mut args = vec![
            "message",
            "send",
            "--from",
            from,
            "--to",
            to,
            "--body-file",
            body.to_str().unwrap(),
            "--capability-file",
            &capability,
            "--idempotency-key",
            &idempotency_key,
            "--format",
            "json",
        ];
        args.extend_from_slice(extra);
        let output = self.cli(&args, &[]);
        assert_eq!(output.code, 0, "{}", output.stdout_text());
        output.stdout_json()["data"]["message_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn forward(&self, holder: &str, message: &str, to: &str) -> String {
        let capability = capability(&self.fixture.state, holder);
        let idempotency_key = format!("transfer-test-forward-{message}");
        let output = self.cli(
            &[
                "message",
                "forward",
                "--session",
                holder,
                "--message",
                message,
                "--if-revision",
                "1",
                "--to",
                to,
                "--capability-file",
                &capability,
                "--idempotency-key",
                &idempotency_key,
                "--format",
                "json",
            ],
            &[],
        );
        assert_eq!(output.code, 0, "{}", output.stdout_text());
        output.stdout_json()["data"]["message_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn retire_source_broker(&self) {
        let capability = capability(&self.fixture.state, SOURCE);
        rewrite_registry(&self.fixture.state, |registry| {
            registry["brokers"][SOURCE]["state"] = json!("stopped");
        });
        fs::remove_file(capability).unwrap();
    }

    fn transfer_args<'a>(
        &'a self,
        from: &'a str,
        from_incarnation: &'a str,
        to: &'a str,
        to_incarnation: &'a str,
    ) -> Vec<&'a str> {
        vec![
            "message",
            "transfer",
            "--from",
            from,
            "--from-incarnation",
            from_incarnation,
            "--to",
            to,
            "--to-incarnation",
            to_incarnation,
            "--tmux-bin",
            self.fixture.tmux.to_str().unwrap(),
            "--format",
            "json",
        ]
    }

    fn transfer(&self, extra: &[&str]) -> nils_test_support::cmd::CmdOutput {
        let mut args =
            self.transfer_args(SOURCE, &self.incarnation, SUCCESSOR, SUCCESSOR_INCARNATION);
        args.extend_from_slice(extra);
        self.cli(&args, &[])
    }

    fn applied(&self) -> Value {
        let output = self.transfer(&["--apply"]);
        assert_eq!(output.code, 0, "{}", output.stdout_text());
        output.stdout_json()["data"].clone()
    }

    fn guarded_delete(&self) -> nils_test_support::cmd::CmdOutput {
        self.cli(
            &[
                "delete",
                SOURCE,
                "--if-stopped",
                "--expected-incarnation",
                &self.incarnation,
                "--if-unread-empty",
                "--tmux-bin",
                self.fixture.tmux.to_str().unwrap(),
                "--format",
                "json",
            ],
            &[],
        )
    }

    fn messages(&self) -> Vec<Value> {
        load_coordination_registry(&self.fixture.state)["messages"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn message(&self, id: &str) -> Value {
        self.messages()
            .into_iter()
            .find(|row| row["message_id"] == id)
            .unwrap()
    }

    fn held_by(&self, session: &str) -> Vec<Value> {
        self.messages()
            .into_iter()
            .filter(|row| row["recipient_session_id"] == session)
            .collect()
    }

    fn registry_bytes(&self) -> Vec<u8> {
        fs::read(self.fixture.state.join("coordination/registry.json")).unwrap()
    }
}

fn assert_refused(handoff: &Handoff, args: &[&str], envs: &[(&str, &str)], code: &str) {
    let before = handoff.registry_bytes();
    let mut args = args.to_vec();
    args.push("--apply");
    let output = handoff.cli(&args, envs);
    assert_ne!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["error"]["code"],
        code,
        "{}",
        output.stdout_text()
    );
    assert!(!output.stdout_text().contains("synthetic body"));
    assert_eq!(
        handoff.registry_bytes(),
        before,
        "{code} changed the mailbox"
    );
}

#[test]
fn transfer_moves_unread_mail_from_a_stopped_source() {
    let handoff = Handoff::new();
    let first = handoff.send("sender", SOURCE, "first", &["--category", "handoff"]);
    let second = handoff.send("sender", SOURCE, "second", &[]);
    handoff.retire_source_broker();

    let result = handoff.applied();
    assert_eq!(
        result["schema_version"],
        "agent-session.message-transfer.v1"
    );
    assert_eq!(result["applied"], true);
    assert_eq!(result["complete"], true);
    assert_eq!(result["remaining_unread"], 0);
    assert_eq!(result["other_incarnation_unread"], 0);
    assert!(!result.to_string().contains("synthetic body"));
    let rows = result["messages"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(handoff.held_by(SUCCESSOR).len(), 2);
    for source_id in [&first, &second] {
        let row = rows
            .iter()
            .find(|row| row["source_message_id"] == source_id.as_str())
            .unwrap();
        assert_eq!(row["state"], "delivered");
        let destination_id = row["destination_message_id"].as_str().unwrap();
        assert_eq!(row["receipt"]["message_id"], destination_id);
        assert_eq!(row["receipt"]["state"], "delivered");
        assert_eq!(row["receipt"]["recipient"]["session_id"], SUCCESSOR);
        assert_eq!(
            row["receipt"]["recipient"]["session_incarnation"],
            SUCCESSOR_INCARNATION
        );
        assert!(row["receipt"]["persisted_at_epoch"].is_i64());

        let source = handoff.message(source_id);
        let copy = handoff.message(destination_id);
        assert_eq!(source["state"], "transferred");
        assert_eq!(source["transfer"]["message_id"], destination_id);
        assert_eq!(copy["state"], "unread");
        for field in ["body", "category", "expires_at_epoch"] {
            assert_eq!(copy[field], source[field], "{field}");
        }
        let provenance = &copy["forwarding"];
        assert_eq!(provenance["original_message_id"], source_id.as_str());
        assert_eq!(provenance["original_sender"]["session_id"], "sender");
        assert_eq!(
            provenance["original_created_at_epoch"],
            source["created_at_epoch"]
        );
        assert_eq!(
            provenance["hops"][0]["source_message_id"],
            source_id.as_str()
        );
    }

    // A lost response is recovered by running the same command again.
    let replay = handoff.applied();
    assert_eq!(replay["complete"], true);
    assert_eq!(replay["messages"], result["messages"]);
    assert_eq!(handoff.held_by(SUCCESSOR).len(), 2);

    let deleted = handoff.guarded_delete();
    assert_eq!(deleted.code, 0, "{}", deleted.stdout_text());
}

#[test]
fn transfer_preview_changes_nothing() {
    let handoff = Handoff::new();
    let message = handoff.send("sender", SOURCE, "preview", &[]);
    handoff.retire_source_broker();
    let before = handoff.registry_bytes();

    let output = handoff.transfer(&[]);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    let result = output.stdout_json()["data"].clone();
    assert_eq!(result["applied"], false);
    assert_eq!(result["complete"], false);
    assert_eq!(result["remaining_unread"], 1);
    assert_eq!(result["messages"][0]["source_message_id"], message.as_str());
    assert_eq!(result["messages"][0]["state"], "eligible");
    assert_eq!(result["messages"][0]["destination_message_id"], Value::Null);
    assert_eq!(handoff.registry_bytes(), before);
}

#[test]
fn transfer_refuses_unproven_sources() {
    let handoff = Handoff::new();
    handoff.send("sender", SOURCE, "guarded", &[]);
    let args = handoff.transfer_args(
        SOURCE,
        &handoff.incarnation,
        SUCCESSOR,
        SUCCESSOR_INCARNATION,
    );
    for (status, code) in [
        ("running", "session-state-mismatch"),
        ("unknown", "session-status-unknown"),
    ] {
        fs::write(&handoff.fixture.name_status, status).unwrap();
        assert_refused(&handoff, &args, &[], code);
    }
    fs::write(&handoff.fixture.name_status, "stopped").unwrap();
    for (from, incarnation, code) in [
        (
            SOURCE,
            "replaced-incarnation",
            "session-incarnation-conflict",
        ),
        (
            "guarded-del",
            handoff.incarnation.as_str(),
            "session-not-found",
        ),
    ] {
        let args = handoff.transfer_args(from, incarnation, SUCCESSOR, SUCCESSOR_INCARNATION);
        assert_refused(&handoff, &args, &[], code);
    }
}

#[test]
fn transfer_and_delete_require_current_and_prior_stop_proof() {
    let handoff = Handoff::new();
    handoff.send("sender", SOURCE, "guarded", &[]);
    let path = handoff.fixture.session.join("session.json");
    let stopped: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let before = handoff.registry_bytes();
    let prior = crate::cli::spawn_test_process_group();
    for case in [
        "missing",
        "replaced",
        "foreign-prior",
        "live-prior",
        "never-with-prior",
    ] {
        let mut record = stopped.clone();
        let mut identity = record["delete_tmux_identity"].clone();
        match case {
            "missing" => {
                record
                    .as_object_mut()
                    .unwrap()
                    .remove("delete_tmux_identity");
            }
            "replaced" => record["delete_tmux_identity"]["launch_id"] = json!("other"),
            "foreign-prior" => {
                identity["launch_id"] = json!("other");
                record["delete_tmux_prior_identities"] = json!([identity]);
            }
            "live-prior" => {
                identity["pane_pid"] = json!(prior.pid());
                identity["process_group_id"] = json!(prior.pid());
                record["delete_tmux_prior_identities"] = json!([identity]);
            }
            "never-with-prior" => {
                record
                    .as_object_mut()
                    .unwrap()
                    .remove("delete_tmux_identity");
                record["tmux_runtime_never_launched"] = json!(handoff.incarnation);
                record["delete_tmux_prior_identities"] = json!([identity]);
            }
            _ => unreachable!(),
        }
        fs::write(&path, record.to_string()).unwrap();
        for output in [handoff.transfer(&["--apply"]), handoff.guarded_delete()] {
            assert_ne!(output.code, 0, "{case}");
            let error = &output.stdout_json()["error"];
            assert_eq!(error["code"], "session-status-unknown", "{case}");
            assert_eq!(error["details"], json!({"id":SOURCE, "state":"unknown"}));
            assert_eq!(handoff.registry_bytes(), before);
            assert!(path.exists());
        }
    }
    assert!(prior.is_running());
    assert!(!handoff.fixture.killed.exists());
}

#[test]
fn transfer_refuses_mismatched_destinations() {
    let handoff = Handoff::new();
    handoff.send("sender", SOURCE, "guarded", &[]);
    for (to, incarnation, code) in [
        (
            SUCCESSOR,
            "replaced-incarnation",
            "session-incarnation-conflict",
        ),
        ("success", SUCCESSOR_INCARNATION, "session-not-found"),
        (
            SOURCE,
            handoff.incarnation.as_str(),
            "message-transfer-destination-invalid",
        ),
    ] {
        let args = handoff.transfer_args(SOURCE, &handoff.incarnation, to, incarnation);
        assert_refused(&handoff, &args, &[], code);
    }
    let args = handoff.transfer_args(
        SOURCE,
        &handoff.incarnation,
        SUCCESSOR,
        SUCCESSOR_INCARNATION,
    );
    for (field, value) in [("state", json!("stopped")), ("heartbeat_epoch", json!(1))] {
        let mut original = Value::Null;
        rewrite_registry(&handoff.fixture.state, |registry| {
            original = registry["brokers"][SUCCESSOR].clone();
            registry["brokers"][SUCCESSOR][field] = value;
        });
        if field == "heartbeat_epoch" {
            fs::write(
                handoff
                    .fixture
                    .state
                    .join("sessions/successor/coordination/heartbeat"),
                format!("{SUCCESSOR_INCARNATION}:1\n"),
            )
            .unwrap();
        }
        assert_refused(&handoff, &args, &[], "coordination-unavailable");
        rewrite_registry(&handoff.fixture.state, |registry| {
            registry["brokers"][SUCCESSOR] = original;
        });
    }
}

#[test]
fn transfer_refuses_a_managed_caller() {
    let handoff = Handoff::new();
    handoff.send("sender", SOURCE, "private", &[]);
    let args = handoff.transfer_args(
        SOURCE,
        &handoff.incarnation,
        SUCCESSOR,
        SUCCESSOR_INCARNATION,
    );
    // A valid capability does not grant another session's mail.
    let capability = capability(&handoff.fixture.state, SUCCESSOR);
    assert_refused(
        &handoff,
        &args,
        &[
            ("AGENT_SESSION_ID", SUCCESSOR),
            ("AGENT_SESSION_CAPABILITY_FILE", &capability),
        ],
        "message-transfer-forbidden",
    );
}

#[test]
fn transfer_of_more_than_ten_messages_is_not_rate_limited() {
    let handoff = Handoff::new();
    for index in 0..12 {
        if index == 10 {
            // Ordinary send admits ten per second from one sender.
            thread::sleep(Duration::from_millis(1_100));
        }
        handoff.send("sender", SOURCE, &format!("bulk-{index}"), &[]);
    }
    let result = handoff.applied();
    assert_eq!(result["complete"], true, "{result}");
    assert_eq!(handoff.held_by(SUCCESSOR).len(), 12);

    // The successor reads the batch in the order the source held it.
    let capability = capability(&handoff.fixture.state, SUCCESSOR);
    let inbox = handoff.cli(
        &[
            "message",
            "inbox",
            "--session",
            SUCCESSOR,
            "--capability-file",
            &capability,
            "--format",
            "json",
        ],
        &[],
    );
    assert_eq!(inbox.code, 0, "{}", inbox.stdout_text());
    let inbox = inbox.stdout_json();
    let listed: Vec<_> = inbox["data"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["message_id"].clone())
        .collect();
    let moved: Vec<_> = result["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["destination_message_id"].clone())
        .collect();
    assert_eq!(listed, moved);
}

fn row_for<'a>(result: &'a Value, source_id: &str) -> &'a Value {
    result["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["source_message_id"] == source_id)
        .unwrap()
}

#[test]
fn transfer_settles_mail_already_forwarded_to_the_successor() {
    let handoff = Handoff::new();
    let direct = handoff.send("sender", SOURCE, "direct", &[]);
    let relayed = handoff.send("sender", SOURCE, "relayed", &[]);
    let direct_copy = handoff.forward(SOURCE, &direct, SUCCESSOR);
    let at_relay = handoff.forward(SOURCE, &relayed, "relay");
    let relayed_copy = handoff.forward("relay", &at_relay, SUCCESSOR);
    handoff.retire_source_broker();
    let held = handoff.held_by(SUCCESSOR);

    let before = handoff.registry_bytes();
    let preview = handoff.transfer(&[]).stdout_json()["data"].clone();
    assert_eq!(handoff.registry_bytes(), before);
    let result = handoff.applied();
    for (source_id, copy_id) in [(&direct, &direct_copy), (&relayed, &relayed_copy)] {
        for (row, state) in [
            (row_for(&preview, source_id), "eligible"),
            (row_for(&result, source_id), "delivered"),
        ] {
            assert_eq!(row["state"], state, "{row}");
            assert_eq!(row["reason"], "already-forwarded");
            assert_eq!(row["destination_message_id"], copy_id.as_str());
        }
        assert_eq!(handoff.message(source_id)["state"], "transferred");
    }
    assert_eq!(result["complete"], true, "{result}");
    assert_eq!(handoff.held_by(SUCCESSOR), held, "nothing was copied again");
    assert_eq!(handoff.applied()["messages"], result["messages"]);
    let deleted = handoff.guarded_delete();
    assert_eq!(deleted.code, 0, "{}", deleted.stdout_text());
}

#[test]
fn transfer_copies_again_when_the_earlier_copy_does_not_reach_the_successor() {
    let handoff = Handoff::new();
    let unseen = handoff.send("sender", SOURCE, "unseen", &[]);
    let handled = handoff.send("sender", SOURCE, "handled", &[]);
    let altered = handoff.send("sender", SOURCE, "altered", &[]);
    let unseen_copy = handoff.forward(SOURCE, &unseen, SUCCESSOR);
    let handled_copy = handoff.forward(SOURCE, &handled, SUCCESSOR);
    let altered_copy = handoff.forward(SOURCE, &altered, SUCCESSOR);
    rewrite_registry(&handoff.fixture.state, |registry| {
        for row in registry["messages"].as_array_mut().unwrap() {
            let id = row["message_id"].as_str().unwrap().to_owned();
            if id == unseen_copy || id == handled_copy {
                row["recipient_incarnation"] = json!("earlier-incarnation");
            }
            if id == handled_copy {
                row["state"] = json!("acknowledged");
            }
            if id == altered_copy {
                row["body"] = json!("different content");
            }
        }
    });

    let result = handoff.applied();
    assert_eq!(result["complete"], true, "{result}");
    for (source_id, copy_id) in [(&unseen, &unseen_copy), (&altered, &altered_copy)] {
        let row = row_for(&result, source_id);
        assert_eq!(row["reason"], Value::Null, "{row}");
        assert_ne!(row["destination_message_id"], copy_id.as_str());
    }
    let settled = row_for(&result, &handled);
    assert_eq!(settled["reason"], "already-forwarded");
    assert_eq!(settled["destination_message_id"], handled_copy.as_str());
}

#[test]
fn transfer_reports_partial_capacity_failure() {
    let handoff = Handoff::new();
    handoff.send("sender", SOURCE, "fits", &[]);
    handoff.send("sender", SOURCE, "does-not-fit", &[]);
    let filler = handoff.send("sender", SUCCESSOR, "filler", &[]);
    // Leave the successor exactly one free message slot (limit 256).
    rewrite_registry(&handoff.fixture.state, |registry| {
        let messages = registry["messages"].as_array_mut().unwrap();
        let template = messages
            .iter()
            .find(|row| row["message_id"] == filler.as_str())
            .unwrap()
            .clone();
        for _ in 0..254 {
            let mut row = template.clone();
            row["message_id"] = json!(uuid::Uuid::new_v4().to_string());
            row["created_at_epoch_millis"] = json!(1);
            messages.push(row);
        }
    });

    let result = handoff.applied();
    assert_eq!(result["complete"], false);
    assert_eq!(result["remaining_unread"], 1);
    let rows = result["messages"].as_array().unwrap();
    let delivered: Vec<_> = rows.iter().filter(|r| r["state"] == "delivered").collect();
    let rejected: Vec<_> = rows.iter().filter(|r| r["state"] == "rejected").collect();
    assert_eq!((delivered.len(), rejected.len()), (1, 1), "{result}");
    assert_eq!(rejected[0]["reason"], "quota-exceeded");
    assert_eq!(rejected[0]["receipt"], Value::Null);
    let kept = handoff.message(rejected[0]["source_message_id"].as_str().unwrap());
    assert_eq!(kept["state"], "unread");
    assert_eq!(kept["revision"], 1);
    let refused = handoff.guarded_delete();
    assert_eq!(
        refused.stdout_json()["error"]["code"],
        "session-mailbox-not-empty"
    );

    rewrite_registry(&handoff.fixture.state, |registry| {
        let messages = registry["messages"].as_array_mut().unwrap();
        messages.retain(|row| row["message_id"] != filler.as_str());
    });
    let before = handoff.held_by(SUCCESSOR).len();
    let retried = handoff.applied();
    assert_eq!(retried["complete"], true, "{retried}");
    assert_eq!(handoff.held_by(SUCCESSOR).len(), before + 1);
}

#[test]
fn late_arrival_blocks_guarded_delete_after_transfer() {
    let handoff = Handoff::new();
    handoff.send("sender", SOURCE, "early", &[]);
    assert_eq!(handoff.applied()["complete"], true);
    // The source broker is not retired yet, so real admission still accepts it.
    let late = handoff.send("sender", SOURCE, "late", &[]);
    let refused = handoff.guarded_delete();
    assert_eq!(
        refused.stdout_json()["error"]["code"],
        "session-mailbox-not-empty",
        "{}",
        refused.stdout_text()
    );
    assert!(handoff.fixture.session.exists());

    let second = handoff.applied();
    assert_eq!(second["complete"], true);
    assert_eq!(handoff.held_by(SUCCESSOR).len(), 2);
    assert_eq!(handoff.message(&late)["state"], "transferred");
    let deleted = handoff.guarded_delete();
    assert_eq!(deleted.code, 0, "{}", deleted.stdout_text());
}

#[test]
fn transfer_and_guarded_delete_serialize() {
    let handoff = Handoff::new();
    handoff.send("sender", SOURCE, "racing", &[]);
    handoff.retire_source_broker();
    fs::write(&handoff.fixture.name_status, "stopped-wait").unwrap();
    let spawn = |args: &[&str]| {
        let mut command = Command::new(nils_test_support::bin::resolve("agent-session"));
        nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
        command
            .args(["--state-dir", handoff.fixture.state.to_str().unwrap()])
            .args(args)
            .env("HOME", handoff.fixture._tmp.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    // Deleting without the unread guard removes the source, so a transfer that
    // waited behind it must not copy anything.
    let deleting = spawn(&[
        "delete",
        SOURCE,
        "--if-stopped",
        "--expected-incarnation",
        &handoff.incarnation,
        "--tmux-bin",
        handoff.fixture.tmux.to_str().unwrap(),
        "--format",
        "json",
    ]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !handoff.fixture.status_entered.exists() {
        assert!(Instant::now() < deadline, "delete did not reach the probe");
        thread::sleep(Duration::from_millis(5));
    }
    let mut args = handoff.transfer_args(
        SOURCE,
        &handoff.incarnation,
        SUCCESSOR,
        SUCCESSOR_INCARNATION,
    );
    args.push("--apply");
    let mut transferring = spawn(&args);
    thread::sleep(Duration::from_millis(200));
    assert!(
        transferring.try_wait().unwrap().is_none(),
        "transfer escaped the source record lock"
    );
    fs::write(&handoff.fixture.status_release, "release").unwrap();
    assert!(deleting.wait_with_output().unwrap().status.success());
    let transferred = transferring.wait_with_output().unwrap();
    assert!(!transferred.status.success());
    let response: Value = serde_json::from_slice(&transferred.stdout).unwrap();
    assert_eq!(response["error"]["code"], "session-not-found");
    assert!(handoff.held_by(SUCCESSOR).is_empty());
}

#[test]
fn successor_authored_mail_is_blocked_not_dropped() {
    let handoff = Handoff::new();
    let own = handoff.send(SUCCESSOR, SOURCE, "from-successor", &[]);
    handoff.retire_source_broker();
    let result = handoff.applied();
    assert_eq!(result["complete"], false);
    assert_eq!(result["messages"][0]["state"], "blocked");
    assert_eq!(result["messages"][0]["reason"], "message-forward-loop");
    assert_eq!(handoff.message(&own)["state"], "unread");
    assert!(handoff.held_by(SUCCESSOR).is_empty());
}

#[test]
fn live_forward_from_stopped_source_stays_refused() {
    let handoff = Handoff::new();
    let message = handoff.send("sender", SOURCE, "stranded", &[]);
    let capability = capability(&handoff.fixture.state, SOURCE);
    let token = fs::read(&capability).unwrap();
    handoff.retire_source_broker();
    // A retained copy of the revoked capability must stay useless.
    let copied = handoff.fixture._tmp.path().join("copied-capability");
    fs::write(&copied, token).unwrap();
    fs::set_permissions(&copied, fs::Permissions::from_mode(0o600)).unwrap();
    let before = handoff.registry_bytes();
    let output = handoff.cli(
        &[
            "message",
            "forward",
            "--session",
            SOURCE,
            "--message",
            &message,
            "--if-revision",
            "1",
            "--to",
            SUCCESSOR,
            "--capability-file",
            copied.to_str().unwrap(),
            "--idempotency-key",
            "stranded-forward",
            "--format",
            "json",
        ],
        &[],
    );
    assert_eq!(output.code, 65, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["error"]["code"],
        "coordination-unauthorized"
    );
    assert_eq!(handoff.registry_bytes(), before);
}

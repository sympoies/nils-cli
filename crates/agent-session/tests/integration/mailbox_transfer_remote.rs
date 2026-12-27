//! Cross-machine half of the stopped-source transfer. Two real daemons with
//! separate state roots talk through an in-process relay; every session is
//! synthetic and disposable.
use super::*;
use crate::coordination::digest;
use pretty_assertions::{assert_eq, assert_ne};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
};

const SOURCE_MACHINE: &str = "alpha";
const TARGET_MACHINE: &str = "beta";
const RELAY_TOKEN: &str = "fixture-relay-token-0123456789abcdef";
const INGRESS_TOKEN: &str = "fixture-ingress-token-0123456789abcdef";
const OPERATOR_TOKEN: &str = "fixture-operator-token-0123456789abcdef";
const DELIVERY_DEADLINE: Duration = Duration::from_secs(90);

/// What the relay does with the next envelopes.
#[derive(Clone, Copy)]
enum Mode {
    Forward,
    /// The destination persists, then the source gets no response.
    LoseReceipt,
    Refuse(&'static str),
}

struct RelayState {
    mode: Mode,
    destination: Option<String>,
    seen: Vec<Value>,
}

struct Relay {
    url: String,
    state: Arc<Mutex<RelayState>>,
}

impl Relay {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(RelayState {
            mode: Mode::Forward,
            destination: None,
            seen: Vec::new(),
        }));
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                serve_relay(stream, &shared);
            }
        });
        Self { url, state }
    }

    fn set(&self, mode: Mode) {
        self.state.lock().unwrap().mode = mode;
    }

    fn seen(&self) -> Vec<Value> {
        self.state.lock().unwrap().seen.clone()
    }
}

fn serve_relay(mut stream: TcpStream, state: &Mutex<RelayState>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request = String::new();
    if reader.read_line(&mut request).is_err() {
        return;
    }
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    if !request.starts_with("POST /api/coordination/relay/v1 ") {
        reply(&mut stream, 404, "{}");
        return;
    }
    let (mode, destination) = {
        let mut state = state.lock().unwrap();
        state.seen.push(serde_json::from_slice(&body).unwrap());
        (state.mode, state.destination.clone())
    };
    if let Mode::Refuse(code) = mode {
        reply(
            &mut stream,
            409,
            &json!({"error": {"code": code}}).to_string(),
        );
        return;
    }
    let Some(destination) = destination else {
        return;
    };
    let (status, text) = post_receive(&destination, &body);
    if matches!(mode, Mode::Forward) {
        reply(&mut stream, status, &text);
    }
}

fn reply(stream: &mut TcpStream, status: u16, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status} fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn post_receive(destination: &str, body: &[u8]) -> (u16, String) {
    let response = reqwest::blocking::Client::new()
        .post(format!("{destination}/coordination/messages/receive/v1"))
        .bearer_auth(OPERATOR_TOKEN)
        .header("X-Agent-Session-Relay-Token", INGRESS_TOKEN)
        .header("Content-Type", "application/json")
        .body(body.to_vec())
        .send()
        .unwrap();
    (response.status().as_u16(), response.text().unwrap())
}

struct Daemon {
    state: PathBuf,
    machine: &'static str,
    tmux: PathBuf,
    relay: String,
    child: Option<Pane>,
}

impl Handoff {
    /// Keep the still-registered source broker fresh enough to receive mail.
    fn beat_source(&self) {
        beat(&self.fixture.session, &self.incarnation);
    }

    /// What a verified resume that stops again leaves behind: a new
    /// incarnation, which now holds the unread mail under the same message id.
    fn resume_and_stop_again(&mut self) {
        let resumed = uuid::Uuid::new_v4().to_string();
        let path = self.fixture.session.join("session.json");
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["runtime"]["launch_id"] = json!(resumed);
        record["delete_tmux_identity"]["launch_id"] = json!(resumed);
        fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
        rewrite_registry(&self.fixture.state, |registry| {
            for message in registry["messages"].as_array_mut().unwrap() {
                if message["recipient_session_id"] == SOURCE && message["state"] == "unread" {
                    message["recipient_incarnation"] = json!(resumed);
                }
            }
        });
        self.incarnation = resumed;
    }

    /// The first row of a transfer to a successor that holds nothing yet.
    fn another_successor(&self, extra: &[&str]) -> Value {
        let mut args = self
            .transfer_args(
                SOURCE,
                &self.incarnation,
                "other-successor",
                "other-incarnation",
            )
            .to_vec();
        args.extend_from_slice(&["--to-machine", TARGET_MACHINE]);
        args.extend_from_slice(extra);
        let output = self.cli(&args, &[]);
        assert_eq!(output.code, 0, "{}", output.stdout_text());
        output.stdout_json()["data"]["messages"][0].clone()
    }
}

/// Seeded brokers have no running process to keep their heartbeat fresh.
fn beat(session: &std::path::Path, incarnation: &str) {
    fs::write(
        session.join("coordination/heartbeat"),
        format!("{incarnation}:{}\n", epoch_now()),
    )
    .unwrap();
}

fn epoch_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

impl Daemon {
    fn endpoint(&self) -> PathBuf {
        self.state.join("coordination/daemon-endpoint.json")
    }

    fn url(&self) -> String {
        let endpoint: Value = serde_json::from_slice(&fs::read(self.endpoint()).unwrap()).unwrap();
        endpoint["url"].as_str().unwrap().to_owned()
    }

    fn start(&mut self) {
        let _ = fs::remove_file(self.endpoint());
        let mut command = Command::new(nils_test_support::bin::resolve("agent-session"));
        nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
        let mut child = command
            .args([
                "--state-dir",
                self.state.to_str().unwrap(),
                "serve",
                "--bind",
                "127.0.0.1:0",
                "--machine",
                self.machine,
                "--token-stdin",
                "--tmux-bin",
                self.tmux.to_str().unwrap(),
            ])
            .env("HOME", self.state.join("home"))
            .env("AGENT_HOME", self.state.join("agent-home"))
            .env("AGENT_SESSION_RELAY_URL", &self.relay)
            .env("AGENT_SESSION_RELAY_TOKEN", RELAY_TOKEN)
            .env("AGENT_SESSION_RELAY_INGRESS_TOKEN", INGRESS_TOKEN)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(OPERATOR_TOKEN.as_bytes())
            .unwrap();
        self.child = Some(Pane(child));
        wait_until("daemon health", || {
            self.endpoint().exists()
                && reqwest::blocking::get(format!("{}/healthz", self.url()))
                    .is_ok_and(|response| response.status().is_success())
        });
    }

    /// The published endpoint stays behind, as after an abrupt daemon exit.
    fn stop(&mut self) {
        self.child = None;
    }
}

fn wait_until(label: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + DELIVERY_DEADLINE;
    while !ready() {
        assert!(Instant::now() < deadline, "timed out: {label}");
        thread::sleep(Duration::from_millis(50));
    }
}

/// A stopped source on one machine and a live successor on another.
struct Link {
    // Daemons first: fields drop in order, and they write into the temp dirs.
    source: Daemon,
    target: Daemon,
    relay: Relay,
    handoff: Handoff,
    _target_tmp: nils_test_support::tempdir::ScopedTempDir,
}

impl Link {
    fn beat_target(&self) {
        let session = self.target.state.join("sessions").join(SUCCESSOR);
        beat(&session, SUCCESSOR_INCARNATION);
    }

    fn new() -> Self {
        let handoff = Handoff::new();
        let relay = Relay::start();
        let (target_tmp, _) = nils_test_support::short_socket_path("socket");
        let target_state = target_tmp.path().join("state");
        fs::create_dir_all(&target_state).unwrap();
        fs::set_permissions(&target_state, fs::Permissions::from_mode(0o700)).unwrap();
        seed_brokers(
            &target_state,
            &[(
                SUCCESSOR,
                SUCCESSOR_INCARNATION,
                "fixture-successor-capability-material",
            )],
        );
        let mut target = Daemon {
            state: target_state,
            machine: TARGET_MACHINE,
            tmux: PathBuf::from("/bin/false"),
            relay: relay.url.clone(),
            child: None,
        };
        target.start();
        relay.state.lock().unwrap().destination = Some(target.url());
        let mut source = Daemon {
            state: handoff.fixture.state.clone(),
            machine: SOURCE_MACHINE,
            tmux: handoff.fixture.tmux.clone(),
            relay: relay.url.clone(),
            child: None,
        };
        source.start();
        Self {
            handoff,
            relay,
            source,
            target,
            _target_tmp: target_tmp,
        }
    }

    fn transfer(&self, extra: &[&str]) -> nils_test_support::cmd::CmdOutput {
        let mut args = vec!["--to-machine", TARGET_MACHINE];
        args.extend_from_slice(extra);
        self.handoff.transfer(&args)
    }

    fn applied(&self) -> Value {
        let output = self.transfer(&["--apply"]);
        assert_eq!(output.code, 0, "{}", output.stdout_text());
        output.stdout_json()["data"].clone()
    }

    fn row(&self) -> Value {
        let output = self.transfer(&[]);
        assert_eq!(output.code, 0, "{}", output.stdout_text());
        output.stdout_json()["data"]["messages"][0].clone()
    }

    fn wait_for_state(&self, state: &str) -> Value {
        let deadline = Instant::now() + DELIVERY_DEADLINE;
        loop {
            self.beat_target();
            let row = self.row();
            if row["state"] == state {
                return row;
            }
            assert!(
                Instant::now() < deadline,
                "timed out: {state}; row {row}; journal {}",
                self.journal()
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn journal(&self) -> Value {
        let path = self
            .handoff
            .fixture
            .state
            .join("coordination/federation-journal.json");
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null)
    }

    fn delivered_copies(&self) -> Vec<Value> {
        load_coordination_registry(&self.target.state)["messages"]
            .as_array()
            .unwrap()
            .clone()
    }
}

#[test]
fn remote_transfer_keeps_source_unread_until_receipt() {
    let mut link = Link::new();
    let message = link
        .handoff
        .send("sender", SOURCE, "remote", &["--category", "handoff"]);
    link.handoff.retire_source_broker();
    link.source.stop();

    let queued = link.applied();
    assert_eq!(queued["applied"], true);
    assert_eq!(queued["complete"], false);
    assert_eq!(queued["remaining_unread"], 1);
    assert_eq!(queued["destination"]["machine"], TARGET_MACHINE);
    assert_eq!(queued["messages"][0]["state"], "queued");
    assert_eq!(queued["messages"][0]["receipt"], Value::Null);
    let destination_id = queued["messages"][0]["destination_message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!queued.to_string().contains("synthetic body"));
    let refused = link.handoff.guarded_delete();
    assert_eq!(
        refused.stdout_json()["error"]["code"],
        "session-mailbox-not-empty"
    );

    link.source.start();
    wait_until("persisted copy", || link.delivered_copies().len() == 1);
    let original = link.handoff.message(&message);
    let envelope = link.relay.seen()[0].clone();
    assert_eq!(
        envelope["schema_version"],
        "agent-session.remote-transfer.v1"
    );
    assert_eq!(envelope["message_id"], destination_id.as_str());
    assert_eq!(envelope["from"]["machine"], SOURCE_MACHINE);
    assert_eq!(envelope["from"]["session_id"], SOURCE);
    assert_eq!(
        envelope["from"]["session_incarnation"],
        link.handoff.incarnation.as_str()
    );
    assert_eq!(envelope.get("expect_label"), None);
    let hop = &envelope["forwarding"]["hops"][0];
    assert_eq!(hop["forwarder"], envelope["from"]);
    assert_eq!(hop["recipient"], envelope["to"]);
    assert_eq!(hop["source_message_id"], message.as_str());

    // The receipt is journaled but the source is only marked by a rerun.
    link.wait_for_state("delivered");
    assert_eq!(link.handoff.message(&message)["state"], "unread");
    let settled = link.applied();
    assert_eq!(settled["complete"], true);
    let row = &settled["messages"][0];
    assert_eq!(row["state"], "delivered");
    assert_eq!(row["destination_message_id"], destination_id.as_str());
    assert_eq!(row["receipt"]["message_id"], destination_id.as_str());
    assert_eq!(row["receipt"]["recipient"]["machine"], TARGET_MACHINE);
    assert!(row["receipt"]["persisted_at_epoch"].is_i64());
    let source = link.handoff.message(&message);
    assert_eq!(source["state"], "transferred");
    assert_eq!(source["transfer"]["message_id"], destination_id.as_str());

    let copy = link.delivered_copies()[0].clone();
    assert_eq!(copy["message_id"], destination_id.as_str());
    assert_eq!(copy["state"], "unread");
    for field in ["body", "category", "expires_at_epoch"] {
        assert_eq!(copy[field], original[field], "{field}");
    }
    assert_eq!(copy["forwarding"]["original_message_id"], message.as_str());
    assert_eq!(
        copy["forwarding"]["original_created_at_epoch"],
        original["created_at_epoch"]
    );

    assert_eq!(link.applied()["messages"], settled["messages"]);
    assert_eq!(link.delivered_copies().len(), 1);
    let deleted = link.handoff.guarded_delete();
    assert_eq!(deleted.code, 0, "{}", deleted.stdout_text());
}

#[test]
fn remote_transfer_retry_reuses_the_queued_envelope() {
    let mut link = Link::new();
    link.handoff.send("sender", SOURCE, "retry", &[]);
    link.handoff.retire_source_broker();
    link.source.stop();

    let preview = link.row();
    assert_eq!(preview["state"], "eligible");
    assert_eq!(link.journal(), Value::Null, "a preview writes nothing");

    let first = link.applied();
    let second = link.applied();
    assert_eq!(first["messages"], second["messages"]);
    let journal = link.journal();
    assert_eq!(journal["remote_outbox"].as_array().unwrap().len(), 1);
    // Readers that do not guard a stopped source must refuse this journal.
    assert_eq!(
        journal["schema_version"],
        "agent-session.federation-journal.v8"
    );
}

#[test]
fn pending_remote_transfer_blocks_another_destination() {
    let mut link = Link::new();
    let message = link.handoff.send("sender", SOURCE, "pending", &[]);
    link.handoff.retire_source_broker();
    link.source.stop();
    link.applied();

    // The local successor would be a second copy of the same message.
    let local = link.handoff.applied();
    assert_eq!(local["messages"][0]["state"], "blocked");
    assert_eq!(
        local["messages"][0]["reason"],
        "message-transfer-destination-conflict"
    );
    assert_eq!(link.handoff.message(&message)["state"], "unread");
    assert!(link.handoff.held_by(SUCCESSOR).is_empty());

    let elsewhere = link.handoff.transfer_args(
        SOURCE,
        &link.handoff.incarnation,
        "other-successor",
        "other-incarnation",
    );
    let mut elsewhere = elsewhere.to_vec();
    elsewhere.extend_from_slice(&["--to-machine", TARGET_MACHINE, "--apply"]);
    let output = link.handoff.cli(&elsewhere, &[]);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["messages"][0]["reason"],
        "message-transfer-destination-conflict"
    );
    assert_eq!(link.journal()["remote_outbox"].as_array().unwrap().len(), 1);
}

#[test]
fn remote_transfer_rejection_keeps_the_source_and_allows_a_new_attempt() {
    let mut link = Link::new();
    let message = link.handoff.send("sender", SOURCE, "rejected", &[]);
    // The source broker stays "ready", so a failure notice would be admitted
    // as new unread mail that blocks the guarded delete.
    link.relay.set(Mode::Refuse("transfer-source-not-stopped"));
    link.source.stop();
    let first = link.applied();
    link.handoff.beat_source();
    link.source.start();
    let rejected = link.wait_for_state("rejected");
    assert_eq!(rejected["reason"], "transfer-source-not-stopped");
    assert_eq!(rejected["receipt"], Value::Null);
    assert_eq!(link.handoff.message(&message)["state"], "unread");

    link.relay.set(Mode::Forward);
    let again = link.applied();
    assert_eq!(again["messages"][0]["state"], "queued");
    assert_ne!(
        again["messages"][0]["destination_message_id"],
        first["messages"][0]["destination_message_id"]
    );
    link.wait_for_state("delivered");
    assert_eq!(link.applied()["complete"], true);
    assert_eq!(link.handoff.held_by(SOURCE).len(), 1, "no failure notice");
}

#[test]
fn remote_transfer_unknown_replays_the_same_envelope() {
    let mut link = Link::new();
    link.handoff.send("sender", SOURCE, "unknown", &[]);
    link.handoff.retire_source_broker();
    link.source.stop();
    link.relay.set(Mode::LoseReceipt);
    let first = link.applied();
    let destination_id = first["messages"][0]["destination_message_id"].clone();
    link.source.start();
    wait_until("persisted copy", || link.delivered_copies().len() == 1);
    // A later refusal cannot establish that nothing was delivered.
    link.relay.set(Mode::Refuse("session-incarnation-conflict"));
    link.wait_for_state("delivery-unknown");
    assert_eq!(
        link.handoff.guarded_delete().stdout_json()["error"]["code"],
        "session-mailbox-not-empty"
    );

    link.relay.set(Mode::Forward);
    let retried = link.applied();
    assert_eq!(retried["messages"][0]["state"], "queued");
    assert_eq!(
        retried["messages"][0]["destination_message_id"],
        destination_id
    );
    link.wait_for_state("delivered");
    assert_eq!(link.applied()["complete"], true);
    assert_eq!(link.delivered_copies().len(), 1);
}

#[test]
fn resumed_or_handled_source_is_not_delivered() {
    let mut link = Link::new();
    let message = link.handoff.send("sender", SOURCE, "resumed", &[]);
    link.handoff.retire_source_broker();
    link.source.stop();
    link.applied();
    fs::write(&link.handoff.fixture.name_status, "running").unwrap();
    link.source.start();
    wait_until("terminal entry", || {
        link.journal()["retained"]
            .as_array()
            .is_some_and(|retained| !retained.is_empty())
    });
    let journal = link.journal();
    assert_eq!(journal["retained"][0]["state"], "rejected");
    assert_eq!(
        journal["retained"][0]["reason"],
        "transfer-source-not-stopped"
    );
    assert!(link.relay.seen().is_empty(), "nothing reaches the relay");
    assert_eq!(link.handoff.message(&message)["state"], "unread");

    // A message the source no longer holds unread is not sent either.
    fs::write(&link.handoff.fixture.name_status, "stopped").unwrap();
    link.source.stop();
    link.applied();
    rewrite_registry(&link.handoff.fixture.state, |registry| {
        registry["messages"][0]["state"] = json!("read");
    });
    link.source.start();
    wait_until("second terminal entry", || {
        link.journal()["retained"]
            .as_array()
            .is_some_and(|retained| retained.len() == 2)
    });
    assert_eq!(link.journal()["retained"][1]["state"], "rejected");
    assert!(link.relay.seen().is_empty(), "nothing reaches the relay");
}

#[test]
fn copy_delivered_before_a_source_resume_is_not_sent_again() {
    let mut link = Link::new();
    let message = link.handoff.send("sender", SOURCE, "carried", &[]);
    link.handoff.retire_source_broker();
    link.source.stop();
    let first = link.applied();
    link.source.start();
    link.wait_for_state("delivered");

    // Resumed before the rerun that settles: the source still holds it unread.
    link.handoff.resume_and_stop_again();
    for extra in [&[][..], &["--apply"][..]] {
        let other = link.handoff.another_successor(extra);
        assert_eq!(other["reason"], "message-transfer-destination-conflict");
    }

    let settled = link.applied();
    assert_eq!(settled["complete"], true, "{settled}");
    assert_eq!(settled["messages"][0]["state"], "delivered");
    assert_eq!(
        settled["messages"][0]["destination_message_id"],
        first["messages"][0]["destination_message_id"]
    );
    assert_eq!(link.handoff.message(&message)["state"], "transferred");
    assert_eq!(link.delivered_copies().len(), 1);
}

#[test]
fn unconfirmed_copy_from_before_a_source_resume_is_not_replayed() {
    let mut link = Link::new();
    let message = link.handoff.send("sender", SOURCE, "stale", &[]);
    link.handoff.retire_source_broker();
    link.source.stop();
    link.relay.set(Mode::LoseReceipt);
    let first = link.applied();
    link.source.start();
    wait_until("one unanswered attempt", || {
        link.delivered_copies().len() == 1
            && link.journal()["remote_outbox"][0]["attempts"]
                .as_u64()
                .is_some_and(|attempts| attempts > 0)
    });
    link.source.stop();
    link.handoff.resume_and_stop_again();
    link.relay.set(Mode::Forward);
    link.source.start();
    wait_until("unconfirmed entry", || {
        link.journal()["retained"][0]["state"] == "delivery-unknown"
    });
    let posts = link.relay.seen().len();

    let row = link.applied()["messages"][0].clone();
    assert_eq!(row["state"], "delivery-unknown", "{row}");
    assert_eq!(
        row["destination_message_id"],
        first["messages"][0]["destination_message_id"]
    );
    assert_eq!(
        link.handoff.another_successor(&["--apply"])["reason"],
        "message-transfer-destination-conflict"
    );
    assert_eq!(link.journal()["remote_outbox"], json!([]));
    assert_eq!(link.relay.seen().len(), posts);
    assert_eq!(link.delivered_copies().len(), 1);
    assert_eq!(link.handoff.message(&message)["state"], "unread");

    // It ends with the message: expired mail is not moved and blocks nothing.
    rewrite_registry(&link.handoff.fixture.state, |registry| {
        registry["messages"][0]["expires_at_epoch"] = json!(epoch_now() - 1);
    });
    let ended = link.applied();
    assert_eq!(ended["messages"], json!([]));
    assert_eq!(ended["complete"], true);
    let deleted = link.handoff.guarded_delete();
    assert_eq!(deleted.code, 0, "{}", deleted.stdout_text());
}

#[test]
fn transfer_held_back_before_any_post_stays_rejected() {
    let mut link = Link::new();
    link.handoff.send("sender", SOURCE, "unsent", &[]);
    link.handoff.retire_source_broker();
    link.source.stop();
    link.applied();
    fs::write(&link.handoff.fixture.name_status, "unknown").unwrap();
    link.source.start();
    wait_until("unprovable check", || {
        link.journal()["remote_outbox"][0]["reason"] == "coordination-unavailable"
    });
    fs::write(&link.handoff.fixture.name_status, "running").unwrap();
    wait_until("terminal entry", || {
        link.journal()["retained"]
            .as_array()
            .is_some_and(|retained| !retained.is_empty())
    });
    let entry = link.journal()["retained"][0].clone();
    assert_eq!(entry["state"], "rejected", "{entry}");
    assert_eq!(entry["attempts"].as_u64().unwrap_or(0), 0, "{entry}");
    assert!(link.relay.seen().is_empty(), "nothing reaches the relay");

    // Nothing was sent, so a new attempt is free to start.
    fs::write(&link.handoff.fixture.name_status, "stopped").unwrap();
    link.source.stop();
    assert_eq!(link.applied()["messages"][0]["state"], "queued");
}

#[test]
fn idle_outbox_observes_a_cli_enqueue() {
    let link = Link::new();
    link.handoff.send("sender", SOURCE, "idle", &[]);
    link.handoff.retire_source_broker();
    // The running daemon has drained an empty outbox and receives no notify.
    thread::sleep(Duration::from_secs(2));
    link.applied();
    wait_until("persisted copy", || {
        link.beat_target();
        link.delivered_copies().len() == 1
    });
}

#[test]
fn remote_transfer_needs_a_local_daemon_endpoint() {
    let mut link = Link::new();
    link.handoff.send("sender", SOURCE, "offline", &[]);
    link.handoff.retire_source_broker();
    link.source.stop();
    fs::remove_file(link.source.endpoint()).unwrap();

    let args = [
        link.handoff.transfer_args(
            SOURCE,
            &link.handoff.incarnation,
            SUCCESSOR,
            SUCCESSOR_INCARNATION,
        ),
        vec!["--to-machine", TARGET_MACHINE],
    ]
    .concat();
    assert_refused(&link.handoff, &args, &[], "remote-messaging-unavailable");
    assert_eq!(link.journal(), Value::Null);
}

#[test]
fn destination_refuses_a_transfer_envelope_without_provenance() {
    let link = Link::new();
    let now = epoch_now();
    let envelope = json!({
        "schema_version": "agent-session.remote-transfer.v1",
        "message_id": uuid::Uuid::new_v4().to_string(),
        "from": {"machine": SOURCE_MACHINE, "session_id": SOURCE, "session_incarnation": "stopped"},
        "to": {"machine": TARGET_MACHINE, "session_id": SUCCESSOR, "session_incarnation": SUCCESSOR_INCARNATION},
        "body": "synthetic body",
        "body_sha256": digest("synthetic body"),
        "created_at_epoch": now,
        "expires_at_epoch": now + 600,
        "reply_to": null,
        "reply_depth": 0,
    });
    let (status, text) = post_receive(&link.target.url(), envelope.to_string().as_bytes());
    assert_ne!(status, 200, "{text}");
    assert!(text.contains("remote-message-invalid"), "{text}");
    assert!(link.delivered_copies().is_empty());
}

//! Two-daemon federation: a label expectation is compared by the destination daemon.
use super::tests::fixture;
use super::*;
use crate::metadata::send_labels::{Label, set};
use pretty_assertions::assert_eq;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::Instant;

const TOKEN: &str = "fixture-private-session-capability-0000000000001";
const SENDER: &str = "recipient";
const SESSION_A: &str = "recipient";
const SESSION_B: &str = "recipient-b";
const KEY: &str = "assignment";

fn peer(session: &str, incarnation: &str) -> Value {
    json!({"machine":"destination","session_id":session,"session_incarnation":incarnation,"messaging_supported":true})
}

/// Add a second destination session with its own broker, capability and heartbeat.
fn add_session(context: &CliContext, id: &str) {
    use std::os::unix::fs::PermissionsExt;
    let incarnation = format!("{id}-incarnation");
    let directory = context
        .state_dir
        .join("sessions")
        .join(id)
        .join("coordination");
    std::fs::create_dir_all(&directory).expect("session directories");
    for path in [
        context.state_dir.join("sessions").join(id),
        directory.clone(),
    ] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).expect("private");
    }
    let record = json!({"schema_version":"agent-session.session.v1","id":id,"agent":"codex","mode":"interactive","title":null,"title_revision":0,"cwd":context.state_dir,"tmux_session":"fixture","prompt_file":null,"log_file":null,"created_at":"2030-01-01T00:00:00Z","updated_at":"2030-01-01T00:00:00Z","coordination_mode":"advisory","runtime":{"kind":"tmux","tmux_session":"fixture","generation":1,"started_at":"2030-01-01T00:00:00Z","launch_id":incarnation}});
    write_atomic(
        &context
            .state_dir
            .join("sessions")
            .join(id)
            .join("session.json"),
        &serde_json::to_vec(&record).expect("record"),
        SECRET_FILE_MODE,
    )
    .expect("record");
    write_atomic(
        &super::super::capability_path(context, id, &incarnation),
        TOKEN.as_bytes(),
        SECRET_FILE_MODE,
    )
    .expect("capability");
    write_atomic(
        &super::super::heartbeat_path(&context.state_dir, id),
        format!("{incarnation}:{}\n", now_epoch()).as_bytes(),
        SECRET_FILE_MODE,
    )
    .expect("heartbeat");
    let mut locked = lock_registry(context).expect("registry");
    locked.registry.brokers.insert(
        id.into(),
        super::super::BrokerRecord {
            session_id: id.into(),
            incarnation,
            coordination_mode: crate::cli::CoordinationMode::Advisory,
            capability_digest: digest_bytes(TOKEN.as_bytes()),
            generation: 1,
            state: "ready".into(),
            heartbeat_at: timestamp(now_epoch()),
            heartbeat_epoch: now_epoch(),
            runtime_identity: None,
            runtime_identity_digest: String::new(),
            lost_since_epoch: None,
            binary_version: None,
            resume_evidence: None,
        },
    );
    locked.save().expect("broker");
}

/// Relay edge in front of the destination daemon. `legacy` mimics a receiver
/// that predates label preconditions: it refuses any envelope it cannot parse.
struct Edge {
    config: Config,
    stop: Arc<AtomicBool>,
    server: Option<JoinHandle<()>>,
}

impl Edge {
    fn new(destination: CliContext, legacy: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback");
        listener.set_nonblocking(true).expect("nonblocking");
        let mut config = tests::config();
        config.machine = "source".into();
        config.url = format!("http://{}", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !flag.load(Ordering::SeqCst) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((stream, _)) => handle(stream, &destination, legacy),
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Self {
            config,
            stop,
            server: Some(server),
        }
    }
}

impl Drop for Edge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

fn handle(mut stream: TcpStream, destination: &CliContext, legacy: bool) {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut request = Vec::new();
    let (end, length) = loop {
        if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            let length = std::str::from_utf8(&request[..end])
                .unwrap()
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, value)| value.trim().parse().unwrap());
            if request.len() >= end + 4 + length {
                break (end, length);
            }
        }
        let mut bytes = [0; 4096];
        let count = stream.read(&mut bytes).unwrap();
        assert!(count > 0);
        request.extend_from_slice(&bytes[..count]);
    };
    let line = std::str::from_utf8(&request[..end])
        .unwrap()
        .lines()
        .next()
        .unwrap();
    let (status, body) = if line.starts_with("GET /api/coordination/peers/v1") {
        (
            200,
            json!({"schema_version":"agent-session.remote-peers.v1","peers":[
                peer(SESSION_A, "recipient-incarnation"),
                peer(SESSION_B, "recipient-b-incarnation"),
            ]}),
        )
    } else {
        let raw: Value = serde_json::from_slice(&request[end + 4..end + 4 + length]).unwrap();
        let strict = legacy
            && (!["agent-session.remote-message.v1", ENVELOPE_V2]
                .contains(&raw["schema_version"].as_str().unwrap_or_default())
                || raw.get("expect_label").is_some());
        if strict {
            (
                400,
                json!({"error":{"code":"remote-message-invalid","message":"rejected"}}),
            )
        } else {
            let envelope: Envelope<Origin> = serde_json::from_value(raw).unwrap();
            match receive(destination, "destination", envelope) {
                Ok(receipt) => (200, receipt),
                Err(error) => (
                    409,
                    json!({"error":{"code":error.code(),"message":"refused"}}),
                ),
            }
        }
    };
    let body = body.to_string();
    let _ = write!(
        stream,
        "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn guarded(session: &str, key: &str, generation: &str) -> Submit {
    // A JSON request exercises the same wire shape the local daemon route accepts.
    let parsed = serde_json::from_value::<Submit>(json!({
        "to_machine":"destination","to_session":session,"body":format!("work for {generation}"),
        "idempotency_key":key,"reply_to":null,"expires_in":null,"reply_revision":null,
        "expect_label":{"key":KEY,"value":generation},
    }));
    assert!(
        parsed.is_ok(),
        "daemon route must accept a guarded submit: {parsed:?}"
    );
    parsed.unwrap()
}

fn set_label(context: &CliContext, session: &str, value: &str) {
    set(
        context,
        session,
        &Label::parse(&format!("{KEY}={value}")).unwrap(),
    )
    .expect("label");
}

fn delivery_state(source: &CliContext, id: &str) -> Value {
    delivery(source, SENDER, TOKEN, id).expect("delivery lookup")
}

fn inbox_count(destination: &CliContext, session: &str) -> usize {
    lock_registry(destination)
        .expect("registry")
        .registry
        .messages
        .iter()
        .filter(|message| message.recipient_session_id == session)
        .count()
}

fn queued(source: &CliContext) -> usize {
    read_journal(source)
        .expect("journal")
        .remote_outbox
        .iter()
        .filter(|item| item.state == "queued")
        .count()
}

#[test]
fn stale_generation_is_refused_by_the_destination_and_never_delivered_later() {
    let (_source_dir, source) = fixture();
    let (_destination_dir, destination) = fixture();
    add_session(&destination, SESSION_B);
    let edge = Edge::new(destination.clone(), false);
    // Generation 1 is on A. The sender validates it, then pauses before its daemon relays.
    set_label(&destination, SESSION_A, "gen-1");
    let stale = submit(
        &source,
        &edge.config,
        SENDER,
        TOKEN,
        guarded(SESSION_A, "stale-key-0001", "gen-1"),
    )
    .expect("queued");
    // The role moves A -> B before the sender resumes.
    set_label(&destination, SESSION_A, "moved");
    set_label(&destination, SESSION_B, "gen-2");
    drain(&source, &edge.config).expect("drain");
    let outcome = delivery_state(&source, stale["message_id"].as_str().unwrap());
    assert_eq!(outcome["state"], "rejected");
    assert_eq!(outcome["reason"], "send-label-mismatch");
    assert_eq!(queued(&source), 0);
    assert_eq!(inbox_count(&destination, SESSION_A), 0);
    assert_eq!(inbox_count(&destination, SESSION_B), 0);
    // The same key replays the refusal and never creates a second envelope.
    let replay = submit(
        &source,
        &edge.config,
        SENDER,
        TOKEN,
        guarded(SESSION_A, "stale-key-0001", "gen-1"),
    )
    .expect("replay");
    assert_eq!(replay["message_id"], stale["message_id"]);
    drain(&source, &edge.config).expect("drain replay");
    assert_eq!(inbox_count(&destination, SESSION_A), 0);

    // B -> A returns the role under a fresh generation: delivered exactly once.
    set_label(&destination, SESSION_B, "moved");
    set_label(&destination, SESSION_A, "gen-3");
    let back = submit(
        &source,
        &edge.config,
        SENDER,
        TOKEN,
        guarded(SESSION_A, "back-key-0001", "gen-3"),
    )
    .expect("queued");
    drain(&source, &edge.config).expect("drain");
    assert_eq!(
        delivery_state(&source, back["message_id"].as_str().unwrap())["state"],
        "delivered"
    );
    let again = submit(
        &source,
        &edge.config,
        SENDER,
        TOKEN,
        guarded(SESSION_A, "back-key-0001", "gen-3"),
    )
    .expect("replay");
    assert_eq!(again["message_id"], back["message_id"]);
    drain(&source, &edge.config).expect("drain replay");
    assert_eq!(inbox_count(&destination, SESSION_A), 1);

    // A fresh generation on B delivers once to B and leaves A untouched.
    set_label(&destination, SESSION_A, "moved");
    set_label(&destination, SESSION_B, "gen-4");
    let fresh = submit(
        &source,
        &edge.config,
        SENDER,
        TOKEN,
        guarded(SESSION_B, "fresh-key-0001", "gen-4"),
    )
    .expect("queued");
    drain(&source, &edge.config).expect("drain");
    assert_eq!(
        delivery_state(&source, fresh["message_id"].as_str().unwrap())["state"],
        "delivered"
    );
    assert_eq!(inbox_count(&destination, SESSION_A), 1);
    assert_eq!(inbox_count(&destination, SESSION_B), 1);
}

#[test]
fn receiver_without_label_support_refuses_and_leaves_no_row() {
    let (_source_dir, source) = fixture();
    let (_destination_dir, destination) = fixture();
    add_session(&destination, SESSION_B);
    let edge = Edge::new(destination.clone(), true);
    set_label(&destination, SESSION_A, "gen-1");
    let sent = submit(
        &source,
        &edge.config,
        SENDER,
        TOKEN,
        guarded(SESSION_A, "legacy-key-0001", "gen-1"),
    )
    .expect("queued");
    drain(&source, &edge.config).expect("drain");
    let outcome = delivery_state(&source, sent["message_id"].as_str().unwrap());
    assert_eq!(outcome["state"], "rejected");
    assert_eq!(outcome["reason"], "remote-message-invalid");
    assert_eq!(queued(&source), 0);
    assert_eq!(inbox_count(&destination, SESSION_A), 0);
}

#[test]
fn ingress_rejects_a_label_outside_the_labeled_schema_and_persists_nothing() {
    let (_destination_dir, destination) = fixture();
    set_label(&destination, SESSION_A, "gen-1");
    let mut message = tests::envelope();
    message.expect_label =
        Some(serde_json::from_value(json!({"key":KEY,"value":"gen-1"})).expect("expectation"));
    // A v1 or v2 envelope cannot carry the field: no silent downgrade to unconditional delivery.
    for version in [ENVELOPE_VERSION, ENVELOPE_V2] {
        message.schema_version = version.into();
        assert_eq!(
            receive(&destination, "destination", message.clone())
                .unwrap_err()
                .code(),
            "remote-message-invalid"
        );
    }
    assert_eq!(inbox_count(&destination, SESSION_A), 0);
    message.schema_version = ENVELOPE_V3.into();
    receive(&destination, "destination", message).expect("labeled envelope is accepted");
    assert_eq!(inbox_count(&destination, SESSION_A), 1);
}

#[test]
fn mismatch_after_an_unconfirmed_attempt_is_still_a_definitive_refusal() {
    let (_source_dir, source) = fixture();
    let (_destination_dir, destination) = fixture();
    set_label(&destination, SESSION_A, "gen-1");
    let edge = Edge::new(destination.clone(), false);
    // The first attempt cannot reach the edge, so the entry stays queued with one attempt.
    let mut unreachable = edge.config.clone();
    unreachable.url = "http://127.0.0.1:1".into();
    let sent = submit(
        &source,
        &edge.config,
        SENDER,
        TOKEN,
        guarded(SESSION_A, "retry-key-0001", "gen-1"),
    )
    .expect("queued");
    drain(&source, &unreachable).expect("drain");
    let id = sent["message_id"].as_str().unwrap();
    assert_eq!(delivery_state(&source, id)["state"], "queued");
    set_label(&destination, SESSION_A, "moved");
    let mut locked = lock_journal(&source).expect("journal");
    locked.registry.remote_outbox[0].next_attempt_epoch = now_epoch();
    locked.save().expect("retry due");
    drop(locked);
    drain(&source, &edge.config).expect("drain");
    let outcome = delivery_state(&source, id);
    assert_eq!(outcome["state"], "rejected");
    assert_eq!(outcome["reason"], "send-label-mismatch");
    assert_eq!(inbox_count(&destination, SESSION_A), 0);
}

#[test]
fn reusing_a_key_with_a_different_label_conflicts() {
    let (_source_dir, source) = fixture();
    let (_destination_dir, destination) = fixture();
    let edge = Edge::new(destination, false);
    submit(
        &source,
        &edge.config,
        SENDER,
        TOKEN,
        guarded(SESSION_A, "key-0000000001", "gen-1"),
    )
    .expect("queued");
    assert_eq!(
        submit(
            &source,
            &edge.config,
            SENDER,
            TOKEN,
            guarded(SESSION_A, "key-0000000001", "gen-2")
        )
        .unwrap_err()
        .code(),
        "idempotency-key-conflict"
    );
}

#[test]
fn cli_send_request_carries_the_expectation_only_when_requested() {
    let args = crate::cli::MessageSendArgs {
        from_session: SENDER.into(),
        to_session: Some(SESSION_A.into()),
        to_machine: Some("destination".into()),
        expect_label: None,
        body_file: "body.txt".into(),
        capability_file: None,
        idempotency_key: "cli-key-0001".into(),
        reply_to: None,
        reply_by: None,
        expires_in: None,
        category: None,
        format: nils_common::cli_contract::OutputFormat::Json,
    };
    let label = Label::parse("assignment=gen-1").unwrap();
    let guarded = cli_requests::send_request(&args, SESSION_A, "body".into(), Some(&label));
    assert_eq!(
        guarded["expect_label"],
        json!({"key":"assignment","value":"gen-1"})
    );
    // The daemon route accepts exactly what the CLI sends.
    assert!(serde_json::from_value::<Submit>(guarded).is_ok());
    let plain = cli_requests::send_request(&args, SESSION_A, "body".into(), None);
    assert!(plain.get("expect_label").is_none());
}

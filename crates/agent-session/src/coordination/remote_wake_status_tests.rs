//! Fixture-only coverage of the sender-side wake status projection. The
//! scripted loopback relay never leaves this process.
use super::*;
use pretty_assertions::assert_eq;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

fn sender() -> Address {
    Address {
        machine: "source-machine".into(),
        session_id: "source-session".into(),
        session_incarnation: "source-incarnation".into(),
    }
}

fn recipient() -> Address {
    Address {
        machine: "destination-machine".into(),
        session_id: "recipient-session".into(),
        session_incarnation: "recipient-incarnation".into(),
    }
}

const CANARY: &str = "private-relay-text-canary";

/// Scripted relay: every request to the wake-status route receives the same
/// status line and raw body. Bounded like the other coordination fixtures.
struct WakeRelay {
    config: Config,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    server: Option<JoinHandle<()>>,
}

impl WakeRelay {
    fn new(status: u16, body: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback fixture");
        listener.set_nonblocking(true).expect("bounded listener");
        let config = Config {
            machine: sender().machine,
            url: format!("http://{}", listener.local_addr().unwrap()),
            token: "relay-fixture-token-00000000000000000001".into(),
            ingress_token: "ingress-fixture-token-0000000000000001".into(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));
        let server_stop = stop.clone();
        let server_error = error.clone();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !server_stop.load(Ordering::SeqCst) && Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => return,
                };
                if let Err(error) = serve(&mut stream, status, &body) {
                    if !server_stop.load(Ordering::SeqCst) {
                        *server_error.lock().unwrap() = Some(error);
                    }
                    return;
                }
            }
        });
        Self {
            config,
            stop,
            error,
            server: Some(server),
        }
    }

    fn assert_no_protocol_error(&self) {
        let error = self.error.lock().unwrap().clone();
        assert!(error.is_none(), "fixture protocol error: {error:?}");
    }

    fn wake(&self) -> Value {
        let mut delivery = json!({
            "schema_version": super::super::DELIVERY_VERSION,
            "message_id": "wake-fixture-message-0001",
            "state": "delivered",
            "sender": serde_json::to_value(sender()).unwrap(),
            "recipient": serde_json::to_value(recipient()).unwrap(),
            "receipt": {"notification_suppressed": false},
        });
        super::attach(Some(&self.config), &mut delivery);
        self.assert_no_protocol_error();
        delivery["wake"].clone()
    }
}

impl Drop for WakeRelay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

fn serve(stream: &mut TcpStream, status: u16, body: &str) -> Result<(), String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|_| "read timeout setup failed".to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|_| "write timeout setup failed".to_string())?;
    let mut request = Vec::new();
    let (header_end, body_len) = loop {
        if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            let header =
                std::str::from_utf8(&request[..end]).map_err(|_| "invalid request header")?;
            let length = header
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .map(|(_, value)| value.trim().parse::<usize>())
                .transpose()
                .map_err(|_| "invalid content length")?
                .unwrap_or(0);
            if request.len() >= end + 4 + length {
                break (end, length);
            }
        }
        let mut bytes = [0; 1024];
        let count = stream
            .read(&mut bytes)
            .map_err(|_| "fixture request read failed")?;
        if count == 0 {
            return Err("incomplete fixture request".into());
        }
        request.extend_from_slice(&bytes[..count]);
        if request.len() > 65536 {
            return Err("request size bound exceeded".into());
        }
    };
    let header =
        std::str::from_utf8(&request[..header_end]).map_err(|_| "invalid request header")?;
    if !header.starts_with("POST /api/coordination/wake-status/v1 ") {
        return Err("unexpected fixture endpoint".into());
    }
    let available = request.len().saturating_sub(header_end + 4);
    let query: Value =
        serde_json::from_slice(&request[header_end + 4..header_end + 4 + body_len.min(available)])
            .map_err(|_| "invalid fixture query")?;
    if query["from"] != serde_json::to_value(sender()).unwrap()
        || query["to"] != serde_json::to_value(recipient()).unwrap()
    {
        return Err("fixture query does not echo the delivery addresses".into());
    }
    let response = format!(
        "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(response.as_bytes())
        .map_err(|_| "fixture response write failed")?;
    stream
        .flush()
        .map_err(|_| "fixture response flush failed".to_string())
}

fn unavailable(reason: &str) -> Value {
    json!({"state":"unavailable","reason":reason,"detail":null})
}

#[test]
fn wake_status_gone_recipient_is_unavailable_not_unsupported() {
    let relay = WakeRelay::new(
        404,
        json!({"ok":false,"error":{"code":"message-not-found","message":CANARY}}).to_string(),
    );
    let wake = relay.wake();
    assert_eq!(
        wake,
        unavailable("wake-status-unavailable"),
        "a gone recipient must not be reported as an unsupported route"
    );
    let rendered = wake.to_string();
    assert!(
        !rendered.contains(CANARY),
        "relay text must not reach the sender output"
    );
}

#[test]
fn wake_status_missing_route_stays_unsupported() {
    let relay = WakeRelay::new(
        404,
        json!({"ok":false,"error":{"code":"route-not-found","message":CANARY}}).to_string(),
    );
    assert_eq!(
        relay.wake(),
        unavailable("wake-status-unsupported"),
        "an older relay without the route must stay unsupported"
    );
}

#[test]
fn wake_status_unreadable_404_bodies_stay_unsupported() {
    for body in [
        String::new(),
        "not-json".to_string(),
        json!({"ok":false,"error":{"code":"some-other-code"}}).to_string(),
        json!({"ok":false,"error":"message-not-found"}).to_string(),
        format!(
            "{}{}",
            json!({"ok":false,"error":{"code":"message-not-found"}}),
            " ".repeat(8193)
        ),
    ] {
        let relay = WakeRelay::new(404, body);
        assert_eq!(
            relay.wake(),
            unavailable("wake-status-unsupported"),
            "an unreadable 404 body must stay unsupported"
        );
    }
}

#[test]
fn wake_status_non_404_outcomes_are_unchanged() {
    // A server error stays the generic unavailable projection.
    let relay = WakeRelay::new(
        500,
        json!({"ok":false,"error":{"code":"message-not-found"}}).to_string(),
    );
    assert_eq!(relay.wake(), unavailable("wake-status-unavailable"));
    // A valid success projection is still accepted.
    let relay = WakeRelay::new(
        200,
        json!({
            "message_id": "wake-fixture-message-0001",
            "from": serde_json::to_value(sender()).unwrap(),
            "to": serde_json::to_value(recipient()).unwrap(),
            "wake": {"state":"queued","reason":"notification-pending","detail":null},
        })
        .to_string(),
    );
    assert_eq!(
        relay.wake(),
        json!({"state":"queued","reason":"notification-pending","detail":null})
    );
    // An oversized success body is refused like before.
    let relay = WakeRelay::new(200, format!("{} ", "x".repeat(8192)));
    assert_eq!(relay.wake(), unavailable("wake-status-unavailable"));
}

//! A provider hook advertises ingress while it finishes the current turn.
use super::*;
use pretty_assertions::assert_eq;

fn pending_event(fixture: &crate::Fixture) -> fs::File {
    let ingress = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(
            fixture
                .root()
                .join("state/sessions/guarded/.activity-ingress.lock"),
        )
        .unwrap();
    ingress.lock_shared().unwrap();
    ingress
}

#[test]
fn queued_notice_retries_a_pending_event_across_turn_end_once() {
    let fixture = crate::Fixture::new("claude");
    let root = fixture.root();
    let activity = root.join("state/sessions/guarded/activity.json");
    let idle = root.join("idle-activity");
    fs::rename(&activity, &idle).unwrap();
    let mut working: Value = serde_json::from_slice(&fs::read(&idle).unwrap()).unwrap();
    working["state"]["phase"] = json!("working");
    fs::write(&activity, working.to_string()).unwrap();

    let peer = Peer::start(&fixture, "accepted");
    let send = || send_notice_with_flags(&fixture, "queued\n", "turn-end", &["--queue"]);
    let output = std::thread::scope(|scope| {
        let sender = scope.spawn(send);
        // A second liveness probe means the sender retried while busy.
        let deadline = Instant::now() + Duration::from_secs(5);
        while fs::read_to_string(root.join("calls"))
            .unwrap()
            .lines()
            .filter(|line| line.starts_with("[\"has-session\","))
            .count()
            < 2
        {
            assert!(Instant::now() < deadline && !sender.is_finished());
            std::thread::sleep(Duration::from_millis(5));
        }
        let ingress = pending_event(&fixture);
        fs::rename(&idle, &activity).unwrap();
        // Keep ingress pending across two queue polls. Permission preflight
        // can refuse before another tmux probe is observable.
        std::thread::sleep(Duration::from_millis(600));
        drop(ingress);
        sender.join().unwrap()
    });
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["native"]["transport"],
        "claude_mod"
    );
    fixture.refused(&send(), "send-idempotency-key-used");
    assert_eq!(peer.text.lock().unwrap().len(), 1);
    fixture.no_delivery();
}

#[test]
fn queued_notice_pending_event_expiry_preserves_the_key() {
    let fixture = crate::Fixture::new("claude");
    let peer = Peer::start(&fixture, "accepted");
    let ingress = pending_event(&fixture);
    let started = Instant::now();
    let output = send_notice_with_flags(&fixture, "queued\n", "expiry", &["--queue"]);
    let refusal = fixture.refused(&output, "send-provider-event-pending");
    assert_eq!(
        refusal["error"]["details"]["stage"], "admission",
        "{refusal}"
    );
    assert_eq!(refusal["error"]["details"]["safe_to_retry"], true);
    assert!(started.elapsed() >= Duration::from_secs(5));
    refusals::no_claim(&fixture);
    drop(ingress);
    let retry = send_notice_key(&fixture, "queued\n", "expiry");
    assert_eq!(retry.code, 0, "{}", retry.stdout_text());
    assert_eq!(peer.text.lock().unwrap().len(), 1);
}

use super::{Aggregator, CAPABILITY, Fixture, SESSION, view};
use pretty_assertions::assert_eq;
use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

fn hold_registry(fixture: &Fixture) -> fs::File {
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(fixture.state_dir.join("coordination/registry.lock"))
        .expect("open fixture registry lock");
    // serve and its startup registry writers hold this lock briefly, so wait
    // for them up to a deadline instead of failing on the first attempt.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        // SAFETY: the lock descriptor is valid and held for the returned File's lifetime.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return lock;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "hold fixture registry lock before the deadline"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn managed_board_relay_uses_the_committed_registry_under_contention() {
    let fixture = Fixture::new();
    let aggregator = Aggregator::start();
    let _serve = fixture.serve(&["--board"], Some(&aggregator));
    let _lock = hold_registry(&fixture);
    aggregator.reply_json(200, &view());

    let output = fixture.board(&["--state", "live", "--format", "json"]);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(output.stdout_json()["data"]["mode"], "relay");
    assert_eq!(aggregator.seen().len(), 1);
}

#[test]
fn daemon_board_relay_uses_the_committed_registry_under_contention() {
    let fixture = Fixture::new();
    let aggregator = Aggregator::start();
    let serve = fixture.serve(&["--board"], Some(&aggregator));
    let _lock = hold_registry(&fixture);
    aggregator.reply_json(200, &view());

    let (status, body) = serve.get(&format!("/sessions/{SESSION}/board/v1"), Some(CAPABILITY));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, view());
    assert_eq!(aggregator.seen().len(), 1);
}

#[test]
fn registry_hold_waits_for_a_transient_serve_holder() {
    let fixture = Fixture::new();
    let transient = hold_registry(&fixture);
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(transient);
    });
    let _held = hold_registry(&fixture);
    release.join().expect("release transient holder");
}

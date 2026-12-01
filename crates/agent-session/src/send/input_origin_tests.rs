use super::input_origin::{Kind, Store};
use pretty_assertions::assert_eq;

#[test]
fn consumes_only_exact_matching_prompt_in_its_incarnation() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path());
    store
        .record("session-a", "launch-a", b"wake", Kind::MailboxWake, 100)
        .unwrap();
    store
        .record("session-a", "launch-a", b"send", Kind::Send, 100)
        .unwrap();
    assert_eq!(
        store
            .consume("session-b", "launch-b", b"wake", 101)
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .consume("session-a", "launch-b", b"wake", 101)
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .consume(
                "session-a",
                "launch-a",
                b"<!-- agent-notice:v1 --> human",
                101
            )
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .consume("session-a", "launch-a", b"human", 101)
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .consume("session-a", "launch-a", b"wake", 101)
            .unwrap()
            .unwrap()
            .kind,
        Kind::MailboxWake
    );
    assert_eq!(
        store
            .consume("session-a", "launch-a", b"wake", 101)
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .consume("session-a", "launch-a", b"send", 101)
            .unwrap()
            .unwrap()
            .kind,
        Kind::Send
    );
}

#[test]
fn expires_and_caps_records() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path());
    store.record("s", "i", b"old", Kind::Notice, 1).unwrap();
    assert_eq!(store.consume("s", "i", b"old", 1000).unwrap(), None);
    for n in 0..130 {
        store
            .record("s", "i", n.to_string().as_bytes(), Kind::Send, 1000)
            .unwrap();
    }
    assert_eq!(store.consume("s", "i", b"0", 1001).unwrap(), None);
    assert!(store.consume("s", "i", b"129", 1001).unwrap().is_some());
}

#[test]
fn close_arrivals_with_different_bytes_remain_independent() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path());
    let root = tmp.path().to_owned();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let ready = barrier.clone();
    let thread = std::thread::spawn(move || {
        ready.wait();
        Store::new(&root)
            .record("s", "i", b"injected", Kind::Send, 100)
            .unwrap();
    });
    barrier.wait();
    assert_eq!(store.consume("s", "i", b"human", 100).unwrap(), None);
    thread.join().unwrap();
    assert!(store.consume("s", "i", b"injected", 100).unwrap().is_some());
    assert_eq!(store.consume("s", "i", b"injected", 100).unwrap(), None);
}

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

#[test]
fn classification_and_archive_claim_once_independently_at_the_window_edge() {
    use super::input_origin::Origin;
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path());
    let claim = |session, now| {
        store
            .claim(session, "runtime", "sample", "row", now)
            .unwrap()
    };
    let classify = |session| {
        store
            .consume(session, "runtime", b"sample", 400)
            .unwrap()
            .map(|e| e.kind)
    };
    for session in ["classify-first", "archive-first", "expired"] {
        store
            .record(session, "runtime", b"sample", Kind::MailboxWake, 100)
            .unwrap();
    }
    assert_eq!(claim("expired", 401), None);
    assert_eq!(claim("foreign", 400), None);
    assert_eq!(classify("classify-first"), Some(Kind::MailboxWake));
    assert_eq!(claim("classify-first", 400), Some(Origin::Mailbox));
    assert_eq!(classify("classify-first"), None);
    assert_eq!(claim("archive-first", 400), Some(Origin::Mailbox));
    assert_eq!(classify("archive-first"), Some(Kind::MailboxWake));
    assert_eq!(claim("archive-first", 400), Some(Origin::Mailbox));
    assert_eq!(
        store
            .claim("archive-first", "runtime", "sample", "next", 400)
            .unwrap(),
        None
    );
}

#[test]
fn two_concurrent_prompts_cannot_claim_one_delivery() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path());
    store
        .record("session", "runtime", b"sample", Kind::Notice, 10)
        .unwrap();
    let ready = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let claims = ["one", "two"].map(|id| {
            let (store, ready) = (&store, &ready);
            scope.spawn(move || {
                ready.wait();
                store.claim("session", "runtime", "sample", id, 11).unwrap()
            })
        });
        assert_eq!(
            claims
                .into_iter()
                .filter_map(|claim| claim.join().unwrap())
                .count(),
            1
        );
    });
}

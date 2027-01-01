use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

fn id(n: u128) -> String {
    uuid::Uuid::from_u128(0x01940000_0000_7000_8000_000000000000 + n).to_string()
}

fn identity(n: usize) -> Identity {
    Identity {
        machine: "local".into(),
        session_id: format!("session-{n}"),
        session_created_at: "2027-01-01T00:00:00.123456789Z".into(),
        session_incarnation: id(n as u128),
    }
}

fn effect(n: usize) -> Effect {
    let operation = Operation {
        owner: "principal".into(),
        handover_id: id(0),
        request_id: id(4000 + n as u128),
        effect_id: id(8000 + n as u128),
        caller: identity(1),
        source: identity(2),
        destination: identity(3),
        digest: "a".repeat(64),
        child: (n < 1024).then(|| Child {
            identity: identity(4 + n),
            runtime_generation: u64::MAX,
            if_revision: u64::MAX,
        }),
        row: (1024..1280).contains(&n).then(|| Row {
            source_message_id: id(n as u128),
            source_revision: u64::MAX,
        }),
    };
    let runtimes = operation
        .local("local")
        .map(|i| Runtime {
            identity: i.clone(),
            runtime_generation: u64::MAX,
            role: Some("x".repeat(128)),
            lifecycle_managed: Some(false),
            display_revision: u64::MAX,
            stopped: false,
            ready: false,
            carry_sequence: Some(u64::MAX),
        })
        .collect();
    Effect {
        operation,
        machine: "local".into(),
        runtimes,
        lifecycle_enforced: Some(false),
        state: State::Committed,
        prepared_at: Some(i64::MIN),
        decided_at: Some(i64::MIN),
    }
}

#[test]
fn largest_wire_inputs_fit_after_runtime_duplication_and_decision() {
    for n in [0, 1024] {
        let mut e = effect(n);
        let o = &mut e.operation;
        let mut client = json!({"schema_version":"agent-session.domain-handover.v1","handover_id":o.handover_id,
            "request_id":o.request_id,"source":o.source,"destination":o.destination,"direction":"forward"});
        if let Some(c) = &o.child {
            client["child"] = json!(c.identity);
            client["runtime_generation"] = json!(c.runtime_generation);
            client["if_revision"] = json!(c.if_revision);
        } else {
            client["apply"] = json!(true);
            client["final"] = json!(false);
        }
        let mut binding = json!({"caller":o.caller,"owner":o.owner,"machine":e.machine,
            "op":if n==0 {"parent"} else {"transfer"},"body_sha256":o.digest,"nonce":id(10),
            "issued_at":1,"expires_at":16});
        o.source
            .session_incarnation
            .push_str(&"z".repeat(65536 - client.to_string().len()));
        client["source"] = json!(o.source);
        o.caller
            .session_incarnation
            .push_str(&"a".repeat(1536 - json!(o.caller).to_string().len()));
        binding["caller"] = json!(o.caller);
        o.owner
            .push_str(&"b".repeat(6144 - binding.to_string().len()));
        binding["owner"] = json!(o.owner);
        assert_eq!(client.to_string().len(), 65536);
        assert_eq!(binding.to_string().len(), 6144);
        for (r, i) in e.runtimes.iter_mut().zip(o.local("local")) {
            r.identity = i.clone();
        }
        let bytes = serde_json::to_vec(&e).unwrap().len();
        eprintln!("maximum wire fixture {n} occupies {bytes} bytes");
        assert!(bytes > 128 * 1024 && bytes <= MAX_EFFECT, "{bytes}");
    }
}

#[test]
fn one_full_pass_and_rollback_fit_with_the_last_decision() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut doc = Store::empty();
    assert_eq!(DIRECTION, 1024 + 256 + 1);
    assert_eq!(
        PAIR_BYTES,
        2 * (1024 + 256 + 1) * (MAX_EFFECT as u64 + 1) + 1024
    );
    doc.effects = (0..DIRECTION).map(effect).collect();
    doc.rollback = (0..DIRECTION)
        .map(|n| {
            let mut e = effect(n);
            e.operation.effect_id = id(12000 + n as u128);
            e.operation.request_id = id(16000 + n as u128);
            e
        })
        .collect();
    let last = doc.effects.last_mut().unwrap();
    last.state = State::Prepared;
    last.decided_at = None;
    doc.save(root).unwrap();
    let mut doc = Store::read(root, &id(0)).unwrap();
    assert_eq!(
        doc.effects
            .iter()
            .filter(|e| e.operation.child.is_some())
            .count(),
        1024
    );
    assert_eq!(doc.rollback.len(), DIRECTION);
    let last = doc.effects.last_mut().unwrap();
    last.state = State::Committed;
    last.decided_at = Some(i64::MIN);
    doc.save(root).unwrap();
    doc.effects.push(effect(DIRECTION));
    assert!(doc.save(root).is_err());
    doc.effects.pop();
    doc.rollback.push(effect(DIRECTION));
    assert!(doc.save(root).is_err());
    let saved = Store::read(root, &id(0)).unwrap();
    assert_eq!(saved.effects.last().unwrap().state, State::Committed);
    assert_eq!(saved.rollback.len(), DIRECTION);
}

#[test]
fn retained_and_unreleased_pair_caps_are_independent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let pair = |n: u128, released: bool| {
        let mut doc = Store::empty();
        let mut row = effect(0);
        row.operation.handover_id = id(n);
        row.operation.effect_id = id(n + 20000);
        row.operation.request_id = id(n + 22000);
        row.operation.source.session_id = format!("source-{n}");
        row.operation.destination.session_id = format!("destination-{n}");
        row.runtimes[0].identity = row.operation.source.clone();
        row.runtimes[1].identity = row.operation.destination.clone();
        doc.effects.push(row);
        doc.released = released;
        doc
    };
    available_for_test(Some(u64::MAX));
    for n in 0..16 {
        pair(n, false).save(root).unwrap();
    }
    assert!(pair(16, false).save(root).is_err());
    assert!(!root.join(DIR).join(id(16)).exists());
    for n in 16..256 {
        pair(n, true).save(root).unwrap();
    }
    assert!(pair(256, true).save(root).is_err());
    assert_eq!(Index::read(root).unwrap().pairs.len(), 256);
    assert!(!root.join(DIR).join(id(256)).exists());
    assert_eq!(Store::read(root, &id(255)).unwrap().effects.len(), 1);
    available_for_test(None);
}

#[test]
fn expired_request_cannot_publish_a_staged_document() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut doc = Store::empty();
    doc.effects.push(effect(0));
    let published = Cell::new(false);
    let result = doc.publish(root, &published, || {
        assert!(root.join(STAGE).is_file());
        Err(reconcile())
    });
    assert_eq!(result.unwrap_err().code(), "handover-reconcile-required");
    assert!(!published.get());
    assert!(!root.join(INDEX).exists());
    assert!(Store::read(root, &id(0)).unwrap().effects.is_empty());
    doc.save(root).unwrap();
    assert_eq!(Store::read(root, &id(0)).unwrap().effects.len(), 1);
}

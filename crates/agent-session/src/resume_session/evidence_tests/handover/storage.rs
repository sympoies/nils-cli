use super::*;
use crate::coordination::{lock_registry, lock_registry_observational};
use pretty_assertions::assert_eq;

#[test]
fn handover_unknown_reservations_keep_registry_available() {
    let f = endpoint(true);
    let op = operation(&f, true);
    f.unread("uncertain", &op.source.session_incarnation);
    let mut locked = lock_registry_observational(&f.context).unwrap();
    let mut doc = serde_json::to_value(&locked.registry).unwrap();
    doc["messages"][0]["expires_at_epoch"] = json!(1);
    doc["messages"][0]["expires_at"] = json!("1970-01-01T00:00:01Z");
    locked.registry = serde_json::from_value(doc).unwrap();
    locked.save().unwrap();
    drop(locked);
    let before = f.message("uncertain");
    nils_common::fs::write_atomic(&f.context.state_dir.join("handover.json"), b"{", 0o600).unwrap();
    let result = lock_registry(&f.context);
    assert_eq!(result.as_ref().err().map(CliError::code), None);
    let mut locked = result.unwrap();
    locked.save().unwrap();
    assert_eq!(f.message("uncertain"), before);
    let mut doc = serde_json::to_value(&locked.registry).unwrap();
    doc["messages"] = json!([]);
    locked.registry = serde_json::from_value(doc).unwrap();
    assert_eq!(
        code(locked.save()).as_deref(),
        Some("handover-reconcile-required")
    );
    drop(locked);
    assert_eq!(
        code(f.resume()).as_deref(),
        Some("handover-reconcile-required")
    );
}

#[test]
fn handover_partition_does_not_publish_a_legacy_document() {
    let f = endpoint(true);
    let op = operation(&f, true);
    let p = host(&f);
    let prior = p.observe(&op, None).unwrap();
    assert_eq!(p.prepare(&op, &prior, None).unwrap(), State::Prepared);
    // The old reader only looks up this pathname and treats ENOENT as empty.
    let legacy = f.context.state_dir.join("handover.json");
    assert_eq!(
        fs::metadata(legacy).err().map(|e| e.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    assert_eq!(host(&f).inspect(&op).unwrap(), State::Prepared);
}

#[test]
fn handover_inspect_needs_a_successful_directory_sync() {
    let f = endpoint(true);
    let op = operation(&f, true);
    let p = host(&f);
    let observed = p.observe(&op, None).unwrap();
    p.prepare(&op, &observed, None).unwrap();
    interrupt_publication(true);
    assert_eq!(
        code(host(&f).inspect(&op)).as_deref(),
        Some("handover-reconcile-required")
    );
    assert_eq!(host(&f).inspect(&op).unwrap(), State::Prepared);
}

#[test]
fn handover_missing_registry_keeps_fences_and_permits_unrelated_writes() {
    let f = endpoint(true);
    let op = operation(&f, true);
    let p = host(&f);
    let observed = p.observe(&op, None).unwrap();
    p.prepare(&op, &observed, None).unwrap();
    fs::rename(
        f.context.state_dir.join("coordination/registry.json"),
        f.root.join("lost-registry"),
    )
    .unwrap();
    let mut locked = lock_registry(&f.context).unwrap();
    assert_eq!(code(locked.save()), None);
    drop(locked);
    assert_eq!(host(&f).inspect(&op).unwrap(), State::Prepared);
    assert!(host(&f).observe(&op, None).is_err());
    assert!(binding(&f.context.state_dir, ID).is_err());
}

// This control injects the exact space available to admission, never an
// artificial size for a serialized effect or a lowered scan bound.
#[test]
fn handover_space_is_checked_before_first_binding() {
    let f = endpoint(true);
    let op = operation(&f, true);
    let p = host(&f);
    let prior = p.observe(&op, None).unwrap();
    let required = admission_space();
    available_for_test(Some(required - 1));
    assert_eq!(
        code(p.prepare(&op, &prior, None)).as_deref(),
        Some("handover-evidence-unavailable")
    );
    assert!(!f.context.state_dir.join("handover-pairs").exists());
    assert_eq!(host(&f).inspect(&op).unwrap(), State::Absent);
    available_for_test(Some(required));
    assert_eq!(p.prepare(&op, &prior, None).unwrap(), State::Prepared);
    available_for_test(Some(0));
    assert_eq!(p.decide(&op, State::Committed).unwrap(), State::Committed);
    available_for_test(None);
}

#[test]
fn handover_lost_partition_cannot_free_a_known_pair_or_deny_unrelated_mail() {
    let f = endpoint(true);
    let op = operation(&f, true);
    let p = host(&f);
    let prior = p.observe(&op, None).unwrap();
    p.prepare(&op, &prior, None).unwrap();
    p.decide(&op, State::Committed).unwrap();
    let root = &f.context.state_dir;
    let path = root.join("handover-pairs").join(H);
    let original = fs::read(&path).unwrap();
    for damage in ["missing", "corrupt", "public"] {
        match damage {
            "missing" => fs::rename(&path, f.root.join("held")).unwrap(),
            "corrupt" => fs::write(&path, b"{}").unwrap(),
            _ => fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap(),
        }
        assert_eq!(
            code(binding(root, ID)).as_deref(),
            Some("handover-reconcile-required")
        );
        assert!(binding(root, "unrelated").unwrap().is_none());
        assert!(host(&f).inspect(&op).is_err());
        lock_registry(&f.context).unwrap().save().unwrap();
        nils_common::fs::write_atomic(&path, &original, 0o600).unwrap();
    }
    assert_eq!(host(&f).inspect(&op).unwrap(), State::Committed);
    nils_common::fs::write_atomic(&root.join("handover-pairs/unexpected"), b"{}", 0o600).unwrap();
    assert!(binding(root, ID).is_err());
    drop(lock_registry(&f.context).unwrap());
}

#[test]
fn handover_nonempty_older_format_requires_reconciliation() {
    let f = endpoint(true);
    let path = f.context.state_dir.join("handover.json");
    let legacy = json!({"schema_version":"agent-session.handover-participant.v1","effects":[{
        "operation":operation(&f,true),"machine":machine(&f),"runtimes":[],
        "state":"aborted","prepared_at":null,"decided_at":1,"lifecycle_enforced":null
    }]});
    nils_common::fs::write_atomic(&path, legacy.to_string().as_bytes(), 0o600).unwrap();
    assert_eq!(
        code(binding(&f.context.state_dir, ID)).as_deref(),
        Some("handover-reconcile-required")
    );
    drop(lock_registry(&f.context).unwrap());
}

#[test]
fn handover_abort_tombstone_protects_keys_across_partitions() {
    let f = endpoint(true);
    let p = host(&f);
    let original = operation(&f, true);
    p.decide(&original, State::Aborted).unwrap();
    for same_request in [true, false] {
        let mut other = original.clone();
        other.handover_id = uuid::Uuid::now_v7().to_string();
        if same_request {
            other.effect_id = uuid::Uuid::now_v7().to_string();
        } else {
            other.request_id = uuid::Uuid::now_v7().to_string();
        }
        assert_eq!(
            code(p.observe(&other, None)).as_deref(),
            Some("handover-binding-conflict")
        );
        assert_eq!(
            code(p.decide(&other, State::Aborted)).as_deref(),
            Some("handover-binding-conflict")
        );
    }
    assert_eq!(p.inspect(&original).unwrap(), State::Aborted);
}

#[test]
fn handover_changed_index_cannot_discard_a_fence() {
    let f = endpoint(true);
    let op = operation(&f, true);
    let p = host(&f);
    p.prepare(&op, &p.observe(&op, None).unwrap(), None)
        .unwrap();
    let path = f.context.state_dir.join("handover-index.json");
    let mut index: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    index["pairs"][H]["pins"]["blocked"] = json!([]);
    fs::write(path, index.to_string()).unwrap();
    assert!(binding(&f.context.state_dir, ID).is_err());
    assert!(p.inspect(&op).is_err());
    drop(lock_registry(&f.context).unwrap());
}

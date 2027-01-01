use super::*;
use crate::start_resume::deleted_codex::{Rollout, stage};
use crate::tests::{TestProcessGroup, test_context};
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::json;
use std::os::unix::fs::{PermissionsExt, symlink};

const CONVERSATION: &str = "22222222-2222-4222-8222-222222222222";
const CANARY: &str = "credential-canary-never-persist";

struct Fixture {
    _temp: tempfile::TempDir,
    context: CliContext,
    moment: Moment,
    path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let context = test_context(temp.path());
        let mut record = crate::codex_account::record_with_binding_value(Value::Null);
        let launch = record.runtime.as_ref().unwrap().launch_id.clone();
        crate::codex_account::seed_bound_binding_for_test(&mut record, "original", &launch);
        record.cwd = temp.path().to_str().unwrap().into();
        record.provider_resume = Some(crate::codex_provider_resume(&record, CONVERSATION));
        record.agent_args.extend(["--model".into(), CANARY.into()]);
        record.prompt_file = Some(CANARY.into());
        record.title = Some(CANARY.into());
        record.extra.insert("transcript".into(), json!(CANARY));
        record.extra.insert("capability".into(), json!(CANARY));
        let pid = TestProcessGroup::spawn().pid();
        let identity = serde_json::from_value(json!({
            "launch_id": launch, "session_id": "$7", "pane_id": "%7",
            "pane_pid": pid, "process_group_id": pid
        }))
        .unwrap();
        crate::persist_tmux_runtime_identity(&mut record, &identity).unwrap();
        let stub = nils_test_support::StubBinDir::new();
        stub.write_exe(
            "tmux",
            "#!/bin/sh\necho \"can't find session: fixture\" >&2\nexit 1\n",
        );
        let _lock = crate::acquire_session_record_lock(&context, &record.id).unwrap();
        let stopped = crate::delete_recovery::stopped::observe_stopped_runtime(
            &context,
            &record,
            &launch,
            &stub.path().join("tmux"),
        )
        .unwrap()
        .unwrap();
        let moment = Moment {
            now: now_epoch(),
            boot: Some("boot-a".into()),
        };
        let rollout = Rollout {
            provider_root: temp.path().canonicalize().unwrap(),
            relative_path: "sessions/rollout.jsonl".into(),
            bytes: 23,
            sha256: digest_bytes(CANARY.as_bytes()),
        };
        let staged = stage(&context, &record, stopped, rollout, &moment).unwrap();
        let root = context.state_dir.join("deleted-codex-resume");
        let path = fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        let evidence = crate::coordination_runtime_evidence(&context, &record).unwrap();
        let mut locked = lock_registry(&context).unwrap();
        locked.registry.brokers.insert(
            record.id.clone(),
            BrokerRecord {
                session_id: record.id,
                incarnation: launch,
                generation: 1,
                state: "stopped".into(),
                capability_digest: String::new(),
                coordination_mode: record.coordination_mode,
                heartbeat_at: timestamp(moment.now),
                heartbeat_epoch: moment.now,
                runtime_identity: Some(evidence.identity),
                runtime_identity_digest: evidence.identity_digest,
                lost_since_epoch: None,
                binary_version: None,
                resume_evidence: None,
            },
        );
        locked.save().unwrap();
        drop(locked);
        assert!(verify(&context, CONVERSATION, &moment).is_err());
        publish(&context, staged, &moment).unwrap();
        Self {
            _temp: temp,
            context,
            moment,
            path,
        }
    }

    fn edit(&self, change: impl FnOnce(&mut Registry)) {
        let mut locked = lock_registry_observational(&self.context).unwrap();
        change(&mut locked.registry);
        locked.save().unwrap();
    }

    fn refused(&self) {
        let error = verify(&self.context, CONVERSATION, &self.moment)
            .err()
            .unwrap();
        assert_eq!(error.code(), "resume-source-unknown");
        assert!(!format!("{error:?}").contains(CANARY));
    }
}

#[test]
fn private_receipt_and_independent_entry_are_content_free_and_checks_are_read_only() {
    let f = Fixture::new();
    let registry = f.context.state_dir.join("coordination/registry.json");
    let before = || {
        [&f.path, &registry].map(|path| {
            let meta = fs::metadata(path).unwrap();
            let text = fs::read_to_string(path).unwrap();
            assert!(!text.contains(CANARY));
            assert_eq!(meta.mode() & 0o777, 0o600);
            (text, meta.ino(), meta.modified().unwrap())
        })
    };
    let snapshot = before();
    assert_eq!(
        fs::metadata(f.path.parent().unwrap()).unwrap().mode() & 0o777,
        0o700
    );
    let receipt = verify(&f.context, CONVERSATION, &f.moment).unwrap();
    assert_eq!(
        (receipt.account.as_str(), receipt.revision),
        ("original", 1)
    );
    assert_eq!(receipt.rollout_sha256, digest_bytes(CANARY.as_bytes()));
    assert_eq!(snapshot, before());
    f.edit(|registry| registry.deleted_codex.clear());
    f.refused();
}

#[test]
fn missing_receipt_refuses() {
    let f = Fixture::new();
    fs::remove_file(&f.path).unwrap();
    f.refused();
    assert!(!f.path.exists());
}

#[test]
fn future_deletion_refuses() {
    let mut f = Fixture::new();
    f.moment.now -= 1;
    f.refused();
}

#[test]
fn expiry_is_exclusive_and_verification_does_not_collect() {
    let mut f = Fixture::new();
    f.moment.now += 86_399;
    verify(&f.context, CONVERSATION, &f.moment).unwrap();
    f.moment.now += 1;
    f.refused();
    assert!(f.path.exists());
    f.edit(|registry| {
        assert!(clean_expired(registry, f.moment.now));
        assert!(registry.deleted_codex.is_empty());
    });
}

#[test]
fn unavailable_boot_refuses() {
    let mut f = Fixture::new();
    f.moment.boot = None;
    f.refused();
}

#[test]
fn different_boot_refuses() {
    let mut f = Fixture::new();
    f.moment.boot = Some("boot-b".into());
    f.refused();
}

#[test]
fn missing_broker_refuses() {
    let f = Fixture::new();
    f.edit(|r| r.brokers.clear());
    f.refused();
}

#[test]
fn replaced_or_unrevoked_broker_refuses() {
    let f = Fixture::new();
    let original = registry_read::snapshot(&f.context)
        .unwrap()
        .brokers
        .values()
        .next()
        .unwrap()
        .clone();
    for change in [
        |b: &mut BrokerRecord| b.incarnation.push('x'),
        |b: &mut BrokerRecord| b.generation += 1,
        |b: &mut BrokerRecord| b.session_id.push('x'),
        |b: &mut BrokerRecord| b.state = "ready".into(),
        |b: &mut BrokerRecord| b.capability_digest = "active".into(),
        |b: &mut BrokerRecord| b.runtime_identity = None,
        |b: &mut BrokerRecord| b.runtime_identity_digest.clear(),
    ] {
        f.edit(|r| {
            let broker = r.brokers.values_mut().next().unwrap();
            *broker = original.clone();
            change(broker);
        });
        f.refused();
    }
}

#[test]
fn mismatched_registry_proof_refuses() {
    let f = Fixture::new();
    let original = registry_read::snapshot(&f.context)
        .unwrap()
        .deleted_codex
        .values()
        .next()
        .unwrap()
        .clone();
    for change in [
        |e: &mut Entry| e.incarnation.push('x'),
        |e: &mut Entry| e.expires_at_epoch -= 1,
        |e: &mut Entry| e.receipt_id = uuid::Uuid::new_v4().to_string(),
        |e: &mut Entry| e.digest = digest_bytes(b"other"),
    ] {
        f.edit(|r| {
            let entry = r.deleted_codex.values_mut().next().unwrap();
            *entry = original.clone();
            change(entry);
        });
        f.refused();
    }
}

#[test]
fn tampering_including_a_self_supplied_digest_refuses() {
    let f = Fixture::new();
    let text = fs::read_to_string(&f.path).unwrap();
    for altered in [
        text.replace("original", "different"),
        text.replace("\"revision\":1", "\"revision\":2"),
        format!("{text} "),
        format!(
            r#"{{"digest":"{}","args":"{}",{}"#,
            digest_bytes(text.as_bytes()),
            CANARY,
            &text[1..]
        ),
    ] {
        fs::write(&f.path, altered).unwrap();
        f.refused();
    }
}

#[test]
fn replaced_receipt_from_another_store_refuses() {
    let f = Fixture::new();
    let other = Fixture::new();
    fs::rename(other.path, &f.path).unwrap();
    f.refused();
}

#[test]
fn oversized_receipt_refuses() {
    let f = Fixture::new();
    let bytes = vec![b' '; 65_537];
    fs::write(&f.path, &bytes).unwrap();
    f.edit(|r| r.deleted_codex.values_mut().next().unwrap().digest = digest_bytes(&bytes));
    f.refused();
}

#[test]
fn links_and_insecure_modes_refuse_and_survive_cleanup() {
    let f = Fixture::new();
    let other = f.context.state_dir.join("foreign");
    let sweep = || storage::Sweep::default().cleanup(&f.context, f.moment.now + 86_400);
    fs::hard_link(&f.path, &other).unwrap();
    f.refused();
    sweep();
    fs::remove_file(&f.path).unwrap();
    symlink(&other, &f.path).unwrap();
    f.refused();
    sweep();
    assert!(f.path.is_symlink());
    fs::rename(&other, &f.path).unwrap();
    fs::set_permissions(&f.path, fs::Permissions::from_mode(0o644)).unwrap();
    f.refused();
    sweep();
    assert!(f.path.exists());
}

#[test]
fn cleanup_respects_identity_and_expiry() {
    let f = Fixture::new();
    let foreign = f
        .path
        .with_file_name("33333333-3333-4333-8333-333333333333.json");
    fs::copy(&f.path, &foreign).unwrap();
    let sweep = |age| storage::Sweep::default().cleanup(&f.context, f.moment.now + age);
    sweep(86_399);
    assert!(f.path.exists());
    sweep(86_400);
    assert!(!f.path.exists());
    assert!(foreign.exists());
}

#[test]
fn strict_schema_and_runtime_boundaries_hold_even_with_matching_digest() {
    let f = Fixture::new();
    let original = fs::read_to_string(&f.path).unwrap();
    let expires = f.moment.now + 86_400;
    for invalid in [
        original.replacen('{', &format!(r#"{{"prompt":"{CANARY}","#), 1),
        original.replace("\"pane_id\":", &format!(r#""args":"{CANARY}","pane_id":"#)),
        original.replace("\"prior\":[],", ""),
        original.replace("\"generation\":1", "\"generation\":0"),
        original.replace("\"revision\":1", "\"revision\":0"),
        original.replace("sessions/rollout.jsonl", "../rollout.jsonl"),
        original.replace(&expires.to_string(), &(expires + 1).to_string()),
    ] {
        assert_ne!(invalid, original);
        fs::write(&f.path, &invalid).unwrap();
        f.edit(|r| {
            let entry = r.deleted_codex.values_mut().next().unwrap();
            entry.digest = digest_bytes(invalid.as_bytes());
            entry.expires_at_epoch =
                serde_json::from_str::<Value>(&invalid).unwrap()["expires_at_epoch"]
                    .as_i64()
                    .unwrap();
        });
        f.refused();
    }
}

#[test]
fn symlinked_store_is_never_followed() {
    let f = Fixture::new();
    let root = f.path.parent().unwrap();
    let foreign = f.context.state_dir.join("foreign");
    fs::rename(root, &foreign).unwrap();
    symlink(&foreign, root).unwrap();
    f.refused();
    storage::Sweep::default().cleanup(&f.context, f.moment.now + 86_400);
    assert!(f.path.exists());
}

#[test]
fn maintenance_limits_work_and_resumes_at_the_next_entry() {
    let f = Fixture::new();
    let root = f.path.parent().unwrap();
    let text = fs::read_to_string(&f.path).unwrap();
    let initial = f.path.file_stem().unwrap().to_str().unwrap();
    for _ in 0..64 {
        let id = uuid::Uuid::new_v4().to_string();
        let path = root.join(format!("{id}.json"));
        fs::copy(&f.path, &path).unwrap();
        fs::write(path, text.replace(initial, &id)).unwrap();
    }
    let mut sweep = storage::Sweep::default();
    sweep.cleanup(&f.context, f.moment.now + 86_400);
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    sweep.cleanup(&f.context, f.moment.now + 86_400);
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn registry_must_stay_private_during_verification() {
    let f = Fixture::new();
    let root = f.context.state_dir.join("coordination");
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    f.refused();
    assert_eq!(fs::metadata(root).unwrap().mode() & 0o777, 0o755);
}

#[cfg(target_os = "linux")]
#[test]
fn unsettled_source_operations_refuse() {
    let f = Fixture::new();
    let record = crate::codex_account::record_with_binding_value(Value::Null);
    auth_effects::test_support::seed(&f.context, &record);
    f.refused();
}

#[test]
fn cleanup_waits_for_publication_and_reclaims_consumed_receipts() {
    let f = Fixture::new();
    let guard =
        crate::start_resume::conversation_lock(&f.context, crate::AgentKind::Codex, CONVERSATION)
            .unwrap();
    f.edit(|registry| registry.deleted_codex.clear());
    let mut sweep = storage::Sweep::default();
    sweep.cleanup(&f.context, f.moment.now);
    assert!(f.path.exists());
    drop(guard);
    sweep.cleanup(&f.context, f.moment.now);
    assert!(!f.path.exists());
}

#[test]
fn provisioning_another_source_invalidates_the_previous_conversation_entry() {
    let f = Fixture::new();
    let mut record = crate::codex_account::record_with_binding_value(Value::Null);
    record.id = "newer".into();
    record.provider_resume = Some(crate::codex_provider_resume(&record, CONVERSATION));
    fs::create_dir_all(f.context.state_dir.join("sessions/newer")).unwrap();
    provision(&f.context, &record).unwrap();
    assert!(
        registry_read::snapshot(&f.context)
            .unwrap()
            .deleted_codex
            .is_empty()
    );
    f.refused();
}

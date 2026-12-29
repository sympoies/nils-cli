//! Authenticated remote ingress, recipient listing, and notification recovery.
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::super::{mailbox, notification};
use super::*;
use crate::cli::{MessageAckArgs, MessageCategory, MessageInboxArgs, MessageShowArgs};
use nils_common::cli_contract::OutputFormat;

fn inbox(context: &CliContext, categories: Vec<MessageCategory>, cursor: Option<String>) -> Value {
    mailbox::inbox(
        context,
        MessageInboxArgs {
            session: Some("recipient".into()),
            capability_file: Some(super::super::capability_path(
                context,
                "recipient",
                "recipient-incarnation",
            )),
            state: Some("unread".into()),
            categories,
            cursor,
            limit: Some(1),
            format: OutputFormat::Json,
        },
    )
    .expect("authenticated inbox")
}

fn show(context: &CliContext, id: &str) -> Value {
    mailbox::show(
        context,
        MessageShowArgs {
            session: "recipient".into(),
            message: id.into(),
            capability_file: Some(super::super::capability_path(
                context,
                "recipient",
                "recipient-incarnation",
            )),
            format: OutputFormat::Json,
        },
    )
    .expect("authenticated show")
}

#[test]
fn remote_unread_inbox_keeps_categories_pagination_and_incarnation_fences() {
    let (_temp, context) = tests::fixture();
    let mut ids = Vec::new();
    for category in [
        None,
        Some(MessageCategory::Handoff),
        Some(MessageCategory::Progress),
    ] {
        let mut envelope = tests::envelope();
        envelope.category = category;
        if category.is_some() {
            envelope.schema_version = ENVELOPE_V2.into();
        }
        ids.push(envelope.message_id.clone());
        receive(&context, "destination", envelope).unwrap();
    }
    let mut locked = lock_registry(&context).unwrap();
    let mut stale = locked.registry.messages[0].clone();
    stale.message_id = uuid::Uuid::new_v4().to_string();
    stale.recipient_incarnation = "previous-incarnation".into();
    locked.registry.messages.push(stale);
    locked.save().unwrap();
    drop(locked);

    let mut listed = Vec::new();
    let mut cursor = None;
    loop {
        let page = inbox(&context, Vec::new(), cursor);
        for message in page["messages"].as_array().unwrap() {
            assert_eq!(message["sender"]["machine"], "source");
            assert_eq!(message["state"], "unread");
            assert!(message.get("body").is_none());
            listed.push(message["message_id"].as_str().unwrap().to_string());
        }
        cursor = page["next_cursor"].as_str().map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    listed.sort();
    let mut expected = ids.clone();
    expected.sort();
    assert_eq!(listed, expected);
    let handoff = inbox(&context, vec![MessageCategory::Handoff], None);
    assert_eq!(handoff["messages"][0]["message_id"], ids[1]);
    assert_eq!(show(&context, &ids[1])["state"], "read");
    assert_eq!(
        inbox(&context, vec![MessageCategory::Handoff], None)["messages"],
        json!([])
    );
}

fn old_unknown_attempt(context: &CliContext) -> notification::NotificationCandidate {
    let envelope = tests::envelope();
    receive(context, "destination", envelope).unwrap();
    let mut locked = lock_registry(context).unwrap();
    let old_time = now_epoch() - 30;
    locked.registry.messages[0].created_at_epoch = old_time;
    locked.registry.messages[0].created_at = timestamp(old_time);
    let receipt = locked.registry.notifications.values_mut().next().unwrap();
    receipt.queued_at_epoch = old_time;
    locked.save().unwrap();
    drop(locked);
    let queued = notification::pending(context).unwrap().pop().unwrap();
    assert!(notification::begin_attempt(context, &queued).unwrap());
    let candidate = notification::unresolved(context).unwrap().pop().unwrap();
    assert!(notification::mark_unknown(context, &candidate, "submission-outcome-unknown").unwrap());
    candidate
}

#[test]
fn compacted_unknown_attempt_does_not_hide_a_new_remote_generation() {
    let (_temp, context) = tests::fixture();
    let old = old_unknown_attempt(&context);
    // A compacted transcript cannot establish whether the old fixed prompt was
    // accepted. That uncertainty must not strand newly received remote mail.
    let transcript = context.state_dir.join("compacted.jsonl");
    std::fs::write(&transcript, "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"sessionId\":\"provider-session\"}\n").unwrap();
    let source = crate::provider_prompt::ProviderPromptSource::for_history(
        "claude",
        "provider-session",
        transcript,
    )
    .unwrap();
    assert_eq!(
        crate::provider_prompt::prompt_observed_after(
            &source,
            &notification::fixed_prompt("target"),
            &old.attempted_at.as_deref().unwrap().parse().unwrap()
        ),
        None,
        "compaction removed the transcript evidence required for reconciliation"
    );
    let fresh = tests::envelope();
    receive(&context, "destination", fresh.clone()).unwrap();
    let candidates = notification::pending(&context).unwrap();
    assert_eq!(
        candidates.len(),
        1,
        "a newer remote generation must remain wakeable after compaction"
    );
    assert_eq!(candidates[0].generation, old.generation + 1);
    let locked = lock_registry(&context).unwrap();
    let newest = locked
        .registry
        .messages
        .iter()
        .find(|m| m.message_id == fresh.message_id)
        .unwrap();
    assert_eq!(candidates[0].queued_at_epoch, newest.created_at_epoch);
    drop(locked);
    assert!(
        !notification::mark_submitted(&context, &old).unwrap(),
        "an older uncertain receipt cannot consume fresh mail"
    );
}

#[test]
fn newer_remote_generation_survives_an_in_flight_attempt_becoming_unknown() {
    let (_temp, context) = tests::fixture();
    receive(&context, "destination", tests::envelope()).unwrap();
    let queued = notification::pending(&context).unwrap().pop().unwrap();
    assert!(notification::begin_attempt(&context, &queued).unwrap());
    let old = notification::unresolved(&context).unwrap().pop().unwrap();
    receive(&context, "destination", tests::envelope()).unwrap();
    assert!(
        notification::pending(&context).unwrap().is_empty(),
        "an active submission prevents a second dispatch"
    );
    let locked = lock_registry(&context).unwrap();
    assert!(
        notification::submission_fences_session(
            &locked.registry,
            "recipient",
            "recipient-incarnation"
        ),
        "new remote mail must not release the active session-admission fence"
    );
    drop(locked);
    assert!(notification::mark_unknown(&context, &old, "submission-outcome-unknown").unwrap());
    let candidates = notification::pending(&context).unwrap();
    assert_eq!(
        candidates.len(),
        1,
        "a newer generation must not inherit an older unknown outcome"
    );
    assert_eq!(candidates[0].generation, old.generation + 1);
    let locked = lock_registry(&context).unwrap();
    assert!(
        !notification::submission_fences_session(
            &locked.registry,
            "recipient",
            "recipient-incarnation"
        ),
        "the older owner's recorded outcome releases its session-admission fence"
    );
}

#[test]
fn same_generation_unknown_outcome_does_not_authorize_a_duplicate_wake() {
    let lock = nils_test_support::GlobalStateLock::new();
    let _writers = nils_test_support::EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let (_temp, context) = tests::fixture();
    let old = old_unknown_attempt(&context);
    assert!(notification::pending(&context).unwrap().is_empty());
    assert_eq!(
        notification::unresolved(&context).unwrap()[0].generation,
        old.generation
    );
    let mut locked = lock_registry(&context).unwrap();
    assert!(
        notification::claim_hook_reminder(
            &context,
            &mut locked.registry,
            "recipient",
            "recipient-incarnation",
            now_epoch()
        )
        .is_none()
    );
}

#[test]
fn drained_remote_mail_suppresses_serve_and_hook_delivery_after_compaction() {
    let lock = nils_test_support::GlobalStateLock::new();
    let _writers = nils_test_support::EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let (_temp, context) = tests::fixture();
    let envelope = tests::envelope();
    receive(&context, "destination", envelope.clone()).unwrap();
    let mut locked = lock_registry(&context).unwrap();
    let attempted = notification::claim_hook_reminder(
        &context,
        &mut locked.registry,
        "recipient",
        "recipient-incarnation",
        now_epoch(),
    )
    .unwrap();
    locked.save().unwrap();
    drop(locked);
    // Compaction changes provider history, not the recipient incarnation.
    let transcript = context.state_dir.join("compacted.jsonl");
    std::fs::write(&transcript, "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"sessionId\":\"provider-session\"}\n").unwrap();
    let source = crate::provider_prompt::ProviderPromptSource::for_history(
        "claude",
        "provider-session",
        transcript,
    )
    .unwrap();
    assert_eq!(
        crate::provider_prompt::prompt_observed_after(
            &source,
            &notification::fixed_prompt("target"),
            &attempted.attempted_at.as_deref().unwrap().parse().unwrap()
        ),
        None
    );
    let fresh = tests::envelope();
    receive(&context, "destination", fresh.clone()).unwrap();
    for id in [&envelope.message_id, &fresh.message_id] {
        let shown = show(&context, id);
        let acknowledged = mailbox::ack(
            &context,
            MessageAckArgs {
                session: "recipient".into(),
                message: id.clone(),
                if_revision: shown["revision"].as_u64().unwrap(),
                idempotency_key: format!("ack-drained-{id}"),
                capability_file: Some(super::super::capability_path(
                    &context,
                    "recipient",
                    "recipient-incarnation",
                )),
                format: OutputFormat::Json,
            },
        )
        .unwrap();
        assert_eq!(acknowledged["state"], "acknowledged");
    }
    let mut locked = lock_registry(&context).unwrap();
    assert_eq!(
        notification::pending_candidates(&mut locked.registry, now_epoch()).len(),
        1,
        "the generation remains queued; suppression must depend on drained mail"
    );
    assert!(notification::deliverable_candidates(&mut locked.registry, now_epoch()).is_empty());
    assert!(
        notification::claim_hook_reminder(
            &context,
            &mut locked.registry,
            "recipient",
            "recipient-incarnation",
            now_epoch()
        )
        .is_none()
    );
}

#[test]
fn migrated_queue_timestamp_is_recovered_from_newest_live_remote_mail() {
    let (_temp, context) = tests::fixture();
    receive(&context, "destination", tests::envelope()).unwrap();
    let mut locked = lock_registry(&context).unwrap();
    let newest = locked.registry.messages[0].created_at_epoch;
    // A prior receipt writer preserves its compatibility id but drops additive
    // generation and queue fields. The canonical unread record survives.
    let receipt = locked.registry.notifications.values_mut().next().unwrap();
    receipt.generation = 0;
    receipt.queued_at_epoch = 0;
    receipt.attempted_at_epoch = newest - 30;
    locked.save().unwrap();
    drop(locked);
    let pending = notification::pending(&context).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].queued_at_epoch, newest,
        "the reminder must date the newest live unread message"
    );
}

#[test]
fn migrated_carried_mail_uses_its_current_incarnation_admission_time() {
    let (_temp, context) = tests::fixture();
    receive(&context, "destination", tests::envelope()).unwrap();
    let mut locked = lock_registry(&context).unwrap();
    let carried_at = now_epoch();
    // Carry-forward preserves creation time but admits unread guidance into
    // the current incarnation at the recorded forwarding boundary.
    let message = &mut locked.registry.messages[0];
    message.sender_session_id = "local-controller".into();
    message.created_at_epoch = carried_at - 30;
    message.created_at = timestamp(carried_at - 30);
    message.forwarded_from_incarnation = Some("previous-incarnation".into());
    message.forwarded_at_epoch = Some(carried_at);
    let receipt = locked.registry.notifications.values_mut().next().unwrap();
    receipt.generation = 0;
    receipt.queued_at_epoch = 0;
    receipt.attempted_at_epoch = carried_at - 30;
    locked.save().unwrap();
    drop(locked);
    let pending = notification::pending(&context).unwrap();
    assert_eq!(
        pending[0].queued_at_epoch, carried_at,
        "a carried message must not date the new incarnation with its original creation time"
    );
}

#[test]
fn receive_principal_with_finished_receipts_still_accepts_new_delivery() {
    let (_temp, context) = tests::fixture();
    let recent = tests::envelope();
    receive(&context, "destination", recent.clone()).unwrap();
    let mut locked = lock_registry(&context).unwrap();
    // Fill the shared receive principal with older receipts whose messages
    // were acknowledged and already pruned from the inbox.
    for index in 1..super::super::MAX_RECEIPTS_PER_PRINCIPAL {
        let id = format!("pruned-message-{index:05}");
        locked.registry.receipts.insert(
            super::super::receipt_key(
                RECEIVE_PRINCIPAL,
                RECEIVE_INCARNATION,
                RECEIVE_OPERATION,
                &id,
            ),
            super::super::IdempotencyReceipt {
                principal: RECEIVE_PRINCIPAL.into(),
                incarnation: RECEIVE_INCARNATION.into(),
                operation: RECEIVE_OPERATION.into(),
                digest: "digest".into(),
                outcome: json!({"message_id": id, "state": "delivered"}),
                expires_at_epoch: now_epoch() + 60 + index as i64,
            },
        );
    }
    locked.save().unwrap();
    drop(locked);

    let fresh = tests::envelope();
    let delivered = receive(&context, "destination", fresh.clone())
        .expect("a full principal with finished receipts must accept delivery");
    assert_eq!(delivered["message_id"], json!(fresh.message_id));

    // Recent deliveries still replay instead of entering the inbox twice.
    let replay = receive(&context, "destination", recent.clone()).unwrap();
    assert_eq!(replay["message_id"], json!(recent.message_id));
    let locked = lock_registry(&context).unwrap();
    assert_eq!(locked.registry.messages.len(), 2);
    // Full maintenance compacts the finished receipts before the cap is reached.
    let record = &locked.registry.receipt_evictions[RECEIVE_PRINCIPAL];
    assert_eq!(
        (record.evicted, record.compacted),
        (0, (super::super::MAX_RECEIPTS_PER_PRINCIPAL - 1) as u64)
    );
}

#[test]
fn late_retries_after_compaction_replay_instead_of_delivering_twice() {
    let (_temp, context) = tests::fixture();
    let submit = || {
        super::super::service::submit(
            &context,
            "destination",
            None,
            super::super::service::Submit {
                service_id: "reporter".into(),
                service_generation: "generation-1".into(),
                to_machine: None,
                to_session: "recipient".into(),
                body: "late retry fixture body".into(),
                idempotency_key: "late-submit-key-0001".into(),
                expires_in: None,
                expected_recipient_incarnation: None,
                category: None,
            },
            || Ok(()),
        )
    };
    let id = submit().expect("first submit")["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let revision = show(&context, &id)["revision"].as_u64().unwrap();
    let ack = || {
        mailbox::ack(
            &context,
            MessageAckArgs {
                session: "recipient".into(),
                message: id.clone(),
                if_revision: revision,
                idempotency_key: "late-ack-key-0001".into(),
                capability_file: Some(super::super::capability_path(
                    &context,
                    "recipient",
                    "recipient-incarnation",
                )),
                format: OutputFormat::Json,
            },
        )
    };
    ack().expect("first ack");
    // The acknowledgement is now older than the terminal retention window, so
    // the next full maintenance compacts both receipts.
    let mut locked = lock_registry(&context).unwrap();
    for message in &mut locked.registry.messages {
        message.terminal_at_epoch = Some(now_epoch() - 360);
    }
    locked.save().unwrap();
    drop(locked);
    let locked = lock_registry(&context).unwrap();
    assert_eq!(locked.registry.receipt_fences.len(), 2);
    drop(locked);

    assert_eq!(
        submit().expect("late submit retry")["message_id"],
        json!(id)
    );
    assert_eq!(ack().expect("late ack retry")["message_id"], json!(id));
    assert_eq!(lock_registry(&context).unwrap().registry.messages.len(), 1);
}

#[test]
fn expiry_while_waiting_for_session_lock_prevents_admission() {
    use std::cell::Cell;
    use std::sync::mpsc;
    use std::time::Duration;

    let (_temp, context) = tests::fixture();
    let mut message = tests::envelope();
    message.expires_at_epoch = now_epoch() + 2;
    let expiry = message.expires_at_epoch;
    let session = crate::acquire_session_record_lock(&context, "recipient").unwrap();
    let (checked, reached) = mpsc::channel();
    std::thread::scope(|scope| {
        let context = &context;
        let worker = scope.spawn(move || {
            let checkpoints = Cell::new(0);
            receive_admitted(
                context,
                "destination",
                message.into_origin(),
                None,
                &|| {
                    checkpoints.set(checkpoints.get() + 1);
                    if checkpoints.get() == 2 {
                        checked.send(()).unwrap();
                    }
                    Ok(())
                },
                &super::super::mailbox::now_epoch_millis,
            )
        });
        reached.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(
            now_epoch() < expiry,
            "fixture reached the early replay check before expiry"
        );
        while now_epoch() < expiry {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(session);
        let result = worker
            .join()
            .unwrap()
            .map_err(|error| error.code().to_owned());
        assert_eq!(
            result,
            Err("remote-message-invalid".to_owned()),
            "expiry under the final lock"
        );
    });
    assert!(
        lock_registry(&context)
            .unwrap()
            .registry
            .messages
            .is_empty()
    );
}

fn exclusion_request(message: &Envelope) -> exclusion::Request {
    let digest = digest_bytes(&serde_json::to_vec(&message.clone().into_origin()).unwrap());
    serde_json::from_value(json!({
        "schema_version": "agent-session.remote-exclusion.v1",
        "message_id": message.message_id, "from": message.from, "to": message.to,
        "envelope_sha256": digest, "created_at_epoch": message.created_at_epoch,
        "expires_at_epoch": message.expires_at_epoch,
    }))
    .unwrap()
}

#[test]
fn exclusion_committed_between_admission_replay_checks_wins() {
    use std::cell::Cell;
    use std::sync::mpsc;

    let (_temp, context) = tests::fixture();
    let message = tests::envelope();
    let request = exclusion_request(&message);
    let id = message.message_id.clone();
    let session = crate::acquire_session_record_lock(&context, "recipient").unwrap();
    let (early_read, reached) = mpsc::channel();
    std::thread::scope(|scope| {
        let target = &context;
        let receiver = scope.spawn(move || {
            let calls = Cell::new(0);
            receive_admitted(
                target,
                "destination",
                message.into_origin(),
                None,
                &|| {
                    calls.set(calls.get() + 1);
                    if calls.get() == 2 {
                        early_read.send(()).unwrap();
                    }
                    Ok(())
                },
                &super::super::mailbox::now_epoch_millis,
            )
        });
        reached.recv_timeout(Duration::from_secs(10)).unwrap();
        let digest = {
            let mut locked = lock_registry(&context).unwrap();
            let broker = locked.registry.brokers.get_mut("recipient").unwrap();
            broker.state = "stopped".into();
            let digest = std::mem::take(&mut broker.capability_digest);
            locked.save().unwrap();
            digest
        };
        let exclusion =
            exclusion::exclude_session_locked(&context, request, &id, &session).unwrap();
        assert_eq!(exclusion["state"], "excluded");
        {
            // Make the original envelope admissible again except for the exclusion.
            let mut locked = lock_registry(&context).unwrap();
            let broker = locked.registry.brokers.get_mut("recipient").unwrap();
            broker.state = "ready".into();
            broker.capability_digest = digest;
            locked.save().unwrap();
        }
        drop(session);
        let refused = receiver.join().unwrap().unwrap_err().into_inner();
        assert_eq!(refused.code, "idempotency-key-conflict");
        assert_eq!(refused.message, "message ID is excluded");
    });
    assert!(
        lock_registry(&context)
            .unwrap()
            .registry
            .messages
            .is_empty()
    );
}

#[test]
fn exclusion_waiting_on_admission_returns_delivered_evidence() {
    use std::cell::Cell;
    use std::sync::mpsc;

    let (_temp, context) = tests::fixture();
    let message = tests::envelope();
    let request = exclusion_request(&message);
    let (final_lock, locked) = mpsc::channel();
    let (contending, started) = mpsc::channel();
    std::thread::scope(|scope| {
        let target = &context;
        let receiver = scope.spawn(move || {
            let calls = Cell::new(0);
            receive_admitted(
                target,
                "destination",
                message.into_origin(),
                None,
                &|| {
                    calls.set(calls.get() + 1);
                    if calls.get() == 3 {
                        final_lock.send(()).unwrap();
                        started.recv_timeout(Duration::from_secs(10)).unwrap();
                    }
                    Ok(())
                },
                &super::super::mailbox::now_epoch_millis,
            )
        });
        locked.recv_timeout(Duration::from_secs(10)).unwrap();
        let claimant = scope.spawn(move || {
            contending.send(()).unwrap();
            exclusion::exclude(target, "destination", request)
        });
        let delivered = receiver.join().unwrap().unwrap();
        let evidence = claimant.join().unwrap().unwrap();
        assert_eq!(evidence["state"], "delivered");
        assert_eq!(evidence["reason"], "already-delivered");
        assert_eq!(
            evidence["persisted_at_epoch"],
            delivered["persisted_at_epoch"]
        );
    });
    assert_eq!(lock_registry(&context).unwrap().registry.messages.len(), 1);
}

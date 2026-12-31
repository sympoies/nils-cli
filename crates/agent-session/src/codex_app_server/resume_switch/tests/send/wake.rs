use super::*;
use pretty_assertions::assert_eq;

impl Wake {
    // Hold the control command after the claim, then exercise the receiver's
    // actual write guard and JSON send with a recording sink.
    pub(crate) async fn receive(&mut self, command: ControlCommand) {
        let (message, client_message_id, write, response) = match command {
            ControlCommand::Prompt {
                message,
                client_message_id,
                write: Some(write),
                response,
                ..
            }
            | ControlCommand::Steer {
                message,
                client_message_id,
                write: Some(write),
                response,
                ..
            } => (message, client_message_id, write, response),
            _ => panic!("expected a mailbox prompt"),
        };
        let current = crate::load_session_record(self.context(), &write.expected.id).unwrap();
        let thread = guarded::Client::attached_thread(&current).unwrap();
        let guard =
            match mailbox_notice::lock(self.context(), &thread, &message, Some(&write)).await {
                Ok(guard) => guard,
                Err(error) => {
                    response
                        .send(Err(mailbox_notice::prompt_failure(&error)))
                        .unwrap();
                    return;
                }
            };
        let request = match &write.expected_turn {
            Some(turn) => steering_request(1, &thread, turn, &message),
            None => {
                control::prompt_request(1, &thread, &message, client_message_id.as_deref(), None)
            }
        };
        {
            let socket = futures_util::sink::unfold(
                &mut self.writes,
                |writes, message: Message| async move {
                    let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
                    writes.push(request["params"]["threadId"].as_str().unwrap().into());
                    Ok::<_, tokio_tungstenite::tungstenite::Error>(writes)
                },
            );
            tokio::pin!(socket);
            mailbox_notice::send(&mut socket, request, guard)
                .await
                .unwrap();
        }
        self.append(&message, &client_message_id.unwrap());
        response.send(Ok("wake-turn".into())).unwrap();
    }

    pub(crate) async fn attempt(&mut self) {
        let mut drain = self.drain();
        tokio::select! {
            result = &mut drain => result.unwrap(),
            command = self.commands.recv() => {
                self.receive(command.unwrap()).await;
                drain.await.unwrap();
            }
        }
    }

    pub(super) async fn assert_blocked(&mut self) {
        let before = self.receipt();
        self.attempt().await;
        let after = self.receipt();
        assert!(
            self.writes.is_empty(),
            "native writes during confirmation: {:?}",
            self.writes
        );
        assert_eq!(
            after["attempted_generation"],
            before["attempted_generation"]
        );
        assert_eq!(after["notified_generation"], before["notified_generation"]);
        assert_eq!(after["state"], "queued");
        assert_eq!(after["last_reason_detail"], "resume-fenced");
    }

    pub(super) async fn assert_delivered(&mut self, thread: &str) {
        let queued = self.receipt();
        if thread == OTHER {
            self.idle();
        }
        let due = std::time::UNIX_EPOCH
            + Duration::from_secs(queued["next_attempt_at_epoch"].as_u64().unwrap());
        tokio::time::sleep(
            due.duration_since(std::time::SystemTime::now())
                .unwrap_or_default(),
        )
        .await;
        self.attempt().await;
        self.attempt().await;
        assert_eq!(self.writes, vec![thread], "{}", self.receipt());
        assert_eq!(self.receipt()["notified_generation"], queued["generation"]);
        assert_eq!(self.receipt()["state"], "prompt_submitted");
    }
}

#[tokio::test]
async fn claimed_wake_retries_when_resume_precedes_the_native_write() {
    claimed_wake(Boundary::Idle).await;
}

#[tokio::test]
async fn claimed_steer_retries_when_resume_precedes_the_native_write() {
    claimed_wake(Boundary::Working).await;
}

#[tokio::test]
async fn claimed_wake_retries_when_binding_changes_before_the_native_write() {
    claimed_wake(Boundary::Rebound).await;
}

enum Boundary {
    Idle,
    Working,
    Rebound,
}

async fn claimed_wake(boundary: Boundary) {
    let already_bound = matches!(boundary, Boundary::Rebound);
    let mut session = fixture();
    let _writers =
        nils_test_support::EnvGuard::set(&session._lock, crate::notice::WRITERS_ENV, "1");
    let _capability = begin_proxy_capability(&session.context, &session.record).unwrap();
    let mut wake = Wake::queue(&session.context).await;
    if matches!(boundary, Boundary::Working) {
        crate::activity::ingest_event(
            &session.context,
            &session.record.id,
            serde_json::from_value(json!({
                "schema_version": crate::activity::TURN_EVENT_VERSION, "event_id":"checkpoint",
                "runtime_id":session.record.runtime.as_ref().unwrap().launch_id,
                "provider":"codex", "provider_session_id": OLD, "provider_turn_id":"active-turn",
                "kind":"turn_started", "confidence":"authoritative"
            }))
            .unwrap(),
        )
        .unwrap();
    }
    let mut drain = wake.drain();
    let command = tokio::select! {
        command = wake.commands.recv() => command.unwrap(),
        _ = &mut drain => panic!("wake never claimed: {}", wake.receipt()),
    };
    assert_eq!(
        matches!(command, ControlCommand::Steer { .. }),
        matches!(boundary, Boundary::Working)
    );
    let claimed = wake.receipt();
    assert_eq!(claimed["state"], "attempting");
    let mut send = session.start_resume().await;
    if already_bound {
        session.resume(1, json!({"id": OTHER})).await;
        (&mut send).await.unwrap().unwrap();
    }
    wake.receive(command).await;
    drain.await.unwrap();
    assert!(
        wake.writes.is_empty(),
        "native writes during confirmation: {:?}",
        wake.writes
    );
    let deferred = wake.receipt();
    assert_eq!(deferred["state"], "queued");
    assert_eq!(
        deferred["last_reason_detail"],
        "notice-attempt-not-admitted"
    );
    assert_eq!(deferred["attempted_generation"], claimed["generation"]);
    assert_eq!(
        deferred["notified_generation"],
        claimed["notified_generation"]
    );
    if !already_bound {
        assert!(!send.is_finished());
        session.resume(1, json!({"id": OTHER})).await;
        send.await.unwrap().unwrap();
    }
    session.assert_bound(OTHER);
    wake.assert_delivered(OTHER).await;
}

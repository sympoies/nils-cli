use super::*;

#[path = "prompt_submit/image_input.rs"]
pub(crate) mod image_input;

#[derive(Debug)]
pub(super) enum PromptResponseFailure {
    Rejected { code: i64, category: &'static str },
    NotConfirmed(String),
    AuthRefresh(String),
    Other(String),
}

impl PromptResponseFailure {
    pub(super) fn into_string(self) -> String {
        match self {
            Self::Rejected { code, category } => {
                format!("Codex app-server rejected request: {code} ({category})")
            }
            Self::NotConfirmed(error) | Self::AuthRefresh(error) | Self::Other(error) => error,
        }
    }
}

#[derive(Debug)]
pub(crate) enum PromptSubmissionFailure {
    NotDispatched,
    MailboxComposerBlocked(mailbox_notice::ComposerDeferral),
    NotConfirmed,
    AcknowledgementUnknown,
}

#[derive(Debug)]
pub(super) enum PromptRequestFailure {
    Write(PromptSubmissionFailure),
    Response(PromptSubmissionFailure),
}

#[cfg(test)]
pub(crate) fn not_confirmed(error: impl Into<String>) -> PromptSubmissionFailure {
    let _ = error.into();
    PromptSubmissionFailure::NotConfirmed
}

#[cfg(test)]
pub(crate) fn acknowledgement_unknown(error: impl Into<String>) -> PromptSubmissionFailure {
    let _ = error.into();
    PromptSubmissionFailure::AcknowledgementUnknown
}

#[cfg(test)]
pub(crate) fn not_dispatched(error: impl Into<String>) -> PromptSubmissionFailure {
    let _ = error.into();
    PromptSubmissionFailure::NotDispatched
}

// The queue holds only a weak reference. Timeout and the consumer compete
// for the same lock, so a definite cancellation cannot race a socket write.
pub(crate) struct PendingWrite {
    record: Mutex<Option<crate::SessionRecordLock>>,
    deadline: tokio::time::Instant,
}

impl PendingWrite {
    fn take(&self) -> Option<crate::SessionRecordLock> {
        self.record.lock().expect("prompt admission").take()
    }
}

pub(super) async fn write_guard(
    context: &CliContext,
    thread_id: &str,
    message: &str,
    write: Option<&mailbox_notice::Write>,
    admission: Option<std::sync::Weak<PendingWrite>>,
) -> Result<Option<mailbox_notice::WriteGuard>, PromptSubmissionFailure> {
    let Some(admission) = admission else {
        return mailbox_notice::lock(context, thread_id, message, write)
            .await
            .map_err(|error| mailbox_notice::prompt_failure(&error));
    };
    let pending = admission
        .upgrade()
        .filter(|pending| tokio::time::Instant::now() < pending.deadline)
        .ok_or(PromptSubmissionFailure::NotDispatched)?;
    let record = pending
        .take()
        .ok_or(PromptSubmissionFailure::NotDispatched)?;
    Ok(Some(mailbox_notice::WriteGuard::prompt(
        record,
        pending.deadline.into_std(),
    )))
}

impl ControlHandle {
    pub(crate) async fn submit_prompt(
        &self,
        message: &str,
        client_message_id: Option<&str>,
        image_input: Option<Vec<Value>>,
    ) -> Result<String, PromptSubmissionFailure> {
        self.submit_prompt_with_admission(message, client_message_id, image_input, None)
            .await
    }

    pub(crate) async fn submit_prompt_with_admission(
        &self,
        message: &str,
        client_message_id: Option<&str>,
        image_input: Option<Vec<Value>>,
        record: Option<crate::SessionRecordLock>,
    ) -> Result<String, PromptSubmissionFailure> {
        let (response, receive) = oneshot::channel();
        let deadline = tokio::time::Instant::now() + CONTROL_SUBMIT_TOTAL_TIMEOUT;
        let pending = record.map(|record| {
            Arc::new(PendingWrite {
                record: Mutex::new(Some(record)),
                deadline,
            })
        });
        tokio::time::timeout_at(
            deadline,
            self.sender.send(ControlCommand::Prompt {
                message: message.to_string(),
                image_input,
                client_message_id: client_message_id.map(str::to_owned),
                write: None,
                admission: pending.as_ref().map(Arc::downgrade),
                response,
            }),
        )
        .await
        .map_err(|_| PromptSubmissionFailure::NotDispatched)?
        .map_err(|_| PromptSubmissionFailure::NotDispatched)?;
        match tokio::time::timeout_at(deadline, receive).await {
            Ok(Ok(result)) => result,
            _ if pending.is_some_and(|pending| pending.take().is_some()) => {
                Err(PromptSubmissionFailure::NotDispatched)
            }
            _ => Err(PromptSubmissionFailure::NotConfirmed),
        }
    }
}

pub(super) async fn receive_prompt_response_with_timeout<S>(
    websocket: &mut S,
    id: u64,
    live: Option<(&CliContext, &SessionRecord, &mut FailureReducer)>,
    external_auth: Option<(&CliContext, &SessionRecord, &str, &str)>,
    timeout: Duration,
) -> Result<Value, PromptResponseFailure>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    tokio::time::timeout(
        timeout,
        receive_response(websocket, id, live, external_auth),
    )
    .await
    .map_err(|_| PromptResponseFailure::Other("Codex app-server request timed out".to_string()))?
}

pub(super) async fn submit_prompt_request<S>(
    websocket: &mut S,
    id: u64,
    request: Value,
    live: Option<(&CliContext, &SessionRecord, &mut FailureReducer)>,
    external_auth: Option<(&CliContext, &SessionRecord, &str, &str)>,
    timeout: Duration,
    write_lock: Option<mailbox_notice::WriteGuard>,
) -> Result<String, PromptRequestFailure>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    let deadline = write_lock.as_ref().map(|guard| guard.deadline);
    mailbox_notice::send(websocket, request, write_lock)
        .await
        .map_err(|_| PromptRequestFailure::Write(PromptSubmissionFailure::NotConfirmed))?;
    let timeout = deadline.map_or(timeout, |deadline| {
        timeout.min(deadline.saturating_duration_since(Instant::now()))
    });
    receive_prompt_response_with_timeout(websocket, id, live, external_auth, timeout)
        .await
        .map_err(|error| match error {
            PromptResponseFailure::Rejected { .. } | PromptResponseFailure::NotConfirmed(_) => {
                PromptRequestFailure::Response(PromptSubmissionFailure::NotConfirmed)
            }
            PromptResponseFailure::AuthRefresh(_) | PromptResponseFailure::Other(_) => {
                PromptRequestFailure::Response(PromptSubmissionFailure::AcknowledgementUnknown)
            }
        })
        .and_then(|value| {
            value
                .pointer("/turn/id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or(PromptRequestFailure::Response(
                    PromptSubmissionFailure::NotConfirmed,
                ))
        })
}

pub(super) async fn receive_response<S>(
    websocket: &mut S,
    id: u64,
    mut live: Option<(&CliContext, &SessionRecord, &mut FailureReducer)>,
    external_auth: Option<(&CliContext, &SessionRecord, &str, &str)>,
) -> Result<Value, PromptResponseFailure>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    loop {
        let value = super::decode_message(websocket.next().await)
            .await
            .map_err(PromptResponseFailure::Other)?;
        if super::respond_to_external_auth_refresh(websocket, &value, external_auth)
            .await
            .map_err(PromptResponseFailure::AuthRefresh)?
        {
            continue;
        }
        if value.get("id").and_then(Value::as_u64) == Some(id) {
            if let Some(error) = value.get("error") {
                let code = error
                    .get("code")
                    .and_then(Value::as_i64)
                    .unwrap_or_default();
                let message = error.get("message").and_then(Value::as_str);
                let category = match (code, message) {
                    (-32600, Some("chatgpt authentication required to read rate limits")) => {
                        "rate_limits_require_chatgpt"
                    }
                    (_, Some(message)) => super::protocol_error_category(message),
                    (_, None) => "unknown",
                };
                return Err(PromptResponseFailure::Rejected { code, category });
            }
            return value.get("result").cloned().ok_or_else(|| {
                PromptResponseFailure::NotConfirmed(
                    "Codex app-server response omitted result".to_string(),
                )
            });
        }
        if let Some((context, record, reducer)) = live.as_mut() {
            super::process_live_message(context, record, reducer, None, &value)
                .await
                .map_err(PromptResponseFailure::Other)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::protocol::Role;

    async fn websocket_pair() -> (
        tokio_tungstenite::WebSocketStream<tokio::io::DuplexStream>,
        tokio_tungstenite::WebSocketStream<tokio::io::DuplexStream>,
    ) {
        let (client_io, server_io) = tokio::io::duplex(16 * 1024);
        let client =
            tokio_tungstenite::WebSocketStream::from_raw_socket(client_io, Role::Client, None)
                .await;
        let server =
            tokio_tungstenite::WebSocketStream::from_raw_socket(server_io, Role::Server, None)
                .await;
        (client, server)
    }

    fn prompt_request() -> Value {
        json!({ "id": 17, "method": "turn/start", "params": {} })
    }

    fn assert_response_failure(
        result: Result<String, PromptRequestFailure>,
        expected: fn(&PromptSubmissionFailure) -> bool,
    ) {
        let Err(PromptRequestFailure::Response(failure)) = result else {
            panic!("expected a response-stage failure");
        };
        assert!(expected(&failure));
    }

    fn is_acknowledgement_unknown(failure: &PromptSubmissionFailure) -> bool {
        matches!(failure, PromptSubmissionFailure::AcknowledgementUnknown)
    }

    #[tokio::test]
    async fn failed_prompt_write_is_not_confirmed() {
        let (client_io, server_io) = tokio::io::duplex(16 * 1024);
        drop(server_io);
        let mut client =
            tokio_tungstenite::WebSocketStream::from_raw_socket(client_io, Role::Client, None)
                .await;

        let result = submit_prompt_request(
            &mut client,
            17,
            prompt_request(),
            None,
            None,
            Duration::from_millis(20),
            None,
        )
        .await;

        assert!(matches!(
            result,
            Err(PromptRequestFailure::Write(
                PromptSubmissionFailure::NotConfirmed
            ))
        ));
    }

    #[tokio::test]
    async fn protocol_timeout_after_prompt_write_is_acknowledgement_unknown() {
        let (mut client, mut server) = websocket_pair().await;
        let (observed_tx, observed_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let peer = tokio::spawn(async move {
            let request = server.next().await.unwrap().unwrap();
            assert!(request.to_text().unwrap().contains("turn/start"));
            let _ = observed_tx.send(());
            let _ = release_rx.await;
        });

        let result = submit_prompt_request(
            &mut client,
            17,
            prompt_request(),
            None,
            None,
            Duration::from_millis(20),
            None,
        )
        .await;

        observed_rx.await.unwrap();
        let _ = release_tx.send(());
        peer.await.unwrap();
        assert_response_failure(result, is_acknowledgement_unknown);
    }

    #[tokio::test]
    async fn protocol_close_after_prompt_write_is_acknowledgement_unknown() {
        let (mut client, mut server) = websocket_pair().await;
        let peer = tokio::spawn(async move {
            let request = server.next().await.unwrap().unwrap();
            assert!(request.to_text().unwrap().contains("turn/start"));
            server.send(Message::Close(None)).await.unwrap();
        });

        let result = submit_prompt_request(
            &mut client,
            17,
            prompt_request(),
            None,
            None,
            Duration::from_secs(1),
            None,
        )
        .await;

        peer.await.unwrap();
        assert_response_failure(result, is_acknowledgement_unknown);
    }

    #[tokio::test]
    async fn control_response_channel_close_is_not_confirmed() {
        let (handle, mut commands, _ready) = super::super::starting_control_channel();
        let submit = tokio::spawn(async move { handle.submit_prompt("fixture", None, None).await });
        let ControlCommand::Prompt { response, .. } = commands.recv().await.unwrap() else {
            panic!("expected a prompt command");
        };
        drop(response);

        assert!(matches!(
            submit.await.unwrap(),
            Err(PromptSubmissionFailure::NotConfirmed)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn control_response_channel_timeout_is_not_confirmed() {
        let (handle, mut commands, _ready) = super::super::starting_control_channel();
        let submit = tokio::spawn(async move { handle.submit_prompt("fixture", None, None).await });
        let ControlCommand::Prompt { response, .. } = commands.recv().await.unwrap() else {
            panic!("expected a prompt command");
        };
        tokio::task::yield_now().await;
        tokio::time::advance(CONTROL_SUBMIT_TOTAL_TIMEOUT + Duration::from_millis(1)).await;

        assert!(matches!(
            submit.await.unwrap(),
            Err(PromptSubmissionFailure::NotConfirmed)
        ));
        drop(response);
    }
}

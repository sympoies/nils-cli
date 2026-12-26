//! One owner shell command on the attached thread. It never starts, steers or
//! interrupts a turn, and it is written at most once.
use super::*;

/// Oldest Codex whose `thread/shellCommand` was checked on a live app-server.
const MINIMUM_CODEX_VERSION: (u64, u64, u64) = (0, 177, 3);
const RECORD_LOCK_WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    /// The runtime or its thread is no longer the one the caller checked.
    TargetChanged,
    /// A clear, restart, account or quarantine guard owns session input.
    InputBlocked,
    /// Control or a lock was not available. Nothing was written.
    Unavailable,
    /// Codex refused the request before it ran anything.
    Rejected,
    /// The request may have been written, and nothing confirmed its result.
    OutcomeUnknown,
}

pub(crate) struct Request {
    thread_id: String,
    command: String,
    write_deadline: Instant,
    response: oneshot::Sender<Result<(), Error>>,
}

/// Version evidence comes from the running server, not the installed CLI. Its
/// `initialize` result names `<originator>/<version> (<platform>)`.
pub(super) fn supported(initialized: &Value) -> bool {
    initialized
        .get("userAgent")
        .and_then(Value::as_str)
        .and_then(|agent| agent.split(" (").next())
        .and_then(|product| product.rsplit_once('/'))
        .and_then(|(_, version)| parse_version_triplet(&format!("codex-cli {version}")))
        .is_some_and(|version| version >= MINIMUM_CODEX_VERSION)
}

impl Request {
    pub(super) fn refuse(self, error: Error) {
        let _ = self.response.send(Err(error));
    }
}

impl ControlHandle {
    /// Whether the app-server that this handle connected to has the request.
    pub(crate) fn shell_supported(&self) -> bool {
        *self.ready.borrow() == Readiness::Ready { shell: true }
    }

    /// Support that a request can use now: the connection is still open.
    pub(crate) fn shell_ready(&self) -> bool {
        self.shell_supported() && !self.sender.is_closed()
    }

    pub(crate) async fn shell(&self, thread_id: String, command: String) -> Result<(), Error> {
        let (response, receive) = oneshot::channel();
        let write_deadline = Instant::now() + CONTROL_SUBMISSION_TIMEOUT;
        let queue_deadline = tokio::time::Instant::from_std(write_deadline);
        let request = Request {
            thread_id,
            command,
            write_deadline,
            response,
        };
        tokio::time::timeout_at(
            queue_deadline,
            self.sender.send(ControlCommand::Shell(request)),
        )
        .await
        .map_err(|_| Error::Unavailable)?
        .map_err(|_| Error::Unavailable)?;
        // The dispatcher refuses a late write itself. Leave it room to finish a
        // write and its acknowledgement that began just before the deadline.
        tokio::time::timeout_at(queue_deadline + CONTROL_RESPONSE_TIMEOUT * 2, receive)
            .await
            .map_err(|_| Error::OutcomeUnknown)?
            .map_err(|_| Error::OutcomeUnknown)?
    }
}

impl interrupt::Client<'_> {
    /// A failed write can leave the command queued on the connection. The error
    /// ends that connection, so the command cannot arrive after the locks that
    /// admitted it are gone.
    pub(super) async fn shell(&mut self, request: Request) -> Result<(), String> {
        let written = self.write_shell(&request).await;
        let undelivered = matches!(written, Err(Error::OutcomeUnknown));
        let result = match written {
            Ok((id, _retirement_lease)) => self.acknowledge_shell(id).await,
            Err(error) => Err(error),
        };
        let _ = request.response.send(result);
        if undelivered {
            return Err("Codex shell command write failed".to_string());
        }
        Ok(())
    }

    /// `OutcomeUnknown` means that the write itself failed.
    async fn write_shell(&mut self, request: &Request) -> Result<(u64, fs::File), Error> {
        if request.thread_id != self.reducer.thread_id {
            return Err(Error::TargetChanged);
        }
        let (_record_lock, retirement_lease) = self.admit_shell(&request.thread_id).await?;
        if request.response.is_closed() || Instant::now() >= request.write_deadline {
            return Err(Error::Unavailable);
        }
        let id = self.next_id();
        let message = json!({
            "id": id,
            "method": "thread/shellCommand",
            "params": { "threadId": request.thread_id, "command": request.command }
        });
        // The record lock ends with this write. Codex can report the command's
        // start before its acknowledgement, and the activity projection needs
        // the lock for that.
        match tokio::time::timeout(CONTROL_RESPONSE_TIMEOUT, send_json(self.websocket, message))
            .await
        {
            Ok(Ok(())) => Ok((id, retirement_lease)),
            _ => Err(Error::OutcomeUnknown),
        }
    }

    async fn acknowledge_shell(&mut self, id: u64) -> Result<(), Error> {
        let acknowledged = prompt_submit::receive_prompt_response_with_timeout(
            self.websocket,
            id,
            Some((self.context, self.record, self.reducer)),
            self.external_auth,
            CONTROL_RESPONSE_TIMEOUT,
        )
        .await;
        match acknowledged {
            Ok(Value::Object(_)) => Ok(()),
            // Invalid request, unknown method and invalid parameters are
            // raised before Codex starts a shell.
            // Any other error code leaves the result open.
            Err(prompt_submit::PromptResponseFailure::Rejected {
                code: -32602..=-32600,
                ..
            }) => Err(Error::Rejected),
            _ => Err(Error::OutcomeUnknown),
        }
    }

    /// Check every input guard under the record lock that the write then holds.
    async fn admit_shell(
        &self,
        thread_id: &str,
    ) -> Result<(crate::SessionRecordLock, fs::File), Error> {
        let context = self.context.clone();
        let expected = self.record.clone();
        let thread_id = thread_id.to_owned();
        tokio::task::spawn_blocking(move || {
            // A prompt submission can hold this lock while it waits on this
            // same control queue, so the wait must stay bounded.
            let lock =
                crate::acquire_session_record_lock_timed(&context, &expected.id, RECORD_LOCK_WAIT)
                    .map_err(|_| Error::Unavailable)?;
            let current = crate::load_session_record(&context, &expected.id)
                .map_err(|_| Error::TargetChanged)?;
            crate::ensure_same_session_identity(&expected, &current)
                .map_err(|_| Error::TargetChanged)?;
            if !matches!(guarded::Client::attached_thread(&current), Ok(id) if id == thread_id) {
                return Err(Error::TargetChanged);
            }
            crate::restart::ensure_not_fenced(&context, &current)
                .and_then(|()| {
                    crate::auth_incident::recovery::ensure_input_allowed(&context, &current)
                })
                .and_then(|()| crate::codex_account::ensure_terminal_input_allowed(&current))
                .map_err(|_| Error::InputBlocked)?;
            let lease = retirement::lease(&context, &current).ok_or(Error::Unavailable)?;
            Ok((lock, lease))
        })
        .await
        .map_err(|_| Error::Unavailable)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_support_needs_a_release_version_from_the_running_server() {
        let supported = |agent: &str| supported(&json!({ "userAgent": agent }));
        assert!(supported("codex-tui/0.177.3 (Linux 6; x86_64) term"));
        assert!(supported(
            "agent-session/0.180.0 (Mac OS 27; arm64) unknown"
        ));
        for refused in [
            "codex-tui/0.177.2 (Linux 6; x86_64)",
            "codex-tui/0.181.0-alpha.1 (Linux 6; x86_64)",
            "codex-tui (Linux 6; x86_64) other/0.180.0",
            "",
        ] {
            assert!(!supported(refused), "{refused}");
        }
        assert!(!super::supported(&json!({})));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_shell_write_ends_the_connection_that_still_queues_it() {
        const THREAD: &str = "stalled-thread";
        let tmp = tempfile::TempDir::new().unwrap();
        let (_socket_dir, socket) = nils_test_support::short_socket_path("app.sock");
        let context = CliContext {
            state_dir: tmp.path().join("state"),
            host: None,
        };
        let mut record = super::super::tests::record_with_runtime("stalled-shell", &socket);
        record.provider_resume = Some(crate::ProviderResume {
            provider: "codex".into(),
            session_id: THREAD.into(),
            captured_at: "2030-01-01T00:00:00Z".into(),
            capture_method: PROVIDER_RESUME_CAPTURE_METHOD.into(),
            resume_args: Vec::new(),
            extra: Default::default(),
        });
        fs::create_dir_all(crate::session_dir(&context, &record.id)).unwrap();
        crate::write_session_record(&context, &record).unwrap();
        replace_thread_binding(&record, THREAD).unwrap();

        // The app-server stopped reading, and its socket buffer is full.
        let (stream, _app_server) = UnixStream::pair().unwrap();
        stream.writable().await.unwrap();
        while stream.try_write(&[0; 4096]).is_ok() {}
        let mut websocket = tokio_tungstenite::WebSocketStream::from_raw_socket(
            stream,
            tokio_tungstenite::tungstenite::protocol::Role::Client,
            None,
        )
        .await;
        let (response, receive) = oneshot::channel();
        let ended = interrupt::Client {
            websocket: &mut websocket,
            request_id: &mut 0,
            context: &context,
            record: &record,
            reducer: &mut FailureReducer::new(THREAD.to_string()),
            external_auth: None,
        }
        .run(ControlCommand::Shell(Request {
            thread_id: THREAD.into(),
            command: "echo hello".into(),
            write_deadline: Instant::now() + CONTROL_SUBMISSION_TIMEOUT,
            response,
        }))
        .await;
        assert_eq!(receive.await.unwrap(), Err(Error::OutcomeUnknown));
        assert!(ended.is_err());
    }
}

//! The only shell entry is an authenticated owner POST. The bridge grants
//! exclusive idle admission but never sees the script or its output.
use super::*;
use crate::agy::shell;
use crate::provider_history::agy::shell as history;
use crate::provider_prompt::row_classes::{self, shell_command::ShellCommand};
use std::os::fd::AsRawFd;
use std::process::Stdio;
use tokio::io::AsyncReadExt;
use tokio::sync::oneshot;

const UNAVAILABLE: &str = "agy-shell-unavailable";
const HISTORY: &str = "agy-shell-history-unavailable";
const WAIT: Duration = Duration::from_secs(300);
const RUN: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::serve) struct Body {
    text: String,
    expected_session_incarnation: String,
    request_id: String,
}

pub(in crate::serve) async fn submit(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    body: Result<Json<Body>, JsonRejection>,
) -> Response {
    if let Some(response) = deny_unauthorized(&state, &headers) {
        return response;
    }
    let Ok(Json(body)) = body else {
        return status_json(
            StatusCode::BAD_REQUEST,
            "invalid-json-body",
            "expected text, expected_session_incarnation and request_id",
        );
    };
    if !valid_incarnation(&body.expected_session_incarnation) || !valid_request_id(&body.request_id)
    {
        return status_json(
            StatusCode::BAD_REQUEST,
            "invalid-receipt-key",
            "invalid receipt key",
        );
    }
    let payload = store::Payload::shell(&body.text);
    submit_keyed(
        state,
        id,
        body.expected_session_incarnation,
        body.request_id,
        payload,
        Operation::Shell(body.text),
    )
    .await
}

pub(super) async fn start(
    state: Arc<ServeState>,
    claim: store::Claim,
    text: String,
    slot: waiting::Slot,
) -> Response {
    let receipt = claim.receipt.clone();
    let pending = ResultRecord::pending(receipt.clone()).response(&state.machine);
    let (queued, signal) = oneshot::channel();
    let mut task = tokio::spawn(async move {
        let worker = state.clone();
        let attempt = waiting::AttemptGuard::new(&state.context, receipt.clone());
        let result = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            run(&worker, receipt, text, queued)
        })
        .await;
        match result {
            Ok(result) => publish(state, claim, result, attempt).await,
            Err(_) => join_err(),
        }
    });
    tokio::select! {
        Ok(())=signal=>pending,
        response=&mut task=>response.unwrap_or_else(|_|join_err()),
    }
}

fn run(
    state: &ServeState,
    receipt: Receipt,
    text: String,
    queued: oneshot::Sender<()>,
) -> ResultRecord {
    let Some(command) = text.strip_prefix("! ").filter(|command| {
        !command.trim().is_empty()
            && !structured_prompt_has_unsafe_control(command)
            && text.len() <= MAX_PROVIDER_PROMPT_BYTES
            && crate::agy::text_fits(&text)
    }) else {
        return waiting::refusal(receipt, "invalid-shell-command", 400);
    };
    match execute(state, &receipt, command, queued) {
        Ok(()) => {
            let mut result = ResultRecord::unknown(receipt);
            result.status = 200;
            result.receipt.outcome = Outcome::CommandDispatched;
            result.receipt.code = None;
            result.receipt.confirmation_diagnostic = None;
            result
        }
        Err(Some(code)) => waiting::refusal(receipt, code, 409),
        Err(None) => ResultRecord::unknown(receipt),
    }
}

fn admit(
    state: &ServeState,
    receipt: &Receipt,
    original: Option<&SessionRecord>,
) -> Result<SessionRecord, &'static str> {
    let context = &state.context;
    let current = load_session_record(context, &receipt.session_id).map_err(|_| UNAVAILABLE)?;
    if current
        .runtime
        .as_ref()
        .is_none_or(|r| r.launch_id != receipt.session_incarnation)
    {
        return Err("session-incarnation-conflict");
    }
    if !shell::supported(&current) {
        return Err("agy-shell-unsupported");
    }
    if let Some(previous) = original
        && (crate::ensure_same_session_identity(previous, &current).is_err()
            || previous.cwd != current.cwd
            || previous.provider_resume.as_ref().map(|r| &r.session_id)
                != current.provider_resume.as_ref().map(|r| &r.session_id))
    {
        return Err("session-incarnation-conflict");
    }
    crate::conversation::ensure_input_available(context, &current)
        .and_then(|_| crate::auth_incident::recovery::ensure_input_allowed(context, &current))
        .and_then(|_| crate::restart::ensure_not_fenced(context, &current))
        .map_err(|_| "agy-shell-input-blocked")?;
    match crate::live_status(&state.tmux_bin, &current.tmux_session).as_str() {
        "running" => {}
        "stopped" => return Err("session-not-running"),
        _ => return Err(UNAVAILABLE),
    }
    crate::send_guard::Admission {
        context,
        record: &current,
        args: &Default::default(),
        tmux_bin: &state.tmux_bin,
        stopped_idle: &Default::default(),
        verify_composer: false,
        deadline: std::time::Instant::now() + crate::send_submit::HOLD_BUDGET,
    }
    .identity("admission")
    .map_err(|_| UNAVAILABLE)?;
    Ok(current)
}

// Some(code) proves no child was started. Once spawn succeeds all failures
// are uncertain, even if only output publication failed.
fn execute(
    state: &ServeState,
    receipt: &Receipt,
    command: &str,
    queued: oneshot::Sender<()>,
) -> Result<(), Option<&'static str>> {
    let context = &state.context;
    let lock = || {
        crate::acquire_session_record_lock_timed(
            context,
            &receipt.session_id,
            Duration::from_secs(3),
        )
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| UNAVAILABLE)?;
    let marker = waiting::Marker::new(
        context,
        &receipt.session_id,
        &receipt.session_incarnation,
        &receipt.request_id,
    );
    let mut queued = Some(queued);
    let mut original = None;
    let deadline = std::time::Instant::now() + WAIT;
    let (mut child, record, _reservation) = loop {
        if std::time::Instant::now() >= deadline {
            return Err(Some("agy-shell-wait-timeout"));
        }
        let guard = lock().map_err(|_| UNAVAILABLE)?;
        let record = admit(state, receipt, original.as_ref())?;
        let workspace =
            shell::workspace(context, &record).map_err(|_| "agy-shell-workspace-unavailable")?;
        let reservation = runtime
            .block_on(shell::reserve(context, &record, &workspace))
            .map_err(|_| UNAVAILABLE)?;
        if original.is_none() {
            marker.begin().map_err(|_| UNAVAILABLE)?;
            history::record(
                context,
                &record,
                &receipt.request_id,
                ShellCommand::Input {
                    command: command.into(),
                },
            )
            .map_err(|_| HISTORY)?;
            state.history_catalog.invalidate();
        }
        if let Some(reservation) = reservation {
            let mut process = tokio::process::Command::new("/bin/sh");
            process
                .args(["-c", command])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0)
                .kill_on_drop(true);
            // SAFETY: fchdir is async-signal-safe. The owned directory descriptor
            // pins the verified workspace through exec despite path replacement.
            unsafe {
                process.pre_exec(move || {
                    if libc::fchdir(workspace.as_raw_fd()) == 0 {
                        Ok(())
                    } else {
                        Err(std::io::Error::last_os_error())
                    }
                });
            }
            marker.end().map_err(|_| waiting::ABANDONED_CODE)?;
            let _entered = runtime.enter();
            let child = process.spawn().map_err(|_| "agy-shell-spawn-failed")?;
            break (child, record, reservation);
        }
        drop(guard);
        if let Some(notify) = queued.take() {
            original = Some(record);
            let _ = notify.send(());
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let output = runtime
        .block_on(collect(&mut child, RUN))
        .map_err(|_| None)?;
    let _guard = lock().map_err(|_| None)?;
    let current = load_session_record(context, &record.id).map_err(|_| None)?;
    crate::ensure_same_session_identity(&record, &current).map_err(|_| None)?;
    history::record(context, &record, &receipt.request_id, output).map_err(|_| None)?;
    state.history_catalog.invalidate();
    Ok(())
}

async fn drain(
    mut stream: impl tokio::io::AsyncRead + Unpin,
    bytes: &mut Vec<u8>,
) -> std::io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let n = stream.read(&mut buffer).await?;
        if n == 0 {
            return Ok(());
        }
        let room = row_classes::HISTORY_TEXT_CHARS * 4 + 1 - bytes.len();
        bytes.extend_from_slice(&buffer[..room.min(n)]);
    }
}

async fn collect(
    child: &mut tokio::process::Child,
    limit: Duration,
) -> std::io::Result<ShellCommand> {
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let completion = tokio::time::timeout(limit, async {
        tokio::try_join!(drain(stdout, &mut out), drain(stderr, &mut err))?;
        child.wait().await
    })
    .await;
    if !matches!(completion, Ok(Ok(_))) {
        if let Some(id) = child.id() {
            // SAFETY: the unreaped child leads its own process group.
            unsafe {
                libc::kill(-(id as libc::pid_t), libc::SIGKILL);
            }
        }
        child.wait().await?;
        if let Ok(Err(error)) = completion {
            return Err(error);
        }
    }
    let (stdout, a) = row_classes::bounded_text(&String::from_utf8_lossy(&out));
    let (stderr, b) = row_classes::bounded_text(&String::from_utf8_lossy(&err));
    Ok(ShellCommand::Output {
        stdout,
        stderr,
        truncated: a || b || completion.is_err(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[tokio::test]
    async fn agy_shell_timeout_reaps_the_process_and_bounds_separate_streams() {
        let mut child = tokio::process::Command::new("/bin/sh")
            .args(["-c", "printf error >&2; printf '%065537d' 0; sleep 10"])
            .process_group(0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output = collect(&mut child, Duration::from_secs(1)).await.unwrap();
        assert_eq!(
            output,
            ShellCommand::Output {
                stdout: "0".repeat(65536),
                stderr: "error".into(),
                truncated: true
            }
        );
        assert!(child.id().is_none());
    }
}

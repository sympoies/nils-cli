//! Codex runs the script itself, through its existing control connection.
//! Nothing here can reach a prompt, a steer or the terminal.
use super::*;
use codex_app_server::shell::Error;

const CAPABILITY: &str = "codex_shell_v1";
const UNSUPPORTED: &str = "codex-shell-unsupported";
const UNAVAILABLE: &str = "codex-shell-unavailable";
const REPLACED: &str = "session-incarnation-conflict";

/// Only the daemon holds the control connection that proves support, so only
/// its session list can advertise the capability.
pub(in crate::serve) fn advertise(state: &ServeState, sessions: &mut [SessionView]) {
    let Ok(controls) = state.codex_controls.lock() else {
        return;
    };
    for session in sessions {
        if session.status == "running"
            && controls.get(&session.id).is_some_and(|entry| {
                session.session_incarnation.as_deref() == Some(entry.launch_id.as_str())
                    && entry.handle.shell_ready()
            })
        {
            session.capabilities.push(CAPABILITY);
        }
    }
}

pub(super) async fn start(
    state: Arc<ServeState>,
    claim: store::Claim,
    text: String,
    slot: waiting::Slot,
) -> Response {
    // The attempt outlives the request, so a disconnect cannot lose its result.
    tokio::spawn(async move {
        let _slot = slot;
        let receipt = claim.receipt.clone();
        let attempt = waiting::AttemptGuard::new(&state.context, receipt.clone());
        let ran = run(&state, &receipt, &text).await;
        publish(state, claim, shell::result(receipt, ran), attempt).await
    })
    .await
    .unwrap_or_else(|_| join_err())
}

async fn run(
    state: &ServeState,
    receipt: &Receipt,
    text: &str,
) -> Result<(), Option<&'static str>> {
    let script = shell::script(text)?;
    let (context, tmux) = (state.context.clone(), state.tmux_bin.clone());
    let (id, launch) = (&receipt.session_id, &receipt.session_incarnation);
    let (record_id, expected) = (id.clone(), launch.clone());
    let record = tokio::task::spawn_blocking(move || {
        let record = load_session_record(&context, &record_id).map_err(|_| UNAVAILABLE)?;
        if record
            .runtime
            .as_ref()
            .is_none_or(|runtime| runtime.launch_id != expected)
        {
            return Err(REPLACED);
        }
        if !codex_app_server::runtime_is_supported(&record) {
            return Err(UNSUPPORTED);
        }
        match crate::live_status(&tmux, &record.tmux_session).as_str() {
            "running" => Ok(record),
            "stopped" => Err("session-not-running"),
            _ => Err(UNAVAILABLE),
        }
    })
    .await
    .map_err(|_| UNAVAILABLE)??;
    let handle = wait_for_codex_control(state, id, launch)
        .await
        .ok_or(UNAVAILABLE)?;
    handle
        .wait_ready(STRUCTURED_PROMPT_CONTROL_WAIT)
        .await
        .map_err(|_| UNAVAILABLE)?;
    if !handle.shell_supported() {
        return Err(Some(UNSUPPORTED));
    }
    let thread =
        codex_app_server::guarded::Client::attached_thread(&record).map_err(|_| UNAVAILABLE)?;
    let _mutation = tmux_cache::Mutation(state.tmux_cache.clone());
    handle
        .shell(thread, script.to_owned())
        .await
        .map_err(|error| match error {
            Error::TargetChanged => Some(REPLACED),
            Error::InputBlocked => Some("codex-shell-input-blocked"),
            Error::Unavailable => Some(UNAVAILABLE),
            Error::Rejected => Some("codex-shell-rejected"),
            Error::OutcomeUnknown => None,
        })
}

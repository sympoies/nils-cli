//! Read the original native delivery channel without starting a new turn.
use super::*;

pub(super) fn not_delivered(
    state: &ServeState,
    record: &SessionRecord,
    original: &ResultRecord,
    claim: &store::Payload,
) -> bool {
    let context = &state.context;
    let Some(dispatch) = evidence::Native::load(context, &original.receipt, record, claim) else {
        return false;
    };
    let Some(dispatched_at) = dispatch.dispatch_time(context, &original.receipt) else {
        return false;
    };
    // The bridge may have written this prompt. Only its proof settles that.
    if dispatch.delivery.is_some()
        || original.native_confirmation.is_some()
        || !continuously_idle(context, record, dispatched_at)
    {
        return false;
    }
    let empty = if let Some(runtime) = crate::structured_runtime::for_record(record) {
        dispatch.agy_transcript.as_ref().is_some_and(|transcript| {
            runtime.readiness(context, record) == crate::structured_runtime::Readiness::Idle
                && transcript.is_current(record)
        })
    } else {
        dispatch
            .client_id
            .as_deref()
            .is_some_and(|client_id| codex_empty(state, record, client_id))
    };
    empty && continuously_idle(context, record, dispatched_at)
}

fn codex_empty(state: &ServeState, record: &SessionRecord, client_id: &str) -> bool {
    let target = format!("{}:0.0", record.tmux_session);
    let empty = || {
        crate::send_guard::capture_styled(
            &state.tmux_bin,
            &target,
            crate::PANE_OBSERVATION_COMMAND_TIMEOUT,
        )
        .and_then(|pane| crate::send_submit::exact_composer_input("codex", &pane))
        .is_some_and(|input| input.is_empty())
    };
    if !empty() {
        return false;
    }
    let Ok(_account) = codex_app_server::acquire_account_mutation_gate(&state.context, &record.id)
    else {
        return false;
    };
    if crate::codex_account::ensure_proxy_input_allowed(record).is_err() {
        return false;
    }
    let deadline = Instant::now() + crate::send_submit::HOLD_BUDGET;
    let Ok(mut client) = codex_app_server::guarded::Client::connect(record, deadline) else {
        return false;
    };
    let Ok(history) = client.idle_thread(true) else {
        return false;
    };
    history
        .pointer("/thread/turns")
        .and_then(Value::as_array)
        .is_some_and(|turns| {
            turns.iter().all(|turn| {
                turn["items"].as_array().is_some_and(|items| {
                    items.iter().all(|item| {
                        item["type"].as_str().is_some_and(|kind| {
                            kind != "userMessage"
                                || item["clientId"].as_str().is_some_and(|id| id != client_id)
                        })
                    })
                })
            })
        })
        && empty()
}

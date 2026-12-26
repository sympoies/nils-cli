//! The only shell entry is an authenticated owner POST. It claims one receipt
//! and hands the script to the session's own provider route.
use super::*;

const INVALID: &str = "invalid-shell-command";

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
    let (context, id) = (state.context.clone(), claim.receipt.session_id.clone());
    let codex = tokio::task::spawn_blocking(move || {
        load_session_record(&context, &id).is_ok_and(|record| record.agent == "codex")
    })
    .await
    .unwrap_or(false);
    if codex {
        codex_shell::start(state, claim, text, slot).await
    } else {
        agy_shell::start(state, claim, text, slot).await
    }
}

/// The script after `! `, or the refusal for text that is not one.
pub(super) fn script(text: &str) -> Result<&str, &'static str> {
    text.strip_prefix("! ")
        .filter(|script| {
            !script.trim().is_empty()
                && !structured_prompt_has_unsafe_control(script)
                && text.len() <= MAX_PROVIDER_PROMPT_BYTES
                && crate::agy::text_fits(text)
        })
        .ok_or(INVALID)
}

/// `Err(Some(code))` proves that nothing ran. `Err(None)` proves nothing.
pub(super) fn result(receipt: Receipt, ran: Result<(), Option<&'static str>>) -> ResultRecord {
    match ran {
        Ok(()) => {
            let mut result = ResultRecord::unknown(receipt);
            result.status = 200;
            result.receipt.outcome = Outcome::CommandDispatched;
            result.receipt.code = None;
            result.receipt.confirmation_diagnostic = None;
            result
        }
        Err(Some(code)) => waiting::refusal(receipt, code, if code == INVALID { 400 } else { 409 }),
        Err(None) => ResultRecord::unknown(receipt),
    }
}

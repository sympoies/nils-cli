//! Session delivery lookups and authenticated federation ingress.
use super::*;
use crate::coordination::remote;

pub(super) fn routes() -> Router<Arc<ServeState>> {
    Router::new()
        .route(
            "/coordination/messages/receive/v1",
            post(remote_receive_handler),
        )
        .route(
            "/coordination/messages/wake-status/v1",
            post(wake_status_handler),
        )
        .route(
            "/sessions/{id}/messages/{message_id}/delivery/v1",
            get(remote_delivery_handler),
        )
}

fn deny_ingress(state: &ServeState, headers: &HeaderMap) -> Option<Response> {
    if let Some(response) = deny_unauthorized(state, headers) {
        return Some(response);
    }
    let Some(config) = state.federation.as_ref() else {
        return Some(envelope_err(CliError::runtime(
            "remote-messaging-unavailable",
            "federation is disabled",
            None,
        )));
    };
    if !headers
        .get("X-Agent-Session-Relay-Token")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| constant_time_eq(v, &config.ingress_token))
    {
        return Some(envelope_err(crate::coordination::unauthorized()));
    }
    None
}

async fn wake_status_handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    body: Result<Json<remote::wake_status::Query>, JsonRejection>,
) -> Response {
    if let Some(response) = deny_ingress(&state, &headers) {
        return response;
    }
    let query = match coordination_json(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match tokio::task::spawn_blocking(move || {
        remote::wake_status::lookup(&state.context, &state.machine, query)
    })
    .await
    {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(error)) => envelope_err(error),
        Err(_) => join_err(),
    }
}

async fn remote_delivery_handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath((id, message)): AxPath<(String, String)>,
) -> Response {
    let token = match remote_session_token(&headers) {
        Ok(v) => v,
        Err(e) => return envelope_err(e),
    };
    let context = state.context.clone();
    let config = state.federation.clone();
    match tokio::task::spawn_blocking(move || {
        let mut value = remote::delivery(&context, &id, &token, &message)?;
        remote::wake_status::attach(config.as_ref(), &mut value);
        Ok(value)
    })
    .await
    {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(e)) => envelope_err(e),
        Err(_) => join_err(),
    }
}
async fn remote_receive_handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    body: Result<
        Json<crate::coordination::remote::Envelope<crate::coordination::remote::Origin>>,
        JsonRejection,
    >,
) -> Response {
    if let Some(response) = deny_ingress(&state, &headers) {
        return response;
    }
    let body = match coordination_json(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let context = state.context.clone();
    let machine = state.machine.clone();
    match tokio::task::spawn_blocking(move || {
        crate::coordination::remote::receive(&context, &machine, body)
    })
    .await
    {
        Ok(Ok(value)) => {
            state.coordination_notification_wake.notify_one();
            Json(value).into_response()
        }
        Ok(Err(e)) => envelope_err(e),
        Err(_) => join_err(),
    }
}

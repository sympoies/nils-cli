//! Journal the HTTP result even when authentication fails before dispatch.
use super::*;
use crate::lifecycle::Caller;

pub(super) async fn run(
    state: &ServeState,
    headers: &HeaderMap,
    id: &str,
    operation: &str,
    dispatch: impl Future<Output = Response>,
) -> Response {
    let (caller, before, response) = match deny_unauthorized(state, headers) {
        Some(denial) => (Caller::Unauthenticated, None, denial),
        None => {
            let caller = authenticated(state, headers);
            let before = load_session_record(&state.context, id).ok();
            (caller, before, dispatch.await)
        }
    };
    crate::lifecycle::response(caller, &state.context, id, operation, before, response).await
}

// Only the authenticated machine operator can attest these audit labels.
// They never confer authority or replace the authenticated principal.
pub(super) fn authenticated(state: &ServeState, headers: &HeaderMap) -> Caller<'static> {
    let label = |name: &str| {
        let mut values = headers.get_all(name).iter();
        let value = values.next()?.to_str().ok()?;
        (values.next().is_none()
            && !value.is_empty()
            && value.len() <= 64
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && Some(value) != state.token.as_deref()
            && Some(value) != state.attested_create_token.as_deref())
        .then(|| value.to_owned())
    };
    Caller::Serve {
        edge: label("x-agent-session-edge-principal"),
        end: label("x-agent-session-end-principal"),
    }
}

pub(super) async fn maintenance_action_handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    body: Result<Json<MaintenanceActionRequest>, JsonRejection>,
) -> Response {
    match body {
        Ok(Json(request)) if request.action.mutates_session_state() => {
            run(
                &state,
                &headers,
                &id,
                request.action.as_str(),
                execute_maintenance_action(state.clone(), id.clone(), request),
            )
            .await
        }
        other => {
            if let Some(resp) = deny_unauthorized(&state, &headers) {
                return resp;
            }
            match other {
                Ok(Json(request)) => execute_maintenance_action(state, id, request).await,
                Err(_) => envelope_err(CliError::usage(
                    "invalid-maintenance-action-request",
                    "maintenance action body does not match the versioned contract",
                    None,
                )),
            }
        }
    }
}

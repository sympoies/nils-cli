//! Journal the HTTP result even when authentication fails before dispatch.
use super::*;
use crate::lifecycle::Caller;

pub(super) async fn run(
    state: &ServeState,
    headers: &HeaderMap,
    id: &str,
    operation: &'static str,
    dispatch: impl Future<Output = Response> + Send + 'static,
) -> Response {
    if let Some(response) = deny_unauthorized(state, headers) {
        if let Some(error) = response.extensions().get::<CliError>() {
            state.refusals.submit(
                &state.context,
                refused_id(state, headers, id),
                operation,
                error,
            );
        }
        return response;
    }
    let context = state.context.clone();
    let caller = authenticated(state, headers);
    let id = id.to_owned();
    // Dropping the HTTP future detaches this task. The operation and its
    // journal write must have the same lifetime, even during blocking work.
    tokio::spawn(async move {
        let before = load_session_record(&context, &id).ok();
        let response = dispatch.await;
        crate::lifecycle::response(caller, &context, &id, operation, before, response).await
    })
    .await
    .unwrap_or_else(|_| join_err())
}

fn refused_id<'a>(state: &ServeState, headers: &HeaderMap, id: &'a str) -> &'a str {
    let bearer = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if id.len() > 128
        || crate::validate_id(id).is_err()
        || Some(id) == bearer
        || Some(id) == state.token.as_deref()
        || Some(id) == state.attested_create_token.as_deref()
    {
        "redacted"
    } else {
        id
    }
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

pub(super) async fn archive_handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    body: Result<Json<ArchiveBody>, JsonRejection>,
) -> Response {
    run(
        &state,
        &headers,
        &id,
        "archive",
        archive_handler_inner(State(state.clone()), AxPath(id.clone()), body),
    )
    .await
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

pub(super) async fn delete_handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    query: Result<Query<DeleteQuery>, QueryRejection>,
    body: Result<Bytes, axum::extract::rejection::BytesRejection>,
) -> Response {
    run(
        &state,
        &headers,
        &id,
        "delete",
        delete_handler_inner(State(state.clone()), AxPath(id.clone()), query, body),
    )
    .await
}

async fn delete_handler_inner(
    State(state): State<Arc<ServeState>>,
    AxPath(id): AxPath<String>,
    query: Result<Query<DeleteQuery>, QueryRejection>,
    body: Result<Bytes, axum::extract::rejection::BytesRejection>,
) -> Response {
    let Ok(Query(query)) = query else {
        return envelope_err(CliError::usage(
            "invalid-query",
            "delete accepts only orphan_children=true|false",
            None,
        ));
    };
    let request = match body
        .ok()
        .and_then(|bytes| crate::cli::DeleteRequest::from_body(&bytes))
    {
        Some(request) => request,
        None => {
            return envelope_err(CliError::usage(
                "invalid-json-body",
                "expected a delete request object",
                None,
            ));
        }
    };
    if let Err(error) = request.key() {
        return envelope_err(error);
    }
    let context = state.context.clone();
    let tmux = state.tmux_bin.clone();
    let delete_id = id.clone();
    let machine = state.machine.clone();
    let mutation = tmux_cache::Mutation(state.tmux_cache.clone());
    match tokio::task::spawn_blocking(move || {
        let _mutation = mutation;
        use crate::lifecycle::writer::close;
        let scope = close::enter(
            &context,
            &delete_id,
            request.key()?,
            true,
            close::Options {
                orphan_children: query.orphan_children,
                tmux: Some(&tmux),
                ..Default::default()
            },
        )?;
        if scope.complete {
            return Ok(None);
        }
        let _owner = if scope.active() {
            crate::lifecycle::ServeGuard::enter("delete")
        } else {
            crate::lifecycle::archived(&context, &delete_id, &tmux, "delete")
        };
        crate::delete_session_guarding_children(
            &context,
            &machine,
            &delete_id,
            tmux,
            query.orphan_children,
        )
        .map(Some)
    })
    .await
    {
        Ok(Ok(None)) => envelope_ok(
            json!({"machine":state.machine,"deleted":{"id":id,"deleted":true,"outcome":"Complete"}}),
        ),
        Ok(Ok(Some(result))) => {
            cleanup_deleted_session_registries(&state, &result.registry_fence).await;
            envelope_ok(json!({ "machine": state.machine, "deleted": result }))
        }
        Ok(Err(err)) => envelope_err(err),
        Err(_) => join_err(),
    }
}

pub(super) fn session_routes() -> Router<Arc<ServeState>> {
    Router::new()
        .route(
            "/sessions/{id}",
            patch(update_session_handler).delete(delete_handler),
        )
        .route("/sessions/{id}/lineage/parent/v1", post(parent_handler))
}

async fn parent_handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    body: Result<Json<crate::lineage::set_parent::Request>, JsonRejection>,
) -> Response {
    let context = state.context.clone();
    let child = id.clone();
    run(&state, &headers, &id, "lineage-set-parent", async move {
        let Ok(Json(request)) = body else {
            return envelope_err(CliError::usage(
                "invalid-json-body",
                "expected a parent change request",
                None,
            ));
        };
        match tokio::task::spawn_blocking(move || {
            crate::lineage::set_parent::serve(&context, &child, request)
        })
        .await
        {
            Ok(Ok(data)) => envelope_ok(data),
            Ok(Err(error)) => envelope_err(error),
            Err(_) => join_err(),
        }
    })
    .await
}

impl ArchiveBody {
    pub(super) fn lifecycle(
        &self,
        context: &CliContext,
        id: &str,
        tmux: &std::path::Path,
    ) -> Result<crate::lifecycle::writer::close::Scope, CliError> {
        use crate::lifecycle::writer::close;
        close::enter(
            context,
            id,
            self.request_id.as_deref(),
            true,
            close::Options {
                orphan_children: self.orphan_children,
                incarnation: Some(&self.expected_session_incarnation),
                archive: Some(self.starred),
                tmux: Some(tmux),
                ..Default::default()
            },
        )
    }
}

pub(super) fn history_creation(
    body: &[u8],
) -> Result<crate::lifecycle::writer::start::Creation, CliError> {
    #[derive(Default, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct HistoryStart {
        request_id: Option<String>,
        work_id: Option<String>,
        lifecycle_managed: Option<bool>,
    }

    let invalid = || CliError::usage("invalid-json-body", "invalid history start options", None);
    let options = if body.is_empty() {
        HistoryStart::default()
    } else {
        if body.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return Err(invalid());
        }
        Json::<HistoryStart>::from_bytes(body)
            .map_err(|_| invalid())?
            .0
    };
    if let Some(key) = &options.request_id {
        crate::coordination::console_start::check_operation_id(key)?;
    }
    Ok(crate::lifecycle::writer::start::Creation {
        serve: true,
        request_id: options.request_id,
        work_id: options.work_id,
        lifecycle_managed: options.lifecycle_managed,
        ..Default::default()
    })
}

pub(super) async fn history_resume_handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    body: Bytes,
) -> Response {
    lifecycle_request::run(
        &state,
        &headers,
        &id,
        "history-resume",
        history_resume_handler_inner(State(state.clone()), AxPath(id.clone()), body),
    )
    .await
}

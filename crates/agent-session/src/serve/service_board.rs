//! Loopback-only service board route, admitted by mailbox service credentials.
use super::*;
use crate::coordination::service;
use axum::http::request::Parts;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryArgs {
    service_id: String,
    service_generation: String,
    state: Option<String>,
    since: Option<String>,
    repo: Option<String>,
    machine: Option<String>,
    root: Option<String>,
}

pub(super) fn routes() -> Router<Arc<ServeState>> {
    Router::new().route(crate::board::service::ROUTE, get(board))
}

async fn board(
    State(state): State<Arc<ServeState>>,
    parts: Parts,
    query: Result<Query<QueryArgs>, QueryRejection>,
) -> Response {
    if !crate::activity_ingress::from_loopback_peer(&parts) {
        return envelope_err(crate::board::service::unauthorized());
    }
    let args = match coordination_query(query) {
        Ok(args) => args,
        Err(response) => return response,
    };
    let token = match remote_session_token(&parts.headers) {
        Ok(token) => token,
        Err(_) => return envelope_err(crate::board::service::unauthorized()),
    };
    let permit = match state.mailbox_service_workers.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            return envelope_err(CliError::unavailable(
                "coordination-unavailable",
                "mailbox service workers are busy",
                None,
            ));
        }
    };
    let owner = state.clone();
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut forbidden: Vec<&str> = owner.token.as_deref().into_iter().collect();
        if let Some(config) = &owner.federation {
            forbidden.extend([config.token.as_str(), config.ingress_token.as_str()]);
        }
        service::authenticate_inbox(
            owner.service_files.mailbox.as_deref(),
            &args.service_id,
            &args.service_generation,
            &token,
            &forbidden,
        )
        .map_err(|error| {
            if error.code() == "mailbox-service-unauthorized" {
                crate::board::service::unauthorized()
            } else {
                error
            }
        })?;
        if !owner.board {
            return Err(CliError::unavailable(
                "board-relay-unavailable",
                "the service board relay is unavailable",
                None,
            ));
        }
        let filters = [
            ("state", args.state),
            ("since", args.since),
            ("repo", args.repo),
            ("machine", args.machine),
            ("root", args.root),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k.to_string(), v)))
        .collect::<Vec<_>>();
        crate::board::service::forward(
            owner.federation.as_ref(),
            &args.service_id,
            &args.service_generation,
            &filters,
        )
    })
    .await
    {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(error)) => envelope_err(error),
        Err(_) => join_err(),
    }
}

use super::*;
use provider_history::history_images::audio::{AudioReadError, Refusal};

pub(super) fn routes() -> Router<Arc<ServeState>> {
    Router::new().route(
        "/history/sessions/{id}/audio/{audio_id}",
        get(audio_handler),
    )
}

async fn audio_handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    path: Result<AxPath<(String, String)>, axum::extract::rejection::PathRejection>,
) -> Response {
    if let Some(response) = deny_unauthorized(&state, &headers) {
        return response;
    }
    let catalog = state.history_catalog.clone();
    let result = if let Ok(AxPath((history, id))) = path {
        match tokio::task::spawn_blocking(move || catalog.audio(&history, &id)).await {
            Ok(result) => result,
            Err(_) => return join_err(),
        }
    } else {
        Err(AudioReadError::Unknown)
    };
    let known_user = !matches!(result, Err(AudioReadError::Unknown));
    let mut response = match result {
        Ok(audio) => {
            let mut response = ([(CONTENT_TYPE, audio.mime)], audio.bytes).into_response();
            response
                .headers_mut()
                .insert("content-disposition", "inline".parse().unwrap());
            response
        }
        Err(AudioReadError::Unknown) => refusal(Refusal::NotFound),
        Err(AudioReadError::User(error)) => refusal(error),
    };
    let headers = response.headers_mut();
    if known_user {
        headers.insert("x-history-audio-role", "user".parse().unwrap());
    }
    headers.insert("cache-control", "private, no-store".parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    response
}

fn refusal(error: Refusal) -> Response {
    let reason = match error {
        Refusal::NotFound | Refusal::Deleted => {
            let (code, message) = if matches!(error, Refusal::Deleted) {
                ("history-audio-deleted", "Audio deleted")
            } else {
                ("history-audio-not-found", "Audio not found")
            };
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok":false,"error":{"code":code,"message":message}})),
            )
                .into_response();
        }
        Refusal::Outside => "outside-allowed-roots",
        Refusal::Unsupported => "unsupported-type",
        Refusal::TooLarge => "too-large",
        Refusal::Changed => "source-changed",
    };
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"ok":false,"error":{
            "code":"history-audio-unavailable","reason":reason,"message":"Audio unavailable"
        }})),
    )
        .into_response()
}

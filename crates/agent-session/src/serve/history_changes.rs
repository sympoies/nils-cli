use super::*;
use crate::provider_history::history_images::messages::changes::{ChangeWatch, WatchError};
use axum::Extension;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::stream;
use std::convert::Infallible;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const STREAM_LIMIT: usize = 64;
const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

pub(super) fn routes() -> Router<Arc<ServeState>> {
    Router::new()
        .route("/history/sessions/{id}/events/v1", get(subscribe))
        .layer(Extension(Arc::new(Semaphore::new(STREAM_LIMIT))))
}

async fn subscribe(
    State(state): State<Arc<ServeState>>,
    Extension(slots): Extension<Arc<Semaphore>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
) -> Response {
    if let Some(response) = deny_unauthorized(&state, &headers) {
        return response;
    }
    let Ok(permit) = slots.try_acquire_owned() else {
        return status_json(
            StatusCode::TOO_MANY_REQUESTS,
            "history-change-capacity",
            "history change stream capacity reached",
        );
    };
    let permit = Arc::new(permit);
    let admission = Arc::clone(&permit);
    let catalog = Arc::clone(&state.history_catalog);
    let lookup_id = id.clone();
    let watch = match tokio::task::spawn_blocking(move || {
        let _admission = admission;
        catalog.watch_changes(&lookup_id)
    })
    .await
    {
        Ok(Ok(watch)) => watch,
        Ok(Err(WatchError::History(error))) => return history_error_response(error),
        Ok(Err(WatchError::Unsupported)) => {
            return status_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "history-change-unsupported",
                "history change streams are unavailable for this provider",
            );
        }
        Err(_) => return join_err(),
    };
    let subscriber = Subscriber {
        catalog: Arc::clone(&state.history_catalog),
        watch,
        history_id: id,
        connection: uuid::Uuid::new_v4(),
        revision: 0,
        _permit: permit,
    };
    // Last-Event-ID is advisory. Each connection starts with a fresh sync,
    // so it can recover even if the previous daemon or stream no longer exists.
    let events = stream::unfold(subscriber, Subscriber::next);
    (
        [(CACHE_CONTROL, "private, no-store")],
        Sse::new(events).keep_alive(
            KeepAlive::new()
                .interval(HEARTBEAT_INTERVAL)
                .text("keep-alive"),
        ),
    )
        .into_response()
}

struct Subscriber {
    catalog: Arc<HistoryCatalog>,
    watch: ChangeWatch,
    history_id: String,
    connection: uuid::Uuid,
    revision: u64,
    // A probe holds this slot even if the HTTP body is dropped while the
    // blocking task is running. Dropping the body schedules no further work.
    _permit: Arc<OwnedSemaphorePermit>,
}

impl Subscriber {
    async fn next(mut self) -> Option<(Result<Event, Infallible>, Self)> {
        let kind = if self.revision == 0 {
            "sync"
        } else {
            loop {
                tokio::time::sleep(SAMPLE_INTERVAL).await;
                let (subscriber, changed) = tokio::task::spawn_blocking(move || {
                    let changed = self.watch.sample(&self.catalog, &self.history_id);
                    (self, changed)
                })
                .await
                .ok()?;
                self = subscriber;
                if changed? {
                    break "changed";
                }
            }
        };
        self.revision += 1;
        let event = Event::default()
            .event("history-change")
            .id(format!("{}:{}", self.connection, self.revision))
            .data(
                json!({
                    "schema_version": "agent-session.history-change.v1",
                    "history_id": self.history_id,
                    "kind": kind,
                })
                .to_string(),
            );
        Some((Ok(event), self))
    }
}

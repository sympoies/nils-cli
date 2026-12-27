//! One completion per routed request, including rejections and the fallback.
use axum::Router;
use axum::body::{Body, HttpBody};
use axum::extract::{MatchedPath, Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::Response;
use futures_util::TryStreamExt;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use tokio::sync::mpsc::{self, Sender};

pub(super) fn install(routes: Router) -> Router {
    static WRITER: OnceLock<Sender<String>> = OnceLock::new();
    routes.layer(from_fn_with_state(
        WRITER.get_or_init(writer).clone(),
        record,
    ))
}

fn writer() -> Sender<String> {
    let (tx, mut rx) = mpsc::channel::<String>(1024);
    // A stalled write must not hold Rust's stderr lock across other diagnostics.
    if let Ok(fd) = io::stderr().as_fd().try_clone_to_owned() {
        let _ = std::thread::Builder::new()
            .name("serve-log".into())
            .spawn(move || {
                let mut file = File::from(fd);
                while let Some(line) = rx.blocking_recv() {
                    let _ = file.write_all(line.as_bytes());
                }
            });
    }
    tx
}

// The middleware owns this until a response exists. Event bodies and WebSocket
// callbacks keep it alive through close, including cancellation and failed upgrades.
pub(super) struct Completion {
    tx: Sender<String>,
    start: Instant,
    method: &'static str,
    route: Option<MatchedPath>,
    status: OnceLock<StatusCode>,
    bytes: AtomicU64,
}

impl Drop for Completion {
    fn drop(&mut self) {
        let route = self.route.as_ref().map_or("-", MatchedPath::as_str);
        let (status, bytes) = match self.status.get() {
            Some(status) => (
                status.as_str(),
                self.bytes.load(Ordering::Relaxed).to_string(),
            ),
            None => ("-", "-".to_owned()),
        };
        let _ = self.tx.try_send(format!(
            "method={} route={route} status={status} bytes={bytes} duration_ms={}\n",
            self.method,
            self.start.elapsed().as_millis()
        ));
    }
}

async fn record(State(tx): State<Sender<String>>, mut request: Request, next: Next) -> Response {
    let completion = Arc::new(Completion {
        tx,
        start: Instant::now(),
        method: match *request.method() {
            Method::GET => "GET",
            Method::HEAD => "HEAD",
            Method::POST => "POST",
            Method::PUT => "PUT",
            Method::DELETE => "DELETE",
            Method::CONNECT => "CONNECT",
            Method::OPTIONS => "OPTIONS",
            Method::TRACE => "TRACE",
            Method::PATCH => "PATCH",
            _ => "-",
        },
        route: request.extensions().get::<MatchedPath>().cloned(),
        status: OnceLock::new(),
        bytes: AtomicU64::new(0),
    });
    request.extensions_mut().insert(completion.clone());
    let response = next.run(request).await;
    let _ = completion.status.set(response.status());
    if completion.method == "HEAD" {
        return response;
    }
    if let Some(size) = response.body().size_hint().exact() {
        completion.bytes.store(size, Ordering::Relaxed);
        return response;
    }
    // The two event streams have no size hint. Count data as it is polled,
    // without buffering events or assuming that the client consumed them.
    response.map(|body| {
        Body::from_stream(body.into_data_stream().inspect_ok(move |data| {
            completion
                .bytes
                .fetch_add(data.len() as u64, Ordering::Relaxed);
        }))
    })
}

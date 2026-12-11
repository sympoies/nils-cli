use super::*;
use axum::body::BodyDataStream;
use axum::http::Request;
use futures_util::StreamExt;
use pretty_assertions::{assert_eq, assert_ne};
use std::collections::HashSet;
use std::io::Write;
use tower::ServiceExt;

const TOKEN: &str = "fixture-bearer";
const SESSION: &str = "a0000000-0000-4000-8000-000000000001";
const TIME: &str = "2026-01-02T03:04:05Z";

struct Fixture {
    temp: tempfile::TempDir,
    app: Router,
    file: PathBuf,
    history: String,
    provider: &'static str,
}

impl Fixture {
    fn new(provider: &'static str, token: Option<&str>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("history");
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        let file = project.join(format!("{SESSION}.jsonl"));
        let mut state =
            super::super::tests::state(temp.path(), token, PathBuf::from("/unused-tmux"));
        Arc::get_mut(&mut state).unwrap().history_catalog = Arc::new(HistoryCatalog::new(
            vec![HistorySource {
                provider: provider.into(),
                agent_profile: Some("fixture-profile".into()),
                root,
            }],
            provider_history::archive_root(temp.path()),
            provider_history::star_root(temp.path()),
        ));
        let fixture = Self {
            temp,
            app: super::super::router(state),
            history: provider_history::stable_history_id(
                provider,
                Some("fixture-profile"),
                SESSION,
            ),
            file,
            provider,
        };
        fs::write(&fixture.file, fixture.transcript(1, "initial")).unwrap();
        fixture
    }

    fn transcript(&self, number: u32, text: &str) -> String {
        let metadata = if self.provider == "codex" {
            format!(
                "{}\n",
                json!({"type":"session_meta","payload":{
                    "id":SESSION,"cwd":"/fixture","source":"cli","timestamp":TIME
                }})
            )
        } else {
            String::new()
        };
        format!("{metadata}{}\n", self.row(number, text))
    }

    fn row(&self, number: u32, text: &str) -> Value {
        if self.provider == "claude" {
            json!({
                "type":"user","sessionId":SESSION,"cwd":"/fixture","timestamp":TIME,
                "uuid":format!("b0000000-0000-4000-8000-{number:012}"),
                "message":{"role":"user","content":text}
            })
        } else {
            json!({"type":"response_item","timestamp":TIME,"payload":{
                "type":"message","role":"user","content":[{"type":"input_text","text":text}]
            }})
        }
    }

    fn append(&self, fragment: &str) {
        fs::OpenOptions::new()
            .append(true)
            .open(&self.file)
            .unwrap()
            .write_all(fragment.as_bytes())
            .unwrap();
    }

    async fn events(&self, history: &str, token: Option<&str>, cursor: Option<&str>) -> Response {
        let mut request = Request::get(format!("/history/sessions/{history}/events/v1"));
        if let Some(token) = token {
            request = request.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Some(cursor) = cursor {
            request = request.header("last-event-id", cursor);
        }
        self.app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn subscribe(&self, cursor: Option<&str>) -> BodyDataStream {
        let response = self.events(&self.history, Some(TOKEN), cursor).await;
        assert_eq!(response.status(), StatusCode::OK, "history SSE must open");
        assert_eq!(response.headers()[CONTENT_TYPE], "text/event-stream");
        assert_eq!(response.headers()[CACHE_CONTROL], "private, no-store");
        response.into_body().into_data_stream()
    }

    async fn latest(&self, limit: usize) -> Vec<String> {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::get(format!(
                    "/history/sessions/{}/messages?direction=latest&limit={limit}",
                    self.history,
                ))
                .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let value = json_body(response).await;
        let messages = value["data"]["messages"].as_array().unwrap();
        let ids: HashSet<_> = messages
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids.len(), messages.len(), "latest window has unique IDs");
        messages
            .iter()
            .map(|row| row["text"].as_str().unwrap().to_owned())
            .collect()
    }
}

async fn json_body(response: Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn event(body: &mut BodyDataStream, history: &str, kind: &str) -> String {
    let bytes = tokio::time::timeout(Duration::from_secs(3), body.next())
        .await
        .expect("history event timed out")
        .expect("history stream ended")
        .unwrap();
    let frame = std::str::from_utf8(&bytes).unwrap();
    let mut event = None;
    let mut cursor = None;
    let mut data = None;
    for line in frame.lines() {
        if let Some(name) = line.strip_prefix("event: ") {
            event = Some(name);
        }
        if let Some(id) = line.strip_prefix("id: ") {
            cursor = Some(id);
        }
        if let Some(payload) = line.strip_prefix("data: ") {
            data = Some(serde_json::from_str::<Value>(payload).unwrap());
        }
    }
    assert_eq!(event, Some("history-change"));
    assert_eq!(
        data.unwrap(),
        json!({"schema_version":"agent-session.history-change.v1","history_id":history,"kind":kind})
    );
    cursor.filter(|id| !id.is_empty()).unwrap().to_owned()
}

#[tokio::test]
async fn history_events_require_bearer_before_exact_identity_lookup() {
    let fixture = Fixture::new("claude", Some(TOKEN));
    for (id, token, status, code) in [
        (SESSION, None, StatusCode::UNAUTHORIZED, "unauthorized"),
        (
            &fixture.history,
            Some("wrong"),
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        ),
        (
            SESSION,
            Some(TOKEN),
            StatusCode::NOT_FOUND,
            "history-session-not-found",
        ),
        (
            &provider_history::stable_history_id("claude", Some("other-profile"), SESSION),
            Some(TOKEN),
            StatusCode::NOT_FOUND,
            "history-session-not-found",
        ),
    ] {
        let response = fixture.events(id, token, None).await;
        assert_eq!(response.status(), status, "history SSE status for {code}");
        assert_eq!(json_body(response).await["error"]["code"], code);
    }
    let disabled = Fixture::new("claude", None);
    let response = disabled.events(&disabled.history, Some(TOKEN), None).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        json_body(response).await["error"]["code"],
        "token-not-configured"
    );
    event(&mut fixture.subscribe(None).await, &fixture.history, "sync").await;
}

#[tokio::test]
async fn history_events_reconcile_complete_rows_and_recover_after_disconnect() {
    for provider in ["claude", "codex"] {
        let fixture = Fixture::new(provider, Some(TOKEN));
        let mut body = fixture.subscribe(None).await;
        let first = event(&mut body, &fixture.history, "sync").await;
        assert_eq!(fixture.latest(3).await, ["initial"]);

        fixture.append(&fixture.row(2, "complete after newline").to_string());
        assert!(
            tokio::time::timeout(Duration::from_millis(350), body.next())
                .await
                .is_err()
        );
        fixture.append("\n");
        let changed = event(&mut body, &fixture.history, "changed").await;
        assert_ne!(changed, first);
        assert_eq!(
            fixture.latest(3).await,
            ["initial", "complete after newline"]
        );

        for number in 3..=4 {
            fixture.append(&format!(
                "{}\n",
                fixture.row(number, &format!("row {number}"))
            ));
        }
        event(&mut body, &fixture.history, "changed").await;
        assert_eq!(
            fixture.latest(3).await,
            ["complete after newline", "row 3", "row 4"]
        );
        drop(body);

        fixture.append(&format!("{}\n", fixture.row(5, "written offline")));
        let mut reconnected = fixture.subscribe(Some(&changed)).await;
        assert_ne!(
            event(&mut reconnected, &fixture.history, "sync").await,
            changed
        );
        assert_eq!(
            fixture.latest(3).await,
            ["row 3", "row 4", "written offline"]
        );
    }
}

#[tokio::test]
async fn history_events_follow_replacement_rotation_and_truncation() {
    for provider in ["claude", "codex"] {
        let fixture = Fixture::new(provider, Some(TOKEN));
        let mut body = fixture.subscribe(None).await;
        event(&mut body, &fixture.history, "sync").await;

        let compacted = fixture.temp.path().join("compacted.jsonl");
        fs::write(&compacted, fixture.transcript(2, "replacement")).unwrap();
        fs::rename(compacted, &fixture.file).unwrap();
        event(&mut body, &fixture.history, "changed").await;
        assert_eq!(fixture.latest(3).await, ["replacement"]);

        let rotated = fixture.file.parent().unwrap().with_file_name("rotated");
        fs::create_dir(&rotated).unwrap();
        let path = rotated.join(fixture.file.file_name().unwrap());
        fs::rename(&fixture.file, &path).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(format!("{}\n", fixture.row(3, "rotated write")).as_bytes())
            .unwrap();
        event(&mut body, &fixture.history, "changed").await;
        assert_eq!(fixture.latest(3).await, ["replacement", "rotated write"]);

        fs::write(&path, fixture.transcript(4, "short")).unwrap();
        let cursor = event(&mut body, &fixture.history, "changed").await;
        assert_eq!(fixture.latest(3).await, ["short"]);
        drop(body);

        fs::rename(&path, &fixture.file).unwrap();
        fixture.append(&format!("{}\n", fixture.row(5, "rotated offline")));
        let mut reconnected = fixture.subscribe(Some(&cursor)).await;
        event(&mut reconnected, &fixture.history, "sync").await;
        assert_eq!(fixture.latest(3).await, ["short", "rotated offline"]);
    }
}

#[tokio::test]
async fn history_events_release_capacity_when_the_body_is_dropped() {
    let fixture = Fixture::new("codex", Some(TOKEN));
    let mut streams = Vec::new();
    for _ in 0..64 {
        streams.push(fixture.subscribe(None).await);
    }
    let response = fixture.events(&fixture.history, Some(TOKEN), None).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        json_body(response).await["error"]["code"],
        "history-change-capacity"
    );
    drop(streams);
    event(&mut fixture.subscribe(None).await, &fixture.history, "sync").await;
}

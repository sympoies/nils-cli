use super::*;
use axum::http::Request;
use pretty_assertions::{assert_eq, assert_ne};
use std::io::Write;
use tower::ServiceExt;

const TOKEN: &str = "fixture-bearer";
const ID: &str = "a0000000-0000-4000-8000-000000000001";
const OTHER: &str = "a0000000-0000-4000-8000-000000000002";
const UNBOUND: &str = "a0000000-0000-4000-8000-000000000003";
const TIME: &str = "2026-01-02T03:04:05Z";

struct Fixture {
    temp: tempfile::TempDir,
    root: PathBuf,
    registry: PathBuf,
    app: Router,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".gemini/antigravity-cli");
        let mut state =
            super::super::tests::state(temp.path(), Some(TOKEN), PathBuf::from("/unused-tmux"));
        let registry = state.context.state_dir.clone();
        let catalog = HistoryCatalog::new(
            Vec::new(),
            provider_history::archive_root(&registry),
            provider_history::star_root(&registry),
        )
        .with_session_state_dir(registry.clone());
        Arc::get_mut(&mut state).unwrap().history_catalog = Arc::new(catalog);
        let fixture = Self {
            temp,
            root,
            registry,
            app: super::super::router(state),
        };
        fixture.bind("managed-agy", ID);
        fixture.bind("other-agy", OTHER);
        fixture
    }

    fn bind(&self, session: &str, provider_id: &str) {
        let dir = self.registry.join("sessions").join(session);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("session.json"),
            json!({
                "schema_version": crate::SESSION_DOCUMENT_VERSION,
                "id": session,
                "agent": "agy",
                "mode": "terminal",
                "cwd": "/fixture/work",
                "tmux_session": session,
                "created_at": TIME,
                "updated_at": TIME,
                "runtime": {
                    "kind": "tmux",
                    "tmux_session": session,
                    "generation": 1,
                    "started_at": TIME,
                    "launch_id": "fixture-launch",
                    "agy_acp_home": self.temp.path()
                },
                "provider_resume": {
                    "provider": "agy",
                    "session_id": provider_id,
                    "captured_at": TIME,
                    "capture_method": "agy-acp-session-new",
                    "resume_args": []
                }
            })
            .to_string(),
        )
        .unwrap();
    }

    fn write(&self, id: &str, contents: &str) -> PathBuf {
        let file = self
            .root
            .join("brain")
            .join(id)
            .join(".system_generated/logs/transcript.jsonl");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, contents).unwrap();
        file
    }

    async fn request(&self, uri: &str, authenticated: bool) -> (StatusCode, Value) {
        let mut request = Request::get(uri);
        if authenticated {
            request = request.header(AUTHORIZATION, format!("Bearer {TOKEN}"));
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn messages(&self, id: &str, query: &str) -> (StatusCode, Value) {
        let history = provider_history::stable_history_id("agy", None, id);
        self.request(
            &format!("/history/sessions/{history}/messages?{query}"),
            true,
        )
        .await
    }

    async fn page(&self, id: &str, query: &str) -> Value {
        let (status, response) = self.messages(id, query).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "bound agy history must be readable for {query}"
        );
        response["data"].clone()
    }
}

fn row(kind: &str, source: &str, content: &str) -> Value {
    json!({
        "step_index": 4,
        "type": kind,
        "source": source,
        "status": "DONE",
        "created_at": TIME,
        "content": content,
    })
}

fn user(content: &str) -> Value {
    row(
        "USER_INPUT",
        "USER_EXPLICIT",
        &format!("<USER_REQUEST>\n{content}\n</USER_REQUEST>"),
    )
}

fn assistant(content: &str) -> Value {
    row("PLANNER_RESPONSE", "MODEL", content)
}

fn pair() -> String {
    format!(
        "{}\n{}\n",
        user("first question"),
        assistant("first answer")
    )
}

#[tokio::test]
async fn agy_transcript_projects_duplicate_step_indices_in_all_page_directions() {
    let fixture = Fixture::new();
    fixture.write(ID, &pair());
    let first = fixture.page(ID, "limit=1&parts=v1").await;
    let forward = format!(
        "limit=1&parts=v1&cursor={}",
        first["next_cursor"].as_str().unwrap()
    );
    let second = fixture.page(ID, &forward).await;
    let prompt = &first["messages"][0];
    let answer = &second["messages"][0];
    assert_eq!(prompt["role"], "user");
    assert_eq!(prompt["text"], "first question");
    assert_eq!(answer["role"], "assistant");
    assert_eq!(answer["text"], "first answer");
    assert_eq!(answer["timestamp"], TIME);
    assert_eq!(prompt["parts"][0]["kind"], "text");
    assert_eq!(prompt["parts"][0]["text"], prompt["text"]);
    assert_ne!(prompt["id"], answer["id"]);

    let latest = fixture.page(ID, "direction=latest&limit=1&parts=v1").await;
    assert_eq!(&latest["messages"][0], answer);
    let older = format!(
        "direction=older&limit=1&parts=v1&cursor={}",
        latest["older_cursor"].as_str().unwrap()
    );
    assert_eq!(&fixture.page(ID, &older).await["messages"][0], prompt);
}

#[tokio::test]
async fn agy_transcript_refuses_wrong_identity() {
    let fixture = Fixture::new();
    fixture.write(ID, &pair());
    fixture.write(OTHER, &pair());
    fixture.write(UNBOUND, &pair());
    assert_eq!(fixture.messages(UNBOUND, "").await.0, StatusCode::NOT_FOUND);
    let page = fixture.page(ID, "limit=1").await;
    let cursor = page["next_cursor"].as_str().unwrap();
    let (status, response) = fixture.messages(OTHER, &format!("cursor={cursor}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(response["error"]["code"], "invalid-history-cursor");

    let path = fixture.registry.join("sessions/managed-agy/session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["id"] = json!("wrong-registry-id");
    fs::write(path, record.to_string()).unwrap();
    assert_eq!(fixture.messages(ID, "").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn agy_transcript_refuses_unsafe_path() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let file = fixture.write(ID, &format!("{}\n", user("outside-canary")));
    let outside = fixture.temp.path().join("outside.jsonl");
    fs::rename(&file, &outside).unwrap();
    symlink(&outside, &file).unwrap();
    let (status, response) = fixture.messages(ID, "").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!response.to_string().contains("outside-canary"));
    fs::remove_file(&file).unwrap();

    let parent = file.parent().unwrap();
    let directory = fixture.temp.path().join("outside-directory");
    fs::rename(parent, &directory).unwrap();
    fs::rename(outside, directory.join(file.file_name().unwrap())).unwrap();
    symlink(&directory, parent).unwrap();
    assert_eq!(
        fixture.messages(ID, "").await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    fs::remove_file(parent).unwrap();
    fs::create_dir(parent).unwrap();
    fs::create_dir(file).unwrap();
    assert_eq!(
        fixture.messages(ID, "").await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

#[tokio::test]
async fn agy_transcript_leaves_partial_row_outside_cursor() {
    let fixture = Fixture::new();
    let file = fixture.write(ID, pair().trim_end());
    let page = fixture.page(ID, "").await;
    assert_eq!(page["messages"].as_array().unwrap().len(), 1);
    let checkpoint = page["next_cursor"].as_str().unwrap();
    let latest = fixture.page(ID, "direction=latest").await;
    assert_eq!(latest["messages"], page["messages"]);

    fs::OpenOptions::new()
        .append(true)
        .open(file)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    let next = fixture.page(ID, &format!("cursor={checkpoint}")).await;
    assert_eq!(next["messages"].as_array().unwrap().len(), 1);
    assert_eq!(next["messages"][0]["text"], "first answer");
}

#[tokio::test]
async fn agy_transcript_refuses_replaced_and_truncated_cursors() {
    let fixture = Fixture::new();
    let path = fixture.write(ID, &pair());
    let page = fixture.page(ID, "limit=1").await;
    let latest = fixture.page(ID, "direction=latest&limit=1").await;
    let forward = format!("cursor={}", page["next_cursor"].as_str().unwrap());
    let older = format!(
        "direction=older&cursor={}",
        latest["older_cursor"].as_str().unwrap()
    );

    fs::write(&path, format!("{}\n", user("first question"))).unwrap();
    assert_eq!(
        fixture.messages(ID, &forward).await.0,
        StatusCode::BAD_REQUEST
    );
    fs::rename(&path, path.with_extension("previous")).unwrap();
    fs::write(&path, pair()).unwrap();
    assert_eq!(
        fixture.messages(ID, &forward).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        fixture.messages(ID, &older).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn agy_transcript_privacy_canaries_stay_outside_the_projection() {
    let fixture = Fixture::new();
    let mut visible = assistant("visible answer");
    visible["thinking"] = json!("private-thinking");
    visible["tool_calls"] =
        json!([{"command":"private-command","args":"private-args","result":"private-result"}]);
    visible["attachment_path"] = json!("/fixture/private-attachment");
    visible["account"] = json!("private-account");
    visible["model"] = json!("private-model");
    let mut canceled = assistant("private-canceled");
    canceled["status"] = json!("CANCELED");
    let mut running = assistant("private-running");
    running["status"] = json!("RUNNING");
    let mut prompt = user("visible prompt");
    prompt["content"] = json!(
        "<ADDITIONAL_METADATA>\n<USER_REQUEST>private-metadata</USER_REQUEST>\n</ADDITIONAL_METADATA>\n<USER_REQUEST>\nvisible prompt\n</USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nprivate-settings\n</USER_SETTINGS_CHANGE>"
    );
    prompt["created_at"] = json!(format!("{TIME}[private-zone]"));
    let mut tool_only = assistant("unused");
    tool_only.as_object_mut().unwrap().remove("content");
    tool_only["tool_calls"] = visible["tool_calls"].clone();
    let mut unsupported = user("unused");
    unsupported["content"] = json!({"text":"private-unsupported"});
    let wake = user(
        "<!-- agent-notice:v1 kind=mailbox.wake source=agent-session -->\n\nprivate-wake-envelope",
    );
    fixture.write(
        ID,
        &format!(
            "{}\n{}\n{}\n{canceled}\n{running}\n{wake}\n{tool_only}\n{prompt}\n{visible}\n{unsupported}\n{{invalid private-json}}\n",
            row("GENERIC", "MODEL", "private-tool-step"),
            row("SYSTEM_MESSAGE", "SYSTEM", "private-system-step"),
            row("USER_INPUT", "SYSTEM", "private-wake"),
        ),
    );
    let page = fixture.page(ID, "parts=v1").await;
    assert_eq!(page["messages"].as_array().unwrap().len(), 3);
    assert_eq!(page["messages"][0]["text"], "visible prompt");
    assert_eq!(page["messages"][1]["text"], "visible answer");
    assert_eq!(page["messages"][2]["role"], "notice");
    assert_eq!(page["messages"][2]["parts"][0]["kind"], "notice");
    assert!(!page.to_string().contains("private-"));

    let (status, list) = fixture
        .request("/history/sessions?provider=agy", true)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["data"]["sessions"].as_array().unwrap().len(), 1);
    assert!(!list.to_string().contains("visible prompt"));
    assert!(!list.to_string().contains("visible answer"));
    assert!(!list.to_string().contains("private-"));

    let history = provider_history::stable_history_id("agy", None, ID);
    let (status, denied) = fixture
        .request(&format!("/history/sessions/{history}/messages"), false)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!denied.to_string().contains("visible"));
    assert!(!denied.to_string().contains("private-"));
}

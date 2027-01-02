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
    catalog: Arc<HistoryCatalog>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".gemini/antigravity-cli");
        let mut state =
            super::super::tests::state(temp.path(), Some(TOKEN), temp.path().join("unused-tmux"));
        let registry = state.context.state_dir.clone();
        let catalog = HistoryCatalog::new(
            Vec::new(),
            provider_history::archive_root(&registry),
            provider_history::star_root(&registry),
        )
        .with_session_state_dir(registry.clone());
        let catalog = Arc::new(catalog);
        Arc::get_mut(&mut state).unwrap().history_catalog = Arc::clone(&catalog);
        let fixture = Self {
            temp,
            root,
            registry,
            app: super::super::router(state),
            catalog,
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
            .join(".system_generated/logs/transcript_full.jsonl");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, contents).unwrap();
        file
    }

    fn archivable() -> Self {
        let fixture = Self::new();
        let path = fixture.registry.join("sessions/managed-agy/session.json");
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["tmux_runtime_never_launched"] = json!("fixture-launch");
        // The stopped bridge and provider have distinct, absent process identities.
        record["runtime"]["agy_acp_processes"] = json!({
            "launch_id": "fixture-launch",
            "processes": {
                "bridge": {"pid": i32::MAX - 1, "start_time": 1},
                "child": {"pid": i32::MAX, "start_time": 2}
            }
        });
        record["title"] = json!("Saved question");
        record["runtime"]["agent_profile"] = json!("fixture-profile");
        fs::write(path, record.to_string()).unwrap();
        fixture
    }

    async fn archive(&self) -> Value {
        let tmux = self.temp.path().join("unused-tmux");
        let _probe =
            crate::tmux_probe_fixture::install(&tmux, crate::tmux_probe_fixture::Probe::Stopped);
        let request = Request::post("/sessions/managed-agy/archive")
            .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"expected_session_incarnation": "fixture-launch"}).to_string(),
            ))
            .unwrap();
        let (status, body) = self.send(request).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["data"]["archived"].clone()
    }

    async fn request(&self, uri: &str, authenticated: bool) -> (StatusCode, Value) {
        let mut request = Request::get(uri);
        if authenticated {
            request = request.header(AUTHORIZATION, format!("Bearer {TOKEN}"));
        }
        self.send(request.body(Body::empty()).unwrap()).await
    }

    async fn send(&self, request: Request<Body>) -> (StatusCode, Value) {
        let response = self.app.clone().oneshot(request).await.unwrap();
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

async fn exact_sessions(fixture: &Fixture, id: &str, filter: &str) -> Vec<Value> {
    let uri = format!("/history/sessions?q={id}&limit=50{filter}");
    let (status, body) = fixture.request(&uri, true).await;
    assert_eq!(status, StatusCode::OK);
    body["data"]["sessions"].as_array().unwrap().clone()
}

async fn assert_first_turn(filter: &str) {
    let fixture = Fixture::new();
    assert!(exact_sessions(&fixture, ID, filter).await.is_empty());
    fixture.write(ID, &pair());
    let start = std::time::Instant::now();
    let sessions = exact_sessions(&fixture, ID, filter).await;
    assert_eq!(sessions.len(), 1, "expected the first bound agy turn");
    assert_eq!(sessions[0]["provider_session_id"], ID);
    let history = sessions[0]["id"].as_str().unwrap();
    let uri = format!("/history/sessions/{history}/messages?direction=latest");
    let (status, body) = fixture.request(&uri, true).await;
    assert_eq!(status, StatusCode::OK);
    let messages = body["data"]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["text"], "first question");
    assert_eq!(messages[1]["text"], "first answer");
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
}

#[tokio::test]
async fn exact_agy_first_turn() {
    assert_first_turn("").await;
}

#[tokio::test]
async fn exact_agy_first_turn_with_provider_filter() {
    assert_first_turn("&provider=agy").await;
}

#[tokio::test]
async fn exact_agy_requires_a_current_matching_binding() {
    for id in [UNBOUND, ID] {
        for filter in ["", "&provider=agy"] {
            let fixture = Fixture::new();
            assert!(exact_sessions(&fixture, id, filter).await.is_empty());
            if id == ID {
                fixture.bind("managed-agy", OTHER);
            }
            fixture.write(id, &pair());
            assert!(exact_sessions(&fixture, id, filter).await.is_empty());
            assert_eq!(
                fixture.messages(id, "direction=latest").await.0,
                StatusCode::NOT_FOUND
            );
        }
    }
}

#[tokio::test]
async fn history_audio_uses_the_bound_agy_user_request_only() {
    let f = Fixture::new();
    let dir = f.registry.join("sessions/managed-agy/attachments");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("voice.ogg");
    fs::write(&path, b"invalid").unwrap();
    let text = format!("recording '{}'", path.display());
    f.write(ID, &format!("{}\n{}\n", user(&text), assistant(&text)));
    let page = f.page(ID, "parts=v1").await;
    assert!(page["messages"][1].get("audio").is_none());
    let audio = &page["messages"][0]["audio"][0];
    assert_eq!(audio["original_name"], "voice.ogg");
    let history = provider_history::stable_history_id("agy", None, ID);
    let id = audio["id"].as_str().unwrap();
    let (status, response) = f
        .request(&format!("/history/sessions/{history}/audio/{id}"), true)
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(response["error"]["reason"], "unsupported-type");
}

#[tokio::test]
async fn archived_agy_keeps_history_metadata() {
    let fixture = Fixture::archivable();
    let file = fixture.write(ID, &pair());
    fixture.write(UNBOUND, &pair());
    let (status, before) = fixture
        .request("/history/sessions?provider=agy", true)
        .await;
    assert_eq!(status, StatusCode::OK);
    let id = before["data"]["sessions"][0]["id"].as_str().unwrap();
    provider_history::write_star(&provider_history::star_root(&fixture.registry), id, TIME)
        .unwrap();
    let dir = fixture.registry.join("sessions/managed-agy");
    let archive = fixture.archive().await;
    assert!(!dir.exists());
    assert_eq!(fs::read_to_string(file).unwrap(), pair());
    let (status, list) = fixture
        .request("/history/sessions?provider=agy", true)
        .await;
    assert_eq!(status, StatusCode::OK);
    let sessions = list["data"]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1, "archived agy row missing from history");
    assert_eq!(sessions[0]["title"], "Saved question");
    assert_eq!(sessions[0]["archived_at"], archive["archived_at"]);
    assert_eq!(sessions[0]["agent_profile"], "fixture-profile");
    assert_eq!(sessions[0]["id"], id);
    assert_eq!(sessions[0]["starred_at"], TIME);
    assert_eq!(sessions[0]["resumable"], false);
    assert_eq!(sessions[0]["provider_session_id"], ID);
    assert_eq!(fixture.messages(UNBOUND, "").await.0, StatusCode::NOT_FOUND);
    assert!(archive.get("agy_acp_home").is_none());
    assert!(
        !list
            .to_string()
            .contains(fixture.temp.path().to_str().unwrap())
    );
}

#[tokio::test]
async fn archived_agy_messages_require_bearer_and_current_archive() {
    let fixture = Fixture::archivable();
    fixture.write(ID, &pair());
    let ledger = fixture.shell_events(0);
    let archive = fixture.archive().await;
    assert!(!ledger.exists());
    let id = archive["history_id"].as_str().unwrap();
    let uri = format!("/history/sessions/{id}/messages?direction=latest");
    assert_eq!(
        fixture.request(&uri, false).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, page) = fixture.request(&uri, true).await;
    assert_eq!(status, StatusCode::OK);
    let messages = page["data"]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["text"], "first question");
    assert_eq!(messages[1]["text"], "first answer");

    // A cached catalog entry alone cannot authorize another read.
    fs::remove_file(provider_history::archive_root(&fixture.registry).join(format!("{id}.json")))
        .unwrap();
    assert_eq!(fixture.request(&uri, true).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn missing_archived_agy_transcript_leaves_other_history_readable() {
    let fixture = Fixture::archivable();
    let file = fixture.write(ID, &pair());
    fixture.write(OTHER, &pair());
    let archive = fixture.archive().await;
    fs::remove_file(file).unwrap();
    let (status, list) = fixture
        .request("/history/sessions?provider=agy", true)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["data"]["truncated"], false);
    let sessions = list["data"]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["provider_session_id"], OTHER);
    let id = archive["history_id"].as_str().unwrap();
    let (status, body) = fixture
        .request(&format!("/history/sessions/{id}/messages"), true)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "history-session-not-found");
}

#[tokio::test]
async fn archiving_agy_preserves_claude_and_codex_rows() {
    let fixture = Fixture::archivable();
    fixture.write(ID, &pair());
    let sources = [
        (
            "claude",
            json!({"type":"user","sessionId":"sample","cwd":"/fixture","timestamp":TIME,
                          "message":{"role":"user","content":"Example"}}),
        ),
        (
            "codex",
            json!({"type":"session_meta","payload":{"id":"sample","cwd":"/fixture",
                          "source":"cli","timestamp":TIME}}),
        ),
    ]
    .into_iter()
    .map(|(provider, row)| {
        let root = fixture.temp.path().join(provider);
        fs::create_dir(&root).unwrap();
        fs::write(root.join("sample.jsonl"), format!("{row}\n")).unwrap();
        HistorySource {
            provider: provider.into(),
            agent_profile: None,
            root,
        }
    })
    .collect();
    let catalog = HistoryCatalog::new(
        sources,
        provider_history::archive_root(&fixture.registry),
        provider_history::star_root(&fixture.registry),
    )
    .with_session_state_dir(fixture.registry.clone());
    let rows = || {
        ["claude", "codex"].map(|provider| {
            let page = catalog
                .list("fixture", None, Some(provider), None, 50)
                .unwrap();
            assert_eq!(page.sessions.len(), 1);
            serde_json::to_value(page.sessions).unwrap()
        })
    };
    let before = rows();
    fixture.archive().await;
    catalog.invalidate();
    assert_eq!(rows(), before);
}

#[tokio::test]
async fn history_events_report_unsupported_while_agy_messages_stay_available() {
    let fixture = Fixture::new();
    fixture.write(ID, &pair());
    let history = provider_history::stable_history_id("agy", None, ID);
    let (status, response) = fixture
        .request(&format!("/history/sessions/{history}/events/v1"), true)
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(response["error"]["code"], "history-change-unsupported");
    assert_eq!(
        fixture.page(ID, "direction=latest").await["messages"][1]["text"],
        "first answer"
    );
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
    assert_eq!(prompt["author"], "person");
    assert_eq!(prompt["parts"][0]["author"], "person");
    assert_eq!(answer["role"], "assistant");
    assert!(answer.get("author").is_none());
    assert!(answer["parts"][0].get("author").is_none());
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
    let original = record.clone();
    record["provider_resume"]["session_id"] = json!(OTHER);
    fs::write(&path, record.to_string()).unwrap();
    assert_eq!(fixture.messages(ID, "").await.0, StatusCode::NOT_FOUND);

    record = original;
    record["id"] = json!("wrong-registry-id");
    fs::write(path, record.to_string()).unwrap();
    assert_eq!(fixture.messages(ID, "").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn agy_transcript_refuses_unsafe_path() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let file = fixture.write(ID, &format!("{}\n", user("outside-canary")));
    let list_uri = "/history/sessions?provider=agy";
    let (status, list) = fixture.request(list_uri, true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        list["data"]["sessions"][0]["last_user_prompt_preview"],
        "outside-canary"
    );
    let outside = fixture.temp.path().join("outside.jsonl");
    fs::rename(&file, &outside).unwrap();
    symlink(&outside, &file).unwrap();
    let (status, response) = fixture.messages(ID, "").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!response.to_string().contains("outside-canary"));
    fs::remove_file(&file).unwrap();

    fs::hard_link(&outside, &file).unwrap();
    let (status, response) = fixture.messages(ID, "").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!response.to_string().contains("outside-canary"));
    let (status, list) = fixture.request(list_uri, true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!list.to_string().contains("outside-canary"));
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
    fs::write(
        &path,
        format!("{}{}\n", pair(), assistant("longer replacement")),
    )
    .unwrap();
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
async fn agy_unverified_envelope_is_visible_user_input() {
    let fixture = Fixture::new();
    let envelope =
        "<!-- agent-notice:v1 kind=mailbox.wake source=agent-session -->\n\nRead inbox.\n";
    fixture.write(ID, &format!("{}\n", user(envelope)));
    for query in ["parts=v1", "direction=latest&parts=v1"] {
        let page = fixture.page(ID, query).await;
        let messages = page["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        let message = &messages[0];
        assert_eq!(message["role"], "user");
        assert_eq!(message["text"], envelope);
        assert_eq!(message["author"], "unknown");
        assert!(message.get("row_class").is_none());
        assert_eq!(message["parts"][0]["author"], "unknown");
        assert_eq!(message["parts"][0]["text"], envelope);
    }
    let sessions = exact_sessions(&fixture, ID, "").await;
    assert_eq!(sessions[0]["last_user_prompt_preview"], envelope);
}

#[tokio::test]
async fn agy_literal_notice_examples_and_plain_wakes_keep_their_authors() {
    let fixture = Fixture::new();
    let header = "<!-- agent-notice:v1 kind=mailbox.wake source=agent-session -->";
    let envelope = format!("{header}\n\nRead inbox.");
    let prompts = [
        envelope.replace(":v1", ":v2"),
        header.to_owned(),
        format!("{header}\n\n{envelope}"),
        format!(" {envelope}"),
        format!("> {envelope}"),
        format!("Explain {header}"),
        "Unread mailbox messages; run agent-session message inbox".to_owned(),
    ];
    let mut transcript = String::new();
    for prompt in &prompts {
        transcript.push_str(&format!("{}\n", user(prompt)));
    }
    transcript.push_str(&format!("{}\n", assistant(&envelope)));
    fixture.write(ID, &transcript);
    let page = fixture.page(ID, "parts=v1").await;
    let rows = page["messages"].as_array().unwrap();
    assert_eq!(rows.len(), prompts.len() + 1);
    for (row, prompt) in rows.iter().zip(prompts) {
        assert_eq!(row["role"], "user");
        assert_eq!(row["text"], prompt.trim());
        assert_eq!(row["author"], "person");
        assert_eq!(row["parts"][0]["author"], "person");
        assert!(row.get("row_class").is_none());
    }
    let echo = rows.last().unwrap();
    assert_eq!(echo["role"], "assistant");
    assert_eq!(echo["text"], envelope);
    assert!(echo.get("author").is_none());
    assert!(echo.get("row_class").is_none());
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
    let wake =
        user("<!-- agent-notice:v1 kind=mailbox.wake source=agent-session -->\n\nvisible wake");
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
    assert_eq!(page["messages"].as_array().unwrap().len(), 4);
    assert_eq!(page["messages"][0]["author"], "unknown");
    assert_eq!(page["messages"][1]["text"], "visible prompt");
    assert_eq!(page["messages"][2]["text"], "visible answer");
    assert_eq!(page["messages"][3]["role"], "notice");
    assert_eq!(page["messages"][3]["parts"][0]["kind"], "notice");
    assert!(!page.to_string().contains("private-"));

    let (status, list) = fixture
        .request("/history/sessions?provider=agy", true)
        .await;
    assert_eq!(status, StatusCode::OK);
    let sessions = list["data"]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    // The latest user request takes precedence over the earlier envelope.
    assert_eq!(sessions[0]["last_user_prompt_preview"], "visible prompt");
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

#[tokio::test]
async fn agy_transcript_refuses_unrecognized_prompt_shapes() {
    let fixture = Fixture::new();
    let rows = [
        "<UNKNOWN_BLOCK>private-unknown</UNKNOWN_BLOCK><USER_REQUEST>visible</USER_REQUEST>",
        "<ENVELOPE><USER_REQUEST>private-nested</USER_REQUEST></ENVELOPE>",
        "private-preamble\n<USER_REQUEST>visible</USER_REQUEST>",
        "<USER_REQUEST>private-truncated</USER_REQUEST>private-trailer",
        "<USER_REQUEST><ADDITIONAL_METADATA>private-inside</ADDITIONAL_METADATA></USER_REQUEST>",
    ];
    let contents = rows
        .iter()
        .map(|text| format!("{}\n", row("USER_INPUT", "USER_EXPLICIT", text)))
        .collect::<String>();
    fixture.write(ID, &contents);
    for query in ["parts=v1", "direction=latest&parts=v1"] {
        let page = fixture.page(ID, query).await;
        let messages = page["messages"].as_array().unwrap();
        assert_eq!(messages.len(), rows.len());
        for message in messages {
            assert_eq!(message["role"], "notice");
            assert_eq!(message["parts"][0]["kind"], "notice");
        }
        assert!(!page.to_string().contains("private-"));
    }
}

#[tokio::test]
async fn agy_transcript_requires_canonical_identity_and_acp_capture() {
    for (id, capture_method) in [
        (ID.to_ascii_uppercase(), "agy-acp-session-new"),
        (ID.to_string(), "unverified"),
    ] {
        let fixture = Fixture::new();
        fixture.bind("managed-agy", &id);
        let path = fixture.registry.join("sessions/managed-agy/session.json");
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["provider_resume"]["capture_method"] = json!(capture_method);
        fs::write(path, record.to_string()).unwrap();
        fixture.write(&id, &pair());
        assert_eq!(fixture.messages(&id, "").await.0, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn agy_transcript_refuses_a_modified_cursor_proof() {
    let fixture = Fixture::new();
    fixture.write(ID, &pair());
    let page = fixture.page(ID, "limit=1").await;
    let mut cursor = page["next_cursor"].as_str().unwrap().to_string();
    assert_eq!(
        fixture.page(ID, &format!("cursor={cursor}")).await["messages"][0]["role"],
        "assistant"
    );
    let last = cursor.pop().unwrap();
    cursor.push(if last == '0' { '1' } else { '0' });
    assert_eq!(
        fixture.messages(ID, &format!("cursor={cursor}")).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[test]
fn agy_transcript_refuses_a_file_replaced_during_the_read() {
    let fixture = Fixture::new();
    let file = fixture.write(ID, &pair());
    let history = provider_history::stable_history_id("agy", None, ID);
    provider_history::after_read_for_test(move || {
        fs::rename(&file, file.with_extension("previous")).unwrap();
        fs::write(file, pair()).unwrap();
    });
    assert!(matches!(
        fixture
            .catalog
            .messages(&history, None, 2, HistoryMessageDirection::Forward),
        Err(HistoryError::Io)
    ));
}

#[test]
fn agy_transcript_refuses_a_launch_replaced_during_the_read() {
    let fixture = Fixture::new();
    fixture.write(ID, &pair());
    let path = fixture.registry.join("sessions/managed-agy/session.json");
    let history = provider_history::stable_history_id("agy", None, ID);
    provider_history::after_read_for_test(move || {
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["runtime"]["launch_id"] = json!("replacement-fixture-launch");
        fs::write(path, record.to_string()).unwrap();
    });
    assert!(matches!(
        fixture
            .catalog
            .messages(&history, None, 2, HistoryMessageDirection::Forward),
        Err(HistoryError::NotFound)
    ));
}

#[tokio::test]
async fn agy_transcript_applies_row_and_text_limits_in_both_directions() {
    let fixture = Fixture::new();
    let cap = crate::provider_prompt::row_classes::HISTORY_TEXT_CHARS;
    let visible = "x".repeat(cap + 1);
    let oversized = format!("private-{}", "y".repeat(1 << 20));
    fixture.write(
        ID,
        &format!("{}\n{}\n", assistant(&visible), assistant(&oversized)),
    );
    for query in ["", "direction=latest"] {
        let page = fixture.page(ID, query).await;
        let messages = page["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["text"].as_str().unwrap().chars().count(), cap);
    }
}

#[tokio::test]
async fn agy_transcript_bounds_a_forward_scan_without_a_line_boundary() {
    let fixture = Fixture::new();
    fixture.write(
        ID,
        &format!("{}\n{}", assistant(&"x".repeat(17 << 20)), pair()),
    );
    let (status, body) = fixture.messages(ID, "").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"]["code"], "history-read-failed");
}

#[tokio::test]
async fn agy_transcript_continuation_places_mailbox_events_once() {
    let fixture = Fixture::new();
    fixture.write(ID, &pair());
    record_mailbox_read(&fixture, format!("{}\n", user("first question")).len());
    let first = fixture.page(ID, "limit=1").await;
    assert_eq!(first["messages"][0]["role"], "user");
    assert_eq!(first["messages"][1]["role"], "notice");
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = fixture.page(ID, &format!("limit=1&cursor={cursor}")).await;
    assert_eq!(second["messages"].as_array().unwrap().len(), 1);
    assert_eq!(second["messages"][0]["role"], "assistant");
}

#[test]
fn agy_acp_preview_pages_keep_tool_calls_and_the_final_answer() {
    // agy 1.6.0 writes end_turn as the last DONE planner response.
    // The compact log can truncate the closing USER_REQUEST tag.
    let fixture = Fixture::new();
    let mut calls = assistant("");
    calls.as_object_mut().unwrap().remove("content");
    calls["tool_calls"] = json!([
        {"name":"read_file","args":{"Path":"/fixture/input"}},
        {"name":"run_command","args":{"CommandLine":"echo sample"}}
    ]);
    let mut answer = assistant("Final answer");
    answer["model"] = json!("fixture-neon-high");
    let prompt = "a".repeat(5000);
    fixture.write(
        ID,
        &format!(
            "{}\n{calls}\n{}\n{answer}\n",
            user(&prompt),
            row("GENERIC", "MODEL", "private-result")
        ),
    );
    let history = provider_history::stable_history_id("agy", None, ID);
    for parts in [false, true] {
        for direction in [
            HistoryMessageDirection::Forward,
            HistoryMessageDirection::Latest,
        ] {
            let rows = fixture
                .catalog
                .messages_with_mailbox_events(&history, None, 10, direction, parts)
                .unwrap()
                .messages;
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0]["role"], "user");
            assert_eq!(rows[1]["text"], "Tool call: read_file, run_command");
            assert_eq!(rows[2]["role"], "assistant");
            assert_eq!(rows[2]["text"], "Final answer");
            if parts {
                assert_eq!(rows[1]["parts"][0]["kind"], "tool_call");
                assert_eq!(rows[1]["parts"][1]["name"], "run_command");
                assert_eq!(
                    rows[1]["parts"][1]["input_summary"],
                    r#"{"CommandLine":"echo sample"}"#
                );
            } else {
                assert!(!json!(rows).to_string().contains("echo sample"));
                assert!(!json!(rows).to_string().contains("/fixture/input"));
            }
            assert!(!json!(rows).to_string().contains("private-"));
        }
    }
}

fn command_step(args: Value) -> Value {
    let mut planner = assistant("");
    planner["tool_calls"] = json!([{"name":"run_command","args":args,"raw":"private-call"}]);
    planner["thinking"] = json!("private-thinking");
    planner["account"] = json!("private-account");
    planner
}

fn command_result(index: u64, output: &str, exit: i32) -> Value {
    let mut result = row("GENERIC", "MODEL", output);
    result["step_index"] = json!(index);
    result["exit_code"] = json!(exit);
    result["created_at"] = json!("2026-01-02T03:04:06Z");
    result["thinking"] = json!("private-result-thinking");
    result
}

#[tokio::test]
async fn agy_tools_pair_by_planner_position_across_pages_and_repeated_indices() {
    let fixture = Fixture::new();
    let mut planner = command_step(json!({"CommandLine":"echo one"}));
    planner["tool_calls"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"run_command","args":{"CommandLine":"exit 1"}}));
    let first = command_result(5, "one", 0);
    let second = command_result(6, "failed command", 1);
    let repeated = format!("{planner}\n{first}\n{second}\n");
    fixture.write(ID, &repeated.repeat(2));
    let page = fixture.page(ID, "parts=v1").await;
    let parts = &page["messages"][0]["parts"];
    assert_eq!(
        (&parts[2]["kind"], &parts[0]["status"], &parts[1]["status"]),
        (&json!("tool_result"), &json!("completed"), &json!("failed"))
    );
    assert_eq!(parts[2]["summary"], "one");
    assert_eq!(parts[3]["summary"], "failed command");
    assert_eq!(parts[1]["ended_at"], second["created_at"]);
    assert_ne!(parts[0]["call_id"], parts[1]["call_id"]);
    for i in 0..2 {
        assert!(parts[i]["call_id"].is_string());
        assert_eq!(parts[i]["call_id"], parts[i + 2]["call_id"]);
        assert_ne!(
            parts[i]["call_id"],
            page["messages"][1]["parts"][i]["call_id"]
        );
    }
    let latest = fixture.page(ID, "parts=v1&direction=latest&limit=1").await;
    assert_eq!(latest["messages"][0], page["messages"][1]);
    let cursor = latest["older_cursor"].as_str().unwrap();
    let older = fixture
        .page(
            ID,
            &format!("parts=v1&direction=older&limit=1&cursor={cursor}"),
        )
        .await;
    assert_eq!(older["messages"][0], page["messages"][0]);
    assert_eq!(
        fixture.page(ID, "parts=v1&limit=1").await["messages"][0],
        page["messages"][0]
    );
}

#[tokio::test]
async fn agy_tools_bound_and_mask_both_forms_only_on_typed_reads() {
    let fixture = Fixture::new();
    let padding = "界".repeat(2500);
    let planner = command_step(json!({
        "CommandLine":"cat /fixture/input --password private-input",
        "token":"private-token", "z":padding
    }));
    let result = command_result(
        5,
        &format!("output /fixture/file --password private-output {padding}"),
        0,
    );
    fixture.write(ID, &format!("{planner}\n{result}\n"));
    let plain = fixture.page(ID, "").await;
    assert_eq!(plain["messages"].as_array().unwrap().len(), 1);
    assert_eq!(plain["messages"][0]["text"], "Tool call: run_command");
    assert!(plain["messages"][0].get("parts").is_none());
    let page = fixture.page(ID, "parts=v1").await;
    let parts = &page["messages"][0]["parts"];
    assert_eq!(
        (
            parts[0]["input_summary"].as_str().unwrap().chars().count(),
            parts[1]["truncated"].as_bool()
        ),
        (2048, Some(true))
    );
    for (part, key, owner, visible) in [
        (&parts[0], "input_summary", "owner_input_summary", "cat"),
        (&parts[1], "summary", "owner_summary", "output"),
    ] {
        let masked = part[key].as_str().unwrap();
        let disclosed = part[owner].as_str().unwrap();
        assert_eq!(masked.chars().count(), 2048);
        assert_eq!(disclosed.chars().count(), 2048);
        assert!(masked.contains(visible) && masked.contains("[redacted]"));
        assert!(!masked.contains("/fixture/"));
        assert!(disclosed.contains("/fixture/"));
    }
    assert!(!page.to_string().contains("private-"));
}

#[tokio::test]
async fn agy_tools_keep_later_results_after_failed_and_running_steps() {
    let fixture = Fixture::new();
    for status in ["ERROR", "CANCELED", "INVALID", "RUNNING"] {
        let mut planner = assistant("");
        planner["tool_calls"] = json!([{"name":"run_command"}, {"name":"read_file"}]);
        let mut first = row("GENERIC", "MODEL", "");
        first["step_index"] = json!(5);
        first["status"] = json!(status);
        first["error"] = json!("private-provider-error");
        let second = command_result(6, "file contents", 0);
        fixture.write(ID, &format!("{planner}\n{first}\n{second}\n"));
        let page = fixture.page(ID, "parts=v1").await;
        let parts = &page["messages"][0]["parts"];
        let running = status == "RUNNING";
        assert_eq!(
            parts[0]["status"],
            if running { "unknown" } else { "failed" },
            "{status}"
        );
        assert_eq!(parts[1]["status"], "completed");
        let results = &parts.as_array().unwrap()[2..];
        assert_eq!(results.len(), if running { 1 } else { 2 });
        if !running {
            assert_eq!(results[0]["is_error"], true);
            assert_eq!(results[0]["call_id"], parts[0]["call_id"]);
            assert_eq!(results[0]["summary"], "");
        }
        let last = results.last().unwrap();
        assert_eq!(last["call_id"], parts[1]["call_id"]);
        assert_eq!(last["summary"], "file contents");
        assert!(!page.to_string().contains("private-"));
    }
}

#[tokio::test]
async fn agy_tools_appended_results_preserve_visible_calls_within_byte_limit() {
    let fixture = Fixture::new();
    let mut planner = assistant("");
    let call = json!({"name":"run_command","args":{"CommandLine":"x".repeat(1490)}});
    planner["tool_calls"] = json!(vec![call; 36]);
    let path = fixture.write(ID, &format!("{planner}\n"));
    let calls = |page: &Value| {
        let parts = &page["messages"][0]["parts"];
        assert!(serde_json::to_vec(parts).unwrap().len() <= 64 * 1024);
        parts
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["kind"] == "tool_call")
            .map(|p| p["call_id"].clone())
            .collect::<Vec<_>>()
    };
    let before = calls(&fixture.page(ID, "parts=v1").await);
    assert!(!before.is_empty());
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    for index in 5..41 {
        writeln!(file, "{}", command_result(index, "done", 0)).unwrap();
    }
    let after = fixture.page(ID, "parts=v1").await;
    assert_eq!(after["messages"][0]["parts"][0]["status"], "completed");
    assert_eq!(calls(&after), before);
}

#[tokio::test]
async fn agy_tools_do_not_shift_results_across_filtered_or_empty_slots() {
    let fixture = Fixture::new();
    for (name, output) in [("invalid name", "private-filtered"), ("read_file", "")] {
        let mut planner = assistant("");
        planner["tool_calls"] = json!([{"name":name}, {"name":"run_command"}]);
        let first = command_result(5, output, 0);
        let second = command_result(6, "later output", 0);
        fixture.write(ID, &format!("{planner}\n{first}\n{second}\n"));
        let page = fixture.page(ID, "parts=v1").await;
        let parts = page["messages"][0]["parts"].as_array().unwrap();
        assert_eq!(parts[0]["status"], "unknown");
        if output.is_empty() {
            assert_eq!(parts.len(), 3);
            assert_eq!(parts[2]["call_id"], parts[1]["call_id"]);
            assert_eq!(parts[2]["summary"], "later output");
        } else {
            assert_eq!(parts.len(), 1);
            assert_eq!(parts[0]["name"], "run_command");
            assert!(!page.to_string().contains("private-"));
        }
    }
}

#[tokio::test]
async fn agy_tools_omit_missing_details_and_reject_unmatched_results() {
    let fixture = Fixture::new();
    let mut planner = command_step(Value::Null);
    planner["tool_calls"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"read_file"}));
    let unrelated = command_result(6, "private-unmatched", 0);
    let partial = command_result(5, "private-partial", 0);
    fixture.write(ID, &format!("{planner}\n{unrelated}\n{planner}\n{partial}"));
    for query in ["parts=v1", "parts=v1&direction=latest"] {
        let page = fixture.page(ID, query).await;
        for row in page["messages"].as_array().unwrap() {
            let parts = row["parts"].as_array().unwrap();
            assert_eq!(parts.len(), 2);
            for call in parts {
                assert_eq!(call["input_summary"], "");
                assert!(call.get("owner_input_summary").is_none());
                assert_eq!(call["status"], "unknown");
            }
        }
        assert!(!page.to_string().contains("private-"));
    }
}

#[tokio::test]
async fn agy_launch_preview_projects_the_latest_user_request() {
    // The list preview is the latest projected user request: not an
    // assistant reply, not the first request, and never the incomplete
    // trailing row agy may leave mid-write.
    let fixture = Fixture::new();
    let partial = user("partial question").to_string();
    fixture.write(
        ID,
        &format!(
            "{}\n{}\n{}\n{}\n{partial}",
            user("first question"),
            assistant("first answer"),
            user("second question"),
            assistant("second answer"),
        ),
    );
    let (status, list) = fixture
        .request("/history/sessions?provider=agy", true)
        .await;
    assert_eq!(status, StatusCode::OK);
    let sessions = list["data"]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["last_user_prompt_preview"], "second question");
    assert!(!list.to_string().contains("second answer"));
    assert!(!list.to_string().contains("partial question"));
}

impl Fixture {
    fn shell_events(&self, anchor: u64) -> PathBuf {
        use std::os::unix::fs::OpenOptionsExt;
        let path = self
            .registry
            .join("sessions/managed-agy")
            .join(format!("agy-shell-{ID}.json"));
        let fixture: Value = serde_json::from_str(include_str!(
            "../../docs/specs/fixtures/history-row-classes-v1.json"
        ))
        .unwrap();
        let events = fixture["agy_shell_events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|shell| {
                json!({
                    "launch":"fixture-launch", "request":"fixture-request",
                    "timestamp":TIME, "anchor":anchor, "shell":shell
                })
            })
            .collect::<Vec<_>>();
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap()
            .write_all(&serde_json::to_vec(&events).unwrap())
            .unwrap();
        path
    }
}

#[tokio::test]
async fn agy_shell_history_without_transcript_is_authenticated_and_pageable() {
    let fixture = Fixture::new();
    fixture.shell_events(0);
    let history = provider_history::stable_history_id("agy", None, ID);
    assert_eq!(
        fixture
            .request(&format!("/history/sessions/{history}/messages"), false)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let page = fixture.page(ID, "limit=1&parts=v1").await;
    let input = &page["messages"][0];
    assert_eq!(input["row_class"], "shell_command");
    assert_eq!(
        input["shell_command"],
        json!({"phase":"input","command":"echo hello"})
    );
    assert_eq!(input["text"], "echo hello");
    assert_eq!(input["parts"], json!([]));
    assert_eq!(input["author"], "person");
    let cursor = page["next_cursor"].as_str().unwrap();
    let output_page = fixture
        .page(ID, &format!("limit=1&parts=v1&cursor={cursor}"))
        .await;
    let output = &output_page["messages"][0];
    assert_ne!(input["id"], output["id"]);
    assert_eq!(output["row_class"], "shell_command");
    assert_eq!(output["text"], "");
    assert_eq!(
        output["shell_command"],
        json!({"phase":"output","stdout":"hello\n","stderr":"","truncated":false})
    );
    assert_eq!(output["parts"], json!([]));
    assert_eq!(output["author"], "added");
    let latest = fixture.page(ID, "direction=latest&limit=1&parts=v1").await;
    assert_eq!(&latest["messages"][0], output);
    let older = latest["older_cursor"].as_str().unwrap();
    assert_eq!(
        &fixture
            .page(
                ID,
                &format!("direction=older&limit=1&parts=v1&cursor={older}")
            )
            .await["messages"][0],
        input
    );
    assert_eq!(
        fixture.messages(OTHER, &format!("cursor={cursor}")).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, list) = fixture
        .request("/history/sessions?provider=agy", true)
        .await;
    assert_eq!(list["data"]["sessions"].as_array().unwrap().len(), 1);
    assert!(!list.to_string().contains("hello"));
}

#[tokio::test]
async fn agy_shell_history_pages_across_equal_anchors_and_partial_tail() {
    let fixture = Fixture::new();
    let question = format!("{}\n", user("first question"));
    fixture.shell_events(question.len() as u64);
    let file = fixture.write(ID, pair().trim_end());
    let page = fixture.page(ID, "limit=2").await;
    assert_eq!(page["messages"][0]["text"], "first question");
    assert_eq!(page["messages"][1]["text"], "echo hello");
    let cursor = page["next_cursor"].as_str().unwrap();
    let next = fixture.page(ID, &format!("cursor={cursor}")).await;
    assert_eq!(next["messages"].as_array().unwrap().len(), 1);
    assert_eq!(next["messages"][0]["shell_command"]["phase"], "output");
    fs::OpenOptions::new()
        .append(true)
        .open(file)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    let tail = fixture
        .page(
            ID,
            &format!("cursor={}", next["next_cursor"].as_str().unwrap()),
        )
        .await;
    assert_eq!(tail["messages"].as_array().unwrap().len(), 1);
    assert_eq!(tail["messages"][0]["text"], "first answer");
    let latest = fixture.page(ID, "direction=latest&limit=2").await;
    assert_eq!(latest["messages"][0], next["messages"][0]);
    let before = latest["older_cursor"].as_str().unwrap();
    assert_eq!(
        fixture
            .page(ID, &format!("direction=older&limit=2&cursor={before}"))
            .await["messages"],
        page["messages"]
    );
    let (_, list) = fixture
        .request("/history/sessions?provider=agy", true)
        .await;
    assert_eq!(
        list["data"]["sessions"][0]["last_user_prompt_preview"],
        "first question"
    );
}

#[tokio::test]
async fn agy_shell_history_rejects_linked_storage() {
    let fixture = Fixture::new();
    fixture.write(ID, &pair());
    let path = fixture.shell_events(0);
    let outside = fixture.temp.path().join("outside");
    fs::rename(&path, &outside).unwrap();
    std::os::unix::fs::symlink(outside, path).unwrap();
    let (status, body) = fixture.messages(ID, "").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!body.to_string().contains("hello"));
}

fn record_mailbox_read(fixture: &Fixture, anchor: usize) {
    let history = provider_history::stable_history_id("agy", None, ID);
    let ledger = fixture
        .registry
        .join(format!("history/mailbox-reads/{history}.jsonl"));
    fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    let event = json!({
        "op": "create",
        "message_id": "11111111-1111-4111-8111-111111111111",
        "sender": {"kind":"session", "machine":"machine-a", "session_id":"sender-1"},
        "category": "handoff",
        "body": "fixture mailbox read\n",
        "anchor": anchor,
        "created_at_ms": 1_793_000_000_000_i64,
        "acknowledged": false,
    });
    fs::write(ledger, format!("{event}\n")).unwrap();
}

#[tokio::test]
async fn agy_shell_history_places_mailbox_at_zero_only_once_in_both_directions() {
    let fixture = Fixture::new();
    fixture.shell_events(0);
    record_mailbox_read(&fixture, 0);
    let first = fixture.page(ID, "limit=1").await;
    assert_eq!(first["messages"][0]["role"], "notice");
    assert_eq!(first["messages"][1]["shell_command"]["phase"], "input");
    let last = fixture.page(ID, "limit=1&direction=latest").await;
    assert_eq!(last["messages"].as_array().unwrap().len(), 1);
    let next = fixture
        .page(
            ID,
            &format!("limit=1&cursor={}", first["next_cursor"].as_str().unwrap()),
        )
        .await;
    let older = fixture
        .page(
            ID,
            &format!(
                "limit=1&direction=older&cursor={}",
                last["older_cursor"].as_str().unwrap()
            ),
        )
        .await;
    assert_eq!(next["messages"], last["messages"]);
    assert_eq!(older["messages"], first["messages"]);
}

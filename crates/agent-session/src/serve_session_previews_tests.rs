use super::*;
use axum::http::Request;
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::assert_eq;
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;
use tower::ServiceExt;

const TOKEN: &str = "previews-test-token";
const PROVIDER_ID: &str = "11111111-1111-4111-8111-111111111111";
const NOTICE_TEXT: &str = "<!-- agent-notice:v1 kind=mailbox source=synthetic -->\n\nlaunch body";

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A Claude transcript with a human prompt, a header-only user paste, a
/// receipt-bound launch notice row and an assistant reply. The producer ledger is a
/// modeled fixture, never evidence of native execution.
fn receipt_bound_catalog(root: &Path) -> (Arc<HistoryCatalog>, String) {
    let row_id = "22222222-2222-4222-8222-222222222222";
    let op = "33333333-3333-4333-8333-333333333333";
    let history_id = provider_history::stable_history_id("claude", None, PROVIDER_ID);
    let directory = root.join("provider/project");
    fs::create_dir_all(&directory).unwrap();
    let user = |uuid: &str, text: &str| {
        json!({"type":"user","sessionId":PROVIDER_ID,"uuid":uuid,"cwd":"/work/example",
        "promptSource":"typed","version":"2.1.296","message":{"role":"user","content":text}})
    };
    let human_row = format!(
        "{}\n",
        user("44444444-4444-4444-8444-444444444444", "human words")
    );
    let paste_row = format!(
        "{}\n",
        user("55555555-5555-4555-8555-555555555555", "※ Mailbox：")
    );
    let notice_row = json!({"type":"user","sessionId":PROVIDER_ID,"uuid":row_id,
        "cwd":"/work/example","promptSource":"system","isSidechain":false,
        "version":"2.1.296","timestamp":"2026-09-01T00:00:00Z",
        "origin":{"kind":"plugin","name":"agent-session-claude-notice","asUser":true},
        "message":{"role":"user","content":[{"type":"text","text":NOTICE_TEXT}]}})
    .to_string();
    let assistant = json!({"type":"assistant","sessionId":PROVIDER_ID,
        "message":{"role":"assistant","content":[{"type":"text","text":"response"}]}});
    let prefix = format!("{human_row}{paste_row}");
    fs::write(
        directory.join(format!("{PROVIDER_ID}.jsonl")),
        format!("{prefix}{notice_row}\n{assistant}\n"),
    )
    .unwrap();
    let binding = json!({"launch":{"session_id":"modeled","incarnation":"runtime-one",
        "generation":1,"profile":null},"provider":"claude","provider_session_id":PROVIDER_ID,
        "provider_version":"2.1.296","module_sha256":"a".repeat(64)});
    let claim = json!({"schema_version":"agent-session.claude-notice-ledger.v1",
        "kind":"claim","op":op,"binding":binding,"history_id":history_id,
        "envelope_bytes":NOTICE_TEXT.len(),"envelope_sha256":digest(NOTICE_TEXT.as_bytes()),
        "original_budget_ms":15000,
        "baseline":{"device":0,"inode":0,"eof":prefix.len(),
        "continuity_sha256":digest(prefix.as_bytes())}})
    .to_string();
    let terminal = json!({"schema_version":"agent-session.claude-notice-ledger.v1",
        "kind":"terminal","op":op,"claim_sha256":digest(claim.as_bytes()),
        "state":"submitted","native_uuid":row_id,"row_offset":prefix.len(),
        "row_payload_sha256":digest(notice_row.as_bytes()),
        "envelope_sha256":digest(NOTICE_TEXT.as_bytes()),
        "timestamp":"2026-09-01T00:00:00Z","confirmation_elapsed_ms":10});
    let state = root.join("state");
    let ledger_dir = state.join("history/claude-notices");
    fs::create_dir_all(&ledger_dir).unwrap();
    fs::set_permissions(&ledger_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let ledger = ledger_dir.join("ledger.jsonl");
    fs::write(&ledger, format!("{claim}\n{terminal}\n")).unwrap();
    fs::set_permissions(ledger, fs::Permissions::from_mode(0o600)).unwrap();
    let catalog = HistoryCatalog::new(
        vec![HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: root.join("provider"),
        }],
        provider_history::archive_root(&state),
        provider_history::star_root(&state),
    )
    .with_session_state_dir(state);
    (Arc::new(catalog), history_id)
}

async fn serve_rows(app: &Router, history: &str, direction: &str, parts: bool) -> Vec<Value> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/history/sessions/{history}/messages?direction={direction}&limit=50{}",
                    if parts { "&parts=v1" } else { "" }
                ))
                .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice::<Value>(&body).unwrap()["data"]["messages"]
        .as_array()
        .unwrap()
        .clone()
}

#[tokio::test]
async fn history_rows_equal_the_serve_route_for_receipt_and_header_only_rows() {
    let temp = tempfile::tempdir().unwrap();
    let (catalog, history) = receipt_bound_catalog(temp.path());
    let root = temp.path().join("provider");
    let state_dir = temp.path().join("state");
    let source = HistorySource {
        provider: "claude".into(),
        agent_profile: None,
        root,
    };
    let seeded = HistoryCatalog::new(
        vec![source.clone()],
        provider_history::archive_root(&state_dir),
        provider_history::star_root(&state_dir),
    )
    .with_session_state_dir(state_dir);
    let path = catalog.preview_path(&history).unwrap();
    let foreign_id = "33333333-3333-4333-8333-333333333333";
    let foreign_path = path.with_file_name(format!("{foreign_id}.jsonl"));
    fs::write(
        &foreign_path,
        format!(
            "{}\n",
            json!({"type":"user","sessionId":foreign_id,"cwd":"/work/example",
            "message":{"role":"user","content":"foreign content"}})
        ),
    )
    .unwrap();
    let foreign_history = provider_history::stable_history_id("claude", None, foreign_id);
    assert!(seeded.seed_preview_session(&foreign_history, &source, &foreign_path));
    assert!(!seeded.seed_preview_session(&history, &source, &foreign_path));
    assert!(seeded.seed_preview_session(&history, &source, &path));
    let mut state =
        super::super::tests::state(temp.path(), Some(TOKEN), PathBuf::from("/unused-tmux"));
    Arc::get_mut(&mut state).unwrap().history_catalog = catalog.clone();
    let app = super::super::router(state);
    for parts in [false, true] {
        let (start, latest) = history_rows(&catalog, &history, 50, parts).unwrap();
        assert_eq!(start, serve_rows(&app, &history, "forward", parts).await);
        assert_eq!(latest, serve_rows(&app, &history, "latest", parts).await);
        assert_eq!(
            serde_json::to_vec(&(&start, &latest)).unwrap(),
            serde_json::to_vec(&history_rows(&seeded, &history, 50, parts).unwrap()).unwrap(),
        );
        let roles = start
            .iter()
            .map(|row| (row["role"].as_str().unwrap(), row["text"].as_str().unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(
            roles,
            [
                ("user", "human words"),
                ("user", "※ Mailbox："),
                ("notice", NOTICE_TEXT),
                ("assistant", "response"),
            ]
        );
    }
}

fn fake_tmux(dir: &Path, state_dir: &Path, id: &str) -> PathBuf {
    let bin = dir.join("fake-tmux");
    fs::write(
        &bin,
        format!(
            r#"#!/usr/bin/env sh
case "$1" in
  display-message) printf '$88\t%%88\t77\n'; exit 0 ;;
  show-environment)
    case "$4" in
      AGENT_SESSION_ID) printf 'AGENT_SESSION_ID=%s\n' {id} ;;
      AGENT_SESSION_STATE_DIR) printf 'AGENT_SESSION_STATE_DIR=%s\n' {state_dir} ;;
      AGENT_SESSION_RUNTIME_ID) printf 'AGENT_SESSION_RUNTIME_ID=launch-%s\n' {id} ;;
    esac
    exit 0 ;;
  has-session) exit 0 ;;
  *) exit 42 ;;
esac
"#,
            id = shell_words::quote(id),
            state_dir = shell_words::quote(&state_dir.to_string_lossy()),
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_last_prompt_equals_the_serve_list_projection() {
    let lock = GlobalStateLock::new();
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("state");
    let codex_home = temp.path().join("codex-home");
    let transcript = codex_home.join("sessions/2026/07/session.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let provider_id = "previews-parity";
    let lines = [
        json!({"type":"session_meta","payload":{"id":provider_id,"session_id":provider_id,
            "cwd":"/tmp","source":"cli","timestamp":"2099-01-01T00:00:00Z"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"parity prompt"}}),
        json!({"type":"event_msg","payload":{"type":"agent_message","message":"parity reply"}}),
    ];
    fs::write(
        &transcript,
        lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>(),
    )
    .unwrap();
    let id = "previews-session";
    let dir = state_dir.join("sessions").join(id);
    fs::create_dir_all(&dir).unwrap();
    let record = json!({"schema_version":"agent-session.session.v1","id":id,"agent":"codex",
        "mode":"interactive","title":null,"cwd":"/tmp","tmux_session":"hs-previews",
        "prompt_file":null,"log_file":null,"created_at":"2000-01-01T00:00:00Z",
        "updated_at":"2000-01-01T00:00:00Z",
        "runtime":{"kind":"tmux","tmux_session":"hs-previews","generation":1,
            "started_at":"2000-01-01T00:00:00Z","launch_id":format!("launch-{id}")},
        "provider_resume":{"provider":"codex","session_id":provider_id,
            "captured_at":"2099-01-01T00:00:00Z","capture_method":"codex-explicit-session-id",
            "resume_args":["resume",provider_id]}});
    fs::write(
        dir.join("session.json"),
        serde_json::to_vec_pretty(&record).unwrap(),
    )
    .unwrap();
    let tmux = fake_tmux(temp.path(), &state_dir, id);
    let _codex_home = EnvGuard::set(&lock, "CODEX_HOME", codex_home.to_str().unwrap());
    let claude_home = temp.path().join("claude-home");
    let _claude_home = EnvGuard::set(&lock, "CLAUDE_CONFIG_DIR", claude_home.to_str().unwrap());
    let _tmux = EnvGuard::set(&lock, "AGENT_SESSION_TMUX_BIN", tmux.to_str().unwrap());
    let _profiles = EnvGuard::remove(&lock, "AGENT_SESSION_LAUNCH_PROFILES");

    let state = super::super::tests::state(&state_dir, Some(TOKEN), tmux);
    let served = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let response = super::super::router(state.clone())
                .oneshot(
                    Request::builder()
                        .uri("/sessions")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let session =
                serde_json::from_slice::<Value>(&body).unwrap()["data"]["sessions"][0].clone();
            if session["last_prompt_state"] == "current" {
                break session;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("serve projection");

    let context = CliContext {
        state_dir,
        host: None,
    };
    let args = cli::PreviewsArgs {
        id: id.into(),
        rows: 50,
        parts: None,
        format: OutputFormat::Json,
    };
    let result = tokio::task::spawn_blocking(move || collect(&context, &args))
        .await
        .unwrap()
        .unwrap();
    let cli = serde_json::to_value(&result).unwrap();
    assert_eq!(served["last_prompt"]["text"], "parity prompt");
    for field in ["last_prompt", "last_message", "last_prompt_state"] {
        assert_eq!(cli[field], served[field], "{field}");
    }
    assert_eq!(cli["id"], id);
    assert_eq!(
        cli["history_id"],
        provider_history::stable_history_id("codex", None, provider_id)
    );
}

#[test]
fn cli_previews_read_does_not_write_unrelated_session_records() {
    let lock = GlobalStateLock::new();
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("state");
    let session_json = |id: &str, extra: Value| {
        let dir = state_dir.join("sessions").join(id);
        fs::create_dir_all(&dir).unwrap();
        let mut record = json!({"schema_version":"agent-session.session.v1","id":id,
            "agent":"claude","mode":"interactive","title":null,"cwd":"/tmp",
            "tmux_session":format!("hs-{id}"),"prompt_file":null,"log_file":null,
            "created_at":"2000-01-01T00:00:00Z","updated_at":"2000-01-01T00:00:00Z"});
        record
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let path = dir.join("session.json");
        fs::write(&path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
        path
    };
    session_json("previews-target", json!({}));
    // A stale `starting` record the list traversal would reconcile to `ready` and write.
    let unrelated = session_json(
        "previews-unrelated",
        json!({"startup":{"schema_version":"agent-session.startup.v1","state":"starting",
            "stage":"tmux","started_at":"2000-01-01T00:00:00Z"}}),
    );
    let before = fs::read(&unrelated).unwrap();
    let tmux = fake_tmux(temp.path(), &state_dir, "previews-unrelated");
    let _tmux = EnvGuard::set(&lock, "AGENT_SESSION_TMUX_BIN", tmux.to_str().unwrap());
    let _profiles = EnvGuard::remove(&lock, "AGENT_SESSION_LAUNCH_PROFILES");
    let context = CliContext {
        state_dir,
        host: None,
    };
    let args = cli::PreviewsArgs {
        id: "previews-target".into(),
        rows: 5,
        parts: None,
        format: OutputFormat::Json,
    };
    collect(&context, &args).unwrap();
    assert_eq!(fs::read(&unrelated).unwrap(), before);
}

#[tokio::test]
async fn local_claude_history_discovered_after_start_and_read_only_after_close() {
    use std::os::unix::fs::DirBuilderExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut state = super::super::tests::state(root, Some(TOKEN), root.join("unused-tmux"));
    let catalog = Arc::new(
        HistoryCatalog::new(
            Vec::new(),
            provider_history::archive_root(root),
            provider_history::star_root(root),
        )
        .with_session_state_dir(root.to_owned()),
    );
    Arc::get_mut(&mut state).unwrap().history_catalog = catalog.clone();
    let app = super::super::router(state);
    let list = |query| {
        catalog
            .list("fixture", query, Some("claude"), None, 10)
            .unwrap()
            .sessions
    };
    assert!(list(None).is_empty());

    let parent = root.join("local-claude");
    let dir = parent.join(uuid::Uuid::new_v4().to_string());
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .unwrap();
    let project = dir.join("projects/work");
    fs::create_dir_all(&project).unwrap();
    let row = json!({"type":"user","sessionId":PROVIDER_ID,"cwd":"/work/example",
        "message":{"role":"user","content":"private question"}});
    fs::write(
        project.join(format!("{PROVIDER_ID}.jsonl")),
        format!("{row}\n"),
    )
    .unwrap();
    let record = root.join("sessions/local");
    fs::create_dir_all(&record).unwrap();
    fs::write(record.join("session.json"),json!({
        "schema_version": crate::SESSION_DOCUMENT_VERSION, "id":"local", "agent":"claude",
        "mode":"interactive","cwd":"/work/example","tmux_session":"local",
        "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z",
        "runtime":{"kind":"tmux","tmux_session":"local","generation":1,
          "started_at":"2026-01-01T00:00:00Z","launch_id":"fixture","local_claude_config_dir":dir},
        "provider_resume":{"provider":"claude","session_id":PROVIDER_ID,
          "captured_at":"2026-01-01T00:00:00Z","capture_method":"fixture","resume_args":[]}
    }).to_string()).unwrap();
    let history = provider_history::stable_history_id("claude", None, PROVIDER_ID);
    // Exact-id lookup must work even before the cached empty page expires.
    assert_eq!(list(Some(PROVIDER_ID)).len(), 1);
    catalog.invalidate();
    assert_eq!(list(None).len(), 1);
    assert_eq!(
        serve_rows(&app, &history, "forward", false).await[0]["text"],
        "private question"
    );
    assert!(catalog.watch_changes(&history).is_ok());

    fs::remove_file(record.join("session.json")).unwrap();
    catalog.invalidate();
    for query in [None, Some(PROVIDER_ID)] {
        let sessions = list(query);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, history);
        assert!(!sessions[0].resumable);
    }
    assert_eq!(
        serve_rows(&app, &history, "latest", false).await[0]["text"],
        "private question"
    );
    let response = app
        .oneshot(
            Request::post(format!("/history/sessions/{history}/resume"))
                .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["code"], "history-resume-not-supported");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("private")
    );
}

fn claude_transcript(projects: &Path, text: &str) -> PathBuf {
    let project = projects.join("work");
    fs::create_dir_all(&project).unwrap();
    let path = project.join(format!("{PROVIDER_ID}.jsonl"));
    let row = json!({"type":"user","sessionId":PROVIDER_ID,"cwd":"/work/example",
        "message":{"role":"user","content":text}});
    fs::write(&path, format!("{row}\n")).unwrap();
    path
}

fn private_projects(root: &Path) -> PathBuf {
    use std::os::unix::fs::DirBuilderExt;
    let dir = root
        .join("local-claude")
        .join(uuid::Uuid::new_v4().to_string());
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .unwrap();
    dir.join("projects")
}

fn claude_catalog(root: &Path) -> (Arc<HistoryCatalog>, String) {
    let catalog = HistoryCatalog::new(
        vec![HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: root.join("shared"),
        }],
        provider_history::archive_root(root),
        provider_history::star_root(root),
    )
    .with_session_state_dir(root.to_owned());
    (
        Arc::new(catalog),
        provider_history::stable_history_id("claude", None, PROVIDER_ID),
    )
}

#[test]
fn local_claude_collision_rejects_cached_and_fresh_reads() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let shared = claude_transcript(&root.join("shared"), "shared question");
    let (cached, id) = claude_catalog(root);
    let page = cached
        .list("fixture", Some(PROVIDER_ID), Some("claude"), None, 10)
        .unwrap();
    assert_eq!(page.sessions[0].id, id);
    assert_eq!(
        history_rows(&cached, &id, 10, false).unwrap().0[0]["text"],
        "shared question"
    );
    let mut watch = cached.watch_changes(&id).ok().unwrap();
    claude_transcript(&private_projects(root), "private question");
    append_row(&shared);
    assert!(
        cached
            .list("fixture", None, Some("claude"), None, 10)
            .unwrap()
            .sessions
            .is_empty()
    );
    assert!(matches!(
        history_rows(&cached, &id, 10, false),
        Err(HistoryError::NotFound)
    ));
    assert!(matches!(
        cached.incremental_messages(&id, None, 65536),
        Err(HistoryError::NotFound)
    ));
    assert!(watch.sample(&cached, &id).is_none());
    assert!(cached.watch_changes(&id).is_err());
    assert!(matches!(
        cached.resolve_fresh(&id),
        Err(HistoryError::NotFound)
    ));

    let (fresh, _) = claude_catalog(root);
    for catalog in [cached, fresh] {
        for query in [Some(PROVIDER_ID), None] {
            let page = catalog
                .list("fixture", query, Some("claude"), None, 10)
                .unwrap();
            assert!(page.sessions.is_empty());
            assert!(matches!(
                history_rows(&catalog, &id, 10, false),
                Err(HistoryError::NotFound)
            ));
        }
        assert!(matches!(
            catalog.incremental_messages(&id, None, 65536),
            Err(HistoryError::NotFound)
        ));
        assert!(catalog.watch_changes(&id).is_err());
    }
}

#[test]
fn local_claude_collision_hides_cached_private_preview_from_shared_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    claude_transcript(&private_projects(root), "private question");
    let (catalog, id) = claude_catalog(root);
    let list = || {
        catalog
            .list("fixture", None, Some("claude"), None, 10)
            .unwrap()
            .sessions
    };
    assert_eq!(list()[0].id, id);
    claude_transcript(&root.join("shared"), "shared question");
    assert!(list().is_empty());
    assert!(matches!(
        history_rows(&catalog, &id, 10, false),
        Err(HistoryError::NotFound)
    ));
}

#[tokio::test]
async fn local_claude_collision_refuses_resume_before_launch() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    claude_transcript(&root.join("shared"), "shared question");
    claude_transcript(&private_projects(root), "private question");
    let (catalog, id) = claude_catalog(root);
    let tmux = root.join("tmux");
    fs::write(&tmux, "#!/bin/sh\ntouch \"$0.called\"\nexit 1\n").unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();
    let mut state = super::super::tests::state(root, Some(TOKEN), tmux.clone());
    Arc::get_mut(&mut state).unwrap().history_catalog = catalog;
    let response = super::super::router(state)
        .oneshot(
            Request::post(format!("/history/sessions/{id}/resume"))
                .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["code"], "history-session-not-found");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("shared and private")
    );
    assert!(!tmux.with_extension("called").exists());
}

fn append_row(path: &Path) {
    use std::io::Write;
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, r#"{{"type":"user","sessionId":"{PROVIDER_ID}","message":{{"role":"user","content":"next"}}}}"#).unwrap();
}

fn check_private_watch(invalidate: impl FnOnce(&Path, &Path)) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let projects = private_projects(root);
    let path = claude_transcript(&projects, "private question");
    let (catalog, id) = claude_catalog(root);
    let mut watch = catalog.watch_changes(&id).ok().unwrap();
    append_row(&path);
    assert_eq!(watch.sample(&catalog, &id), Some(true));
    invalidate(root, projects.parent().unwrap());
    append_row(&path);
    assert!(watch.sample(&catalog, &id).is_none());
}

#[test]
fn local_claude_open_watch_stops_at_linked_parent() {
    check_private_watch(|root, _| {
        let parent = root.join("local-claude");
        let moved = root.join("moved");
        fs::rename(&parent, &moved).unwrap();
        std::os::unix::fs::symlink(moved, parent).unwrap();
    });
}

#[test]
fn local_claude_open_watch_stops_at_public_directory() {
    check_private_watch(|_, dir| {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    });
}

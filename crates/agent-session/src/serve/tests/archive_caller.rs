use super::*;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn archive_is_incarnation_fenced_and_preserves_history_metadata() {
    let tmp = tempfile::TempDir::new().unwrap();
    let tmux = executable(
        &tmp.path().join("archive-tmux"),
        "#!/usr/bin/env sh\ncase \"$1\" in\n  display-message|has-session) printf '%s\\n' \"can't find session: archive-me\" >&2; exit 1 ;;\n  *) exit 42 ;;\nesac\n",
    );
    // The fake tmux is a shell script whose launch cannot guarantee fitting
    // the termination probe's bounded startup budget under load, so pin the
    // probe outcome it models: the session is gone (sympoies/nils-cli#2131).
    let _probe =
        crate::tmux_probe_fixture::install(&tmux, crate::tmux_probe_fixture::Probe::Stopped);
    seed_resumable_session(
        tmp.path(),
        "archive-me",
        "codex",
        "hs-codex-archive-me",
        tmp.path(),
        &["resume", "resume-session-id"],
    );
    let st = state(tmp.path(), Some(TOKEN), tmux);

    let (status, body) = call(
        router(st.clone()),
        post_json(
            "/sessions/archive-me/archive",
            Some(TOKEN),
            json!({ "expected_session_incarnation": "replacement" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "body={body}");
    assert!(
        tmp.path()
            .join("sessions/archive-me/session.json")
            .is_file()
    );

    let mut request = post_json(
        "/sessions/archive-me/archive",
        Some(TOKEN),
        json!({ "expected_session_incarnation": "never-launched-fixture" }),
    );
    request
        .headers_mut()
        .insert("x-agent-session-edge-principal", "console".parse().unwrap());
    request.headers_mut().insert(
        "x-agent-session-end-principal",
        "operator-a".parse().unwrap(),
    );
    let (status, body) = call(router(st), request).await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(
        body["data"]["archived"]["provider_session_id"],
        "resume-session-id"
    );
    // History resume reuses this id so peers addressing it still reach it.
    assert_eq!(body["data"]["archived"]["session_id"], "archive-me");
    assert!(!tmp.path().join("sessions/archive-me").exists());
    let archive = tmp.path().join("history/archives").join(format!(
        "{}.json",
        body["data"]["archived"]["history_id"].as_str().unwrap()
    ));
    assert!(archive.is_file());
    assert_eq!(
        std::fs::metadata(archive).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // Only the successful archive removed the record: one closed entry.
    let context = CliContext {
        state_dir: tmp.path().to_path_buf(),
        host: None,
    };
    assert_eq!(
        crate::board::closed_reasons_for_test(&context),
        vec![("archive-me".to_string(), "archived".to_string())]
    );
    assert_serve_lifecycle(tmp.path(), "archive-me", &[("archive", 2)]);
    let journal = crate::lifecycle::read(&context, "archive-me", 100).unwrap();
    let rows: Vec<_> = journal["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["operation"] == "archive")
        .collect();
    for row in &rows {
        assert_eq!(row["session_id"], "archive-me");
        assert!(row["timestamp"].is_string());
        assert_eq!(row["caller"]["principal"], "machine-operator");
    }
    assert_eq!(rows[0]["result"]["ok"], false);
    assert_eq!(rows[1]["result"]["ok"], true);
    assert_eq!(rows[1]["caller"]["edge_principal"], "console");
    assert_eq!(rows[1]["caller"]["end_principal"], "operator-a");
    assert!(!journal.to_string().contains(TOKEN));
    assert!(!journal.to_string().contains("replacement"));
}

#[tokio::test]
async fn archive_rejection_ignores_unverified_identity_and_body() {
    let tmp = tempfile::TempDir::new().unwrap();
    let st = state(tmp.path(), Some(TOKEN), minimal_tmux(tmp.path()));
    let mut request = post_json(
        "/sessions/private/archive",
        Some("wrong-token"),
        json!({"message":"private text"}),
    );
    request
        .headers_mut()
        .insert("x-agent-session-edge-principal", "spoof".parse().unwrap());
    let (status, _) = call(router(st.clone()), request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    st.refusals.flush();
    let journal = Value::Array(refusals(tmp.path()));
    let row = &journal[0];
    assert_eq!(row["session_id"], "private");
    assert_eq!(row["caller"]["principal"], "unauthenticated");
    assert_eq!(row["result"]["code"], "unauthorized");
    for private in ["spoof", "wrong-token", "private text"] {
        assert!(!journal.to_string().contains(private));
    }
}

#[tokio::test]
async fn archive_omits_ambiguous_or_sensitive_forwarded_names() {
    let tmp = tempfile::TempDir::new().unwrap();
    let st = state(tmp.path(), Some(TOKEN), minimal_tmux(tmp.path()));
    for edge in [TOKEN, "message text", "duplicate"] {
        let mut request = post_json("/sessions/labels/archive", Some(TOKEN), json!({}));
        request
            .headers_mut()
            .insert("x-agent-session-edge-principal", edge.parse().unwrap());
        if edge == "duplicate" {
            request
                .headers_mut()
                .append("x-agent-session-edge-principal", "second".parse().unwrap());
        }
        request.headers_mut().insert(
            "x-agent-session-end-principal",
            "unverified".parse().unwrap(),
        );
        let (status, _) = call(router(st.clone()), request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let journal = crate::lifecycle::read(&st.context, "labels", 100).unwrap();
    let rows = journal["records"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for row in rows {
        assert_eq!(row["caller"]["principal"], "machine-operator");
        assert!(row["caller"].get("edge_principal").is_none());
        assert!(row["caller"].get("end_principal").is_none());
    }
}

fn refusals(root: &Path) -> Vec<Value> {
    let dir = root.join("lifecycle/.refusals");
    ["previous.jsonl", "current.jsonl"]
        .into_iter()
        .map(|name| dir.join(name))
        .filter(|path| path.exists())
        .flat_map(|path| {
            let data = fs::read_to_string(path).unwrap();
            assert!(data.len() <= 256 * 1024);
            data.lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[tokio::test]
async fn refusal_rotation_preserves_the_attributed_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(tmp.path(), Some(TOKEN), minimal_tmux(tmp.path()));
    let app = router(st.clone());
    let uri = "/sessions/target/archive";
    let mut request = post_json(uri, Some(TOKEN), json!({}));
    request
        .headers_mut()
        .insert("x-agent-session-edge-principal", "console".parse().unwrap());
    assert_eq!(call(app.clone(), request).await.0, StatusCode::BAD_REQUEST);
    for i in 0..1500 {
        if i % 100 == 0 && i != 0 {
            st.refusals.flush();
        }
        let (status, _) = call(app.clone(), post_json(uri, None, json!({}))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    st.refusals.flush();
    let journal = crate::lifecycle::read(&st.context, "target", 1000).unwrap();
    let records = journal["records"].as_array().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["operation"], "archive");
    assert_eq!(records[0]["caller"]["edge_principal"], "console");
    assert_eq!(records[0]["result"]["code"], "invalid-json-body");
    let rows = refusals(tmp.path());
    assert!(!rows.is_empty() && rows.len() < 1500);
    assert!(rows.iter().all(|row| row["session_id"] == "target"));
    assert!(
        tmp.path()
            .join("lifecycle/.refusals/previous.jsonl")
            .is_file()
    );
}

#[tokio::test]
async fn refusals_for_unknown_ids_allocate_no_session_journals() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(tmp.path(), Some(TOKEN), minimal_tmux(tmp.path()));
    let app = router(st.clone());
    for i in 0..100 {
        let uri = format!("/sessions/unknown-{i}/archive");
        let (status, _) = call(app.clone(), post_json(&uri, None, json!({}))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    st.refusals.flush();
    let dirs = fs::read_dir(tmp.path().join("lifecycle")).unwrap();
    assert_eq!(dirs.count(), 1);
    assert_eq!(refusals(tmp.path()).len(), 100);
}

#[tokio::test]
async fn refusals_redact_unsafe_oversized_and_secret_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(tmp.path(), Some(TOKEN), minimal_tmux(tmp.path()));
    let app = router(st.clone());
    for id in ["private%20text", &"a".repeat(129), TOKEN, "wrong-token"] {
        let uri = format!("/sessions/{id}/archive");
        let request = post_json(&uri, Some("wrong-token"), json!({}));
        assert_eq!(call(app.clone(), request).await.0, StatusCode::UNAUTHORIZED);
    }
    st.refusals.flush();
    let rows = refusals(tmp.path());
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|row| row["session_id"] == "redacted"));
}

#[tokio::test]
async fn disconnected_archive_records_one_attributed_success() {
    use tokio::io::AsyncWriteExt;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::{Duration, timeout};

    let tmp = tempfile::tempdir().unwrap();
    let tmux = minimal_tmux(tmp.path());
    let _probe =
        crate::tmux_probe_fixture::install(&tmux, crate::tmux_probe_fixture::Probe::Stopped);
    let id = "disconnect";
    seed_resumable_session(
        tmp.path(),
        id,
        "codex",
        "hs-codex-disconnect",
        tmp.path(),
        &["resume", "resume-session-id"],
    );
    let st = state(tmp.path(), Some(TOKEN), tmux);
    let lock = crate::acquire_session_record_lock(&st.context, id).unwrap();
    // Observe cancellation of the HTTP future before letting the archive finish.
    let (started, mut requests) = tokio::sync::mpsc::channel(1);
    let app = router(st.clone()).layer(axum::middleware::from_fn(
        move |request: Request<Body>, next: axum::middleware::Next| {
            let started = started.clone();
            async move {
                let (guard, dropped) = tokio::sync::oneshot::channel::<()>();
                started.send(dropped).await.unwrap();
                let response = next.run(request).await;
                drop(guard);
                response
            }
        },
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut socket = TcpStream::connect(address).await.unwrap();
    let body = r#"{"expected_session_incarnation":"never-launched-fixture"}"#;
    let request = format!(
        "POST /sessions/{id}/archive HTTP/1.1\r\nHost: {address}\r\n\
         Authorization: Bearer {TOKEN}\r\nX-Agent-Session-Edge-Principal: console\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    let dropped = timeout(Duration::from_secs(5), requests.recv())
        .await
        .unwrap()
        .unwrap();
    sync_waits::wait_for_record_lock_waiter(tmp.path(), id).await;
    drop(socket);
    timeout(Duration::from_secs(5), dropped)
        .await
        .unwrap()
        .unwrap_err();
    drop(lock);

    let session = tmp.path().join("sessions").join(id);
    let rows = timeout(Duration::from_secs(10), async {
        loop {
            let journal = crate::lifecycle::read(&st.context, id, 100).unwrap();
            let rows: Vec<_> = journal["records"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["operation"] == "archive")
                .cloned()
                .collect();
            if !rows.is_empty() {
                break rows;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_default();
    server.abort();
    assert!(!session.exists());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["session_id"], id);
    assert_eq!(rows[0]["caller"]["principal"], "machine-operator");
    assert_eq!(rows[0]["caller"]["edge_principal"], "console");
    assert_eq!(rows[0]["result"]["ok"], true);
}

#[test]
fn refusal_burst_does_not_block_authenticated_archive() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(2)
        .build()
        .unwrap();
    runtime.block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let st = state(tmp.path(), Some(TOKEN), minimal_tmux(tmp.path()));
        let app = router(st.clone());
        let dir = tmp.path().join("lifecycle/.refusals");
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .unwrap();
        let lock = fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join("journal.lock"))
            .unwrap();
        lock.lock().unwrap();
        let uri = "/sessions/target/archive";
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            for _ in 0..256 {
                let response = call(app.clone(), post_json(uri, None, json!({}))).await;
                assert_eq!(response.0, StatusCode::UNAUTHORIZED);
            }
            call(app, post_json(uri, Some(TOKEN), json!({}))).await.0
        })
        .await;
        drop(lock);
        assert!(matches!(result, Ok(StatusCode::BAD_REQUEST)));
        st.refusals.flush();
        let count = refusals(tmp.path()).len();
        assert!((1..=129).contains(&count));
    });
}

#[tokio::test]
async fn cutover_delete_checks_body_before_any_native_effect() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(tmp.path(), Some(TOKEN), tmp.path().join("no-tmux"));
    let request = |body: &str, authorized: bool| {
        let mut builder = Request::builder()
            .method("DELETE")
            .uri("/sessions/ghost")
            .header("content-type", "application/json");
        if authorized {
            builder = builder.header("authorization", format!("Bearer {TOKEN}"));
        }
        builder.body(Body::from(body.to_owned())).unwrap()
    };
    for body in [
        r#"{"request_id":null}"#,
        r#"{"request_id":""}"#,
        r#"{"request_id":"private-marker#bad"}"#,
        r#"{"request_id":"one","request_id":"two"}"#,
        r#"{"grant":true}"#,
        "null",
        "[]",
        "{",
    ] {
        let (status, response) = call(router(st.clone()), request(body, true)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(!response.to_string().contains("private-marker"));
    }
    for body in ["", "{}", r#"{"request_id":"close:1.a_b-C"}"#] {
        let (status, response) = call(router(st.clone()), request(body, true)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{response}");
        assert_eq!(response["error"]["code"], "session-not-found");
    }
    let (status, _) = call(router(st), request("{", false)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[path = "cutover.rs"]
mod cutover;

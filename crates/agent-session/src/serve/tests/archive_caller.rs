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
    let journal = crate::lifecycle::read(&st.context, "private", 100).unwrap();
    let row = &journal["records"][0];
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

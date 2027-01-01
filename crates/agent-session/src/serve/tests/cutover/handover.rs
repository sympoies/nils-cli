use super::*;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn handover_routes_stay_unregistered_even_with_a_designation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    participant(root, "caller", Some(false));
    let system = root.join("system");
    fs::create_dir(&system).unwrap();
    let designation = json!({
        "schema_version":"agent-session.current-coordinator.v1",
        "coordinator":{"machine":MACHINE, "session_id":"caller",
            "session_created_at":CREATED, "session_incarnation":"launch-caller"}
    });
    fs::write(
        system.join("current-coordinator.json"),
        designation.to_string(),
    )
    .unwrap();

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state(root, Some(TOKEN), root.join("no-tmux")));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for prefix in ["sessions/caller", "coordination"] {
        for op in ["transfer", "parent"] {
            let response = client
                .post(format!("http://{addr}/{prefix}/handover/{op}/v1"))
                .bearer_auth(TOKEN)
                .json(&json!({}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
    }
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn handover_participant_requires_a_configured_relay_before_binding() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    participant(root, "caller", Some(false));
    let system = root.join("system");
    fs::create_dir(&system).unwrap();
    fs::write(
        system.join("current-coordinator.json"),
        json!({
            "schema_version":"agent-session.current-coordinator.v1",
            "coordinator":{"machine":MACHINE,"session_id":"caller",
                "session_created_at":CREATED,"session_incarnation":"launch-caller"}
        })
        .to_string(),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let app = crate::serve::remote_delivery::handover::without_relay(root, MACHINE);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for op in ["transfer", "parent"] {
        for step in ["observe", "prepare", "commit", "abort", "inspect"] {
            let response = client
                .post(format!("http://{addr}/coordination/handover/{op}/v1"))
                .bearer_auth(TOKEN)
                .json(&json!({"step":step}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response.headers()["cache-control"], "no-store");
            let data = response.json::<Value>().await.unwrap();
            assert_eq!(data["error"]["code"], "handover-evidence-unavailable");
            assert_eq!(data["error"]["details"], json!({}));
        }
    }
    for file in [
        "handover.json",
        "handover.lock",
        "handover-index.json",
        "handover-pairs",
        "handover-audits",
        "handover-denials.json",
        "handover-routine.json",
        "handover-nonces.json",
        "handover-audit.lock",
    ] {
        assert!(!root.join(file).exists());
    }
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

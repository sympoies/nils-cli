use super::*;
use pretty_assertions::assert_eq;

async fn abandoned(text: &str) -> DirectFixture {
    let fixture = DirectFixture::new("codex");
    let dir = fixture.tmp.path();
    fs::write(dir.join("codex-draft"), "").unwrap();
    fs::write(dir.join("composer"), text).unwrap();
    let (status, result) = fixture.submit("prompt/v2", fixture.body("prompt/v2")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{result}");
    assert_eq!(result["error"]["code"], "composer-not-empty");
    assert_eq!(fixture.dispatched.load(Ordering::SeqCst), 0);
    let path = dir.join("sessions/direct-reply/drafts/observation.json");
    let mut observation: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    observation["unchanged_since"] = json!(1);
    fs::write(path, observation.to_string()).unwrap();
    fixture
}

fn retry(fixture: &DirectFixture) -> Value {
    let mut body = fixture.body("prompt/v2");
    body["request_id"] = json!("direct-attempt-2");
    body
}

#[tokio::test]
async fn stale_codex_capture_saves_typed_bytes_and_dispatches_once() {
    for text in ["draft-3241-A-abcdefg", "draft-3241-A-abcdefg  ", "  café"] {
        let fixture = abandoned(text).await;
        let dir = fixture.tmp.path();
        let body = retry(&fixture);
        let (status, result) = fixture.submit("prompt/v2", body.clone()).await;
        let app = router(fixture.state.clone());
        let (_, inventory) = call(
            app.clone(),
            get_auth("/sessions/direct-reply/drafts", Some(TOKEN)),
        )
        .await;
        let drafts = inventory["data"]["drafts"].as_array().unwrap();
        assert_eq!(drafts.len(), 1);
        let id = drafts[0]["draft_id"].as_str().unwrap();
        let route = format!("/sessions/direct-reply/drafts/{id}");
        let response = app.oneshot(get_auth(&route, Some(TOKEN))).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        assert_eq!(bytes.as_ref(), text.as_bytes());
        assert_eq!(drafts[0]["cleared"], true);
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["data"]["submitted"], true);
        assert_eq!(fs::read_to_string(dir.join("composer")).unwrap(), "");
        let (_, replay) = fixture.submit("prompt/v2", body).await;
        assert_eq!(replay, result);
        assert_eq!(fixture.dispatched.load(Ordering::SeqCst), 1);
        assert_eq!(
            fs::read_to_string(dir.join("native-message")).unwrap(),
            "inspect the workspace"
        );
        assert!(!dir.join("submissions").exists());
        assert!(
            !fs::read_to_string(dir.join("transport-calls"))
                .unwrap()
                .contains("Enter")
        );
    }
}

#[tokio::test]
async fn hidden_space_added_during_codex_navigation_blocks_deletion() {
    let fixture = abandoned("draft-3241-A-abcdefg").await;
    let dir = fixture.tmp.path();
    fs::write(dir.join("append-on-home"), "").unwrap();
    let (status, _) = fixture.submit("prompt/v2", retry(&fixture)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        fs::read_to_string(dir.join("composer")).unwrap(),
        "draft-3241-A-abcdefg "
    );
    assert_eq!(fixture.dispatched.load(Ordering::SeqCst), 0);
    let calls = fs::read_to_string(dir.join("transport-calls")).unwrap();
    assert!(!calls.contains("BSpace") && !calls.contains("Enter"));
}

#[tokio::test]
async fn codex_cursor_change_inside_identical_padding_restarts_observation() {
    let fixture = abandoned("draft-3241-A-abcdefg").await;
    let dir = fixture.tmp.path();
    fs::write(dir.join("composer"), "draft-3241-A-abcdefg  ").unwrap();
    let (status, _) = fixture.submit("prompt/v2", retry(&fixture)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(fixture.dispatched.load(Ordering::SeqCst), 0);
    assert!(!dir.join("sessions/direct-reply/drafts/saved").exists());
    assert!(
        !fs::read_to_string(dir.join("transport-calls"))
            .unwrap()
            .contains("send-keys")
    );
}

#[tokio::test]
async fn padded_codex_row_with_middle_caret_refuses_without_keys() {
    let fixture = abandoned("draft-3241-A-abcdefg").await;
    let dir = fixture.tmp.path();
    fs::write(dir.join("cursor-x"), "10").unwrap();
    let (status, _) = fixture.submit("prompt/v2", retry(&fixture)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(fixture.dispatched.load(Ordering::SeqCst), 0);
    assert!(
        !dir.join("sessions/direct-reply/drafts/observation.json")
            .exists()
    );
    assert!(
        !fs::read_to_string(dir.join("transport-calls"))
            .unwrap()
            .contains("send-keys")
    );
}

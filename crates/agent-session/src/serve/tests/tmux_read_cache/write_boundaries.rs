use super::*;

fn delete(uri: &str) -> Request<Body> {
    Request::builder()
        .method("DELETE")
        .uri(uri)
        .header("authorization", format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .unwrap()
}

/// Every route that writes to a tmux session must advance the read-cache
/// generation, whatever the handler's outcome, so a reader never reuses an
/// observation that predates the write.
#[tokio::test]
async fn mutating_routes_advance_the_read_cache_generation() {
    let (temp, context) = glance_fixture();
    let tmux = executable(&temp.path().join("tmux"), "#!/bin/sh\nexit 1\n");
    let state = state(&context.state_dir, Some(TOKEN), tmux);
    let cwd = temp.path().join("cwd");
    fs::create_dir_all(&cwd).unwrap();
    let routes: Vec<(&str, Request<Body>)> = vec![
        ("delete", delete("/sessions/first")),
        (
            "resume",
            post_json("/sessions/first/resume", Some(TOKEN), json!({})),
        ),
        (
            "create",
            post_json(
                "/sessions",
                Some(TOKEN),
                json!({"agent": "claude", "id": "created", "cwd": cwd}),
            ),
        ),
    ];
    for (name, request) in routes {
        let before = state.tmux_cache.generation();
        let _ = call(router(state.clone()), request).await;
        assert!(
            state.tmux_cache.generation() > before,
            "{name} must advance the read cache generation"
        );
    }
}

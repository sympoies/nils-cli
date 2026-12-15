use super::*;
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::assert_eq;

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
    // The create route resolves a Claude account before it takes the cache
    // write guard, so an ambient account broker from the host environment
    // must not decide the route's outcome here.
    let lock = GlobalStateLock::new();
    let _claude_broker = EnvGuard::remove(&lock, "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER");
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

/// The write-boundaries contract has an inverse case: a create that fails
/// before any tmux write must leave the generation alone, because no write
/// happened and there is no stale observation to fence. A configured but
/// unreachable Claude account broker fails the create closed before the cache
/// write guard exists — the ordering that made the write-boundaries test
/// outcome depend on the ambient host broker (issue #4546).
#[tokio::test]
async fn create_with_a_failing_account_broker_does_not_advance_the_read_cache_generation() {
    let lock = GlobalStateLock::new();
    let _claude_broker = EnvGuard::set(
        &lock,
        "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER",
        r#"["/nonexistent-account-broker"]"#,
    );
    let (temp, context) = glance_fixture();
    let tmux = executable(&temp.path().join("tmux"), "#!/bin/sh\nexit 1\n");
    let state = state(&context.state_dir, Some(TOKEN), tmux);
    let cwd = temp.path().join("cwd");
    fs::create_dir_all(&cwd).unwrap();
    let before = state.tmux_cache.generation();
    let (status, body) = call(
        router(state.clone()),
        post_json(
            "/sessions",
            Some(TOKEN),
            json!({"agent": "claude", "id": "created", "cwd": cwd}),
        ),
    )
    .await;
    assert_eq!(
        body["error"]["code"], "claude-account-broker-unavailable",
        "the create route must fail closed when the broker cannot be spawned: {body}"
    );
    assert_eq!(body["ok"], json!(false), "status={status} body={body}");
    assert!(
        !status.is_success(),
        "a failed account resolution must not create a session: status={status}"
    );
    assert_eq!(
        state.tmux_cache.generation(),
        before,
        "a create that fails before any tmux write must not advance the read cache generation"
    );
}

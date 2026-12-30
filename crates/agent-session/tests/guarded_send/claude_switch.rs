use super::*;
use pretty_assertions::assert_eq;

const GUARDS: &[&str] = &[
    "--require-idle",
    "--require-empty-composer",
    "--idempotency-key",
    "guarded-switch",
];
const LIVE: &str = "state/sessions/guarded/provider-conversation.json";

fn observation(id: &str, generation: u64) -> String {
    json!({
        "schema_version":"agent-session.provider-conversation.v1",
        "provider":"claude", "runtime_id":"runtime-one",
        "runtime_generation":generation, "session_id":id
    })
    .to_string()
}

fn refused_before_paste(fixture: &Fixture, code: &str) {
    let output = fixture.send(GUARDS);
    let value = fixture.refused(&output, code);
    let details = &value["error"]["details"];
    assert_eq!(details["guard"], "identity");
    assert_eq!(details["pasted"], false);
    assert_eq!(details["submitted"], false);
    assert!(!output.stdout_text().contains("other-conversation"));
    fixture.no_delivery();
}

#[test]
fn observed_switch_overrides_idle_without_consuming_the_key() {
    for id in [
        "other-conversation",
        &format!("local:v1:{}", "a".repeat(64)),
    ] {
        let fixture = Fixture::new("claude");
        let live = fixture.root().join(LIVE);
        fs::write(&live, observation(id, 1)).unwrap();
        refused_before_paste(&fixture, "send-identity-mismatch");
        fs::write(live, observation("provider-one", 1)).unwrap();
        let output = fixture.send(GUARDS);
        assert_eq!(output.code, 0, "{}", output.stdout_text());
        assert_eq!(
            output.stdout_json()["data"]["submission"]["outcome"],
            "submitted"
        );
    }
}

#[test]
fn unreadable_observation_refuses_even_at_an_empty_prompt() {
    let fixture = Fixture::new("claude");
    fs::create_dir(fixture.root().join(LIVE)).unwrap();
    refused_before_paste(&fixture, "send-identity-unobservable");
}

#[test]
fn prior_generation_neither_blocks_nor_grants_admission() {
    let fixture = Fixture::new("claude");
    fs::write(
        fixture.root().join(LIVE),
        observation("other-conversation", 0),
    )
    .unwrap();
    let output = fixture.send(GUARDS);
    assert_eq!(output.code, 0, "{}", output.stdout_text());

    let fixture = Fixture::new("claude");
    fs::write(fixture.root().join(LIVE), observation("provider-one", 0)).unwrap();
    fs::write(fixture.root().join("composer"), "operator draft").unwrap();
    fixture.refused(&fixture.send(GUARDS), "send-composer-not-empty");
    fixture.no_delivery();
}

#[test]
fn switch_while_loading_the_buffer_prevents_paste() {
    let fixture = Fixture::new("claude");
    fs::write(
        fixture.root().join("switch-on-load"),
        observation("other-conversation", 1),
    )
    .unwrap();
    refused_before_paste(&fixture, "send-identity-mismatch");
    assert!(fixture.calls().iter().any(|call| call[0] == "load-buffer"));
}

#[test]
fn switch_during_post_paste_capture_preserves_input_without_keys() {
    let fixture = Fixture::new("claude");
    fs::write(
        fixture.root().join("switch-after-paste"),
        observation("other-conversation", 1),
    )
    .unwrap();
    let output = fixture.send(GUARDS);
    let value = fixture.refused(&output, "send-identity-mismatch");
    let details = &value["error"]["details"];
    assert_eq!(details["pasted"], true);
    assert_eq!(details["submitted"], false);
    assert_eq!(details["cleared"], false);
    assert_eq!(details["paste_removed"], false);
    assert_eq!(details["remaining_input"], "unobservable");
    let calls = fixture.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|call| call[0] == "paste-buffer")
            .count(),
        1
    );
    assert!(calls.iter().all(|call| call[0] != "send-keys"));
    assert!(!fixture.root().join("submissions").exists());
    assert_eq!(
        fs::read_to_string(fixture.root().join("composer")).unwrap(),
        "continue-fixture"
    );
}

fn fork_after_paste(capture: &str, draft: &str) -> Fixture {
    let fixture = Fixture::new("claude");
    let root = fixture.root();
    let layout = json!({
        "input": draft,
        "pane": format!("──────── @task ─\n❯ {draft}\n────────────────\n")
    });
    for name in ["mismatch-layout", "exact-layout"] {
        fs::write(root.join(name), layout.to_string()).unwrap();
    }
    fs::write(root.join("composer-mismatch-disappears-before-retry"), "").unwrap();
    fs::write(root.join("mismatch-on-capture"), capture).unwrap();

    fixture
}

#[test]
fn focused_fork_after_paste_preserves_input_without_keys() {
    // Capture 3 verifies the composer. Capture 4 watches for a response just before Enter.
    for capture in ["3", "4"] {
        let fixture = fork_after_paste(capture, "fork draft");
        let root = fixture.root();
        let output = fixture.send(GUARDS);
        assert!(
            fixture.calls().iter().all(|call| call[0] != "send-keys"),
            "capture {capture}: {}",
            output.stdout_text()
        );
        assert!(!root.join("submissions").exists());
        assert_eq!(
            fs::read_to_string(root.join("composer")).unwrap(),
            "fork draft"
        );
        let value = fixture.refused(&output, "conversation-switch-unfollowed");
        let details = &value["error"]["details"];
        assert_eq!(details["pasted"], true);
        assert_eq!(details["submitted"], false);
        assert_eq!(details["cleared"], false);
        assert_eq!(details["paste_removed"], false);
        assert_eq!(details["remaining_input"], "unobservable");
    }
}

#[test]
fn direct_enter_refuses_a_fork_even_when_the_draft_matches() {
    let fixture = fork_after_paste("2", "continue-fixture");
    let output = fixture.send(&[]);
    assert!(fixture.calls().iter().all(|call| call[0] != "send-keys"));
    assert!(!fixture.root().join("submissions").exists());
    let value = fixture.refused(&output, "conversation-switch-unfollowed");
    assert_eq!(value["error"]["details"]["pasted"], true);
    assert_eq!(value["error"]["details"]["cleared"], false);
}

#[test]
fn cleanup_watch_preserves_a_fork_draft_before_backspace() {
    // Fail the submit check, then switch after marker lookup and both cleanup reads.
    let fixture = fork_after_paste("6", "fork draft");
    fs::write(fixture.root().join("fail-post-paste-capture-once"), "2").unwrap();
    let output = fixture.send(&[]);
    assert!(fixture.calls().iter().all(|call| call[0] != "send-keys"));
    assert_eq!(
        fs::read_to_string(fixture.root().join("composer")).unwrap(),
        "fork draft"
    );
    let value = fixture.refused(&output, "send-composer-unobservable");
    let details = &value["error"]["details"];
    assert_eq!(details["pasted"], true);
    assert_eq!(details["cleared"], false);
    assert_eq!(details["paste_removed"], false);
}

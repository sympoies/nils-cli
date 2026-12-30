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

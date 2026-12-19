//! The serve daemon advertises agy creation and starts a fresh agy session.

use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};

use super::tests::{BEARER, launch_serve, launch_serve_with_env};
use super::turn_tests::{PROVIDER, harness_with};

fn sessions(url: &reqwest::Url) -> Value {
    reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(url.join("sessions").unwrap())
        .bearer_auth(BEARER)
        .send()
        .unwrap()
        .json()
        .unwrap()
}

#[test]
fn serve_advertises_agy_create_and_creates_a_fresh_agy_session() {
    let h = harness_with(PROVIDER);

    // The daemon's PATH carries no agy, so creation is not advertised.
    let (daemon, url) = launch_serve(&h.context, &h.tmux, h.home());
    let listed = sessions(&url);
    assert_ne!(listed["data"]["capabilities"]["agy_create"], true);
    drop(daemon);

    let provider = h.home().join("fake-agy");
    let (_daemon, url) = launch_serve_with_env(
        &h.context,
        &h.tmux,
        h.home(),
        &[("AGENT_SESSION_AGY_BIN", provider.as_path())],
    );
    assert_eq!(sessions(&url)["data"]["capabilities"]["agy_create"], true);

    h.sessions.lock().unwrap().push("agy-created".to_string());
    let response = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .unwrap()
        .post(url.join("sessions").unwrap())
        .bearer_auth(BEARER)
        .json(&json!({"agent": "agy", "id": "agy-created", "cwd": h.root}))
        .send()
        .unwrap();
    let status = response.status().as_u16();
    let body: Value = response.json().unwrap();
    assert_eq!(status, 200, "body={body}");
    assert_eq!(body["data"]["session"]["agent"], "agy");
    // The fixture provider runs only as `acp --stdio`, and readiness requires
    // the verified `default` mode: a Console create launches the one mode.
    assert_eq!(body["data"]["session"]["startup"]["state"], "ready");
    let record = crate::load_session_record(&h.context, "agy-created").unwrap();
    assert_eq!(
        crate::runtime_extra_string(&record, "agy_acp_version"),
        Some("1.5.32")
    );
}

fn capabilities_for(provider: &str) -> Value {
    let h = harness_with(provider);
    let binary = h.home().join("fake-agy");
    let (_daemon, url) = launch_serve_with_env(
        &h.context,
        &h.tmux,
        h.home(),
        &[("AGENT_SESSION_AGY_BIN", binary.as_path())],
    );
    sessions(&url)["data"]["capabilities"].clone()
}

#[test]
fn serve_admits_any_agy_version_that_passes_the_behavior_checks() {
    let capabilities = capabilities_for(PROVIDER);
    assert_eq!(capabilities["agy_create"], true);
    assert_eq!(capabilities["agy_version"], "1.5.32");
    assert_eq!(capabilities["agy_create_refusal"], Value::Null);
}

#[test]
fn serve_reports_the_reason_when_agy_lacks_a_launch_flag() {
    let capabilities = capabilities_for(&PROVIDER.replace("  --stdio  Run", "  --other  Run"));
    assert_eq!(capabilities["agy_create"], false);
    assert_eq!(capabilities["agy_version"], "1.5.32");
    assert_eq!(
        capabilities["agy_create_refusal"],
        json!({"code": "agy-autonomous-flags-unverified"})
    );
}

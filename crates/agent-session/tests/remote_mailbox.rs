//! Real separate-root HTTP federation acceptance, shared with installed fleet checks.

#[test]
fn agy_owned_mailbox_round_trip() {
    let (temp, _) = nils_test_support::short_socket_path("tmux.sock");
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/agy-mailbox-acceptance.mjs");
    let mut command = nils_test_support::node::command();
    command
        .arg(fixture)
        .arg(nils_test_support::bin::resolve("agent-session"))
        .arg(nils_common::process::find_in_path("tmux").expect("tmux for the ACP fixture"))
        .env("TMPDIR", temp.path());
    nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
    let output = command.output().expect("run the agy mailbox fixture");
    assert!(
        output.status.success(),
        "agy mailbox fixture failed: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nils-cli#5059: macOS timing flake")]
fn two_root_http_federation_acceptance() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/remote-mailbox-acceptance.mjs");
    let agent_session_bin = nils_test_support::bin::resolve("agent-session");
    let mut command = nils_test_support::node::command();
    command
        .arg(&fixture)
        .arg("--agent-session-bin")
        .arg(&agent_session_bin);
    if cfg!(debug_assertions) && !nils_test_support::full_test_boundaries() {
        command.arg("--short-relay-fixture");
    }
    nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
    let output = command
        .output()
        .expect("Node >=18 is required for the installed-artifact HTTP fixture");
    assert!(
        output.status.success(),
        "HTTP fixture failed: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("fixture receipt");
    pretty_assertions::assert_eq!(receipt["status"], "passed");
}

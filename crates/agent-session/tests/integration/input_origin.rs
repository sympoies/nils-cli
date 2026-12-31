use super::coordination::{capability, data, run_with_env, seed_brokers};
use sha2::{Digest, Sha256};
use std::fs;

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn classification_requires_callers_capability_and_consumes_only_its_own_record() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    fs::create_dir(&state).unwrap();
    seed_brokers(
        &state,
        &[
            (
                "alpha",
                "incarnation-alpha",
                "alpha-private-capability-material",
            ),
            (
                "beta",
                "incarnation-beta",
                "beta-private-capability-material",
            ),
        ],
    );
    let dir = state.join("input-origin");
    fs::create_dir(&dir).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    fs::write(dir.join(format!("{}.json", hash(b"alpha"))), serde_json::to_vec(&serde_json::json!([{"kind":"send", "injection_id":"injection-a", "incarnation":"incarnation-alpha", "hash":hash(b"payload"), "timestamp":now}])).unwrap()).unwrap();
    let alpha = capability(&state, "alpha");
    let beta = capability(&state, "beta");
    let digest = hash(b"payload");
    let invoke = |session: &str, cap: &str, runtime: &str| {
        run_with_env(
            tmp.path(),
            &[
                "--state-dir",
                state.to_str().unwrap(),
                "input",
                "classify",
                "--session",
                session,
                "--prompt-sha256",
                &digest,
                "--capability-file",
                cap,
                "--format",
                "json",
            ],
            &[
                ("AGENT_SESSION_ID", session),
                ("AGENT_SESSION_RUNTIME_ID", runtime),
            ],
        )
    };
    let denied = invoke("alpha", &beta, "incarnation-alpha");
    assert_ne!(denied.code, 0);
    let other = invoke("beta", &beta, "incarnation-beta");
    assert_eq!(data(&other)["source"], "unknown");
    let allowed = invoke("alpha", &alpha, "incarnation-alpha");
    assert_eq!(data(&allowed)["source"], "agent-session");
    assert_eq!(data(&allowed)["kind"], "send");
    assert_eq!(data(&allowed)["injection_id"], "injection-a");
    assert_eq!(
        data(&invoke("alpha", &alpha, "incarnation-alpha"))["source"],
        "unknown"
    );
}

#[test]
fn send_records_the_bytes_before_terminal_delivery() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    fs::create_dir(&state).unwrap();
    seed_brokers(
        &state,
        &[(
            "alpha",
            "incarnation-alpha",
            "alpha-private-capability-material",
        )],
    );
    let (tmux, log) = super::cli::fake_tmux(tmp.path());
    let sent = run_with_env(
        tmp.path(),
        &[
            "--state-dir",
            state.to_str().unwrap(),
            "send",
            "alpha",
            "--text",
            "payload",
            "--tmux-bin",
            tmux.to_str().unwrap(),
            "--format",
            "json",
        ],
        &[
            ("AGENT_SESSION_FAKE_TMUX_LOG", log.to_str().unwrap()),
            ("AGENT_SESSION_FAKE_TMUX_AGENT_SESSION_ID", "alpha"),
            ("AGENT_SESSION_FAKE_TMUX_STATE_DIR", state.to_str().unwrap()),
            ("AGENT_SESSION_FAKE_TMUX_RUNTIME_ID", "incarnation-alpha"),
        ],
    );
    assert_eq!(sent.code, 0, "{}", sent.stdout_text());
    let cap = capability(&state, "alpha");
    let digest = hash(b"payload");
    let classified = run_with_env(
        tmp.path(),
        &[
            "--state-dir",
            state.to_str().unwrap(),
            "input",
            "classify",
            "--session",
            "alpha",
            "--prompt-sha256",
            &digest,
            "--capability-file",
            &cap,
            "--format",
            "json",
        ],
        &[
            ("AGENT_SESSION_ID", "alpha"),
            ("AGENT_SESSION_RUNTIME_ID", "incarnation-alpha"),
        ],
    );
    assert_eq!(
        data(&classified)["source"],
        "agent-session",
        "{}",
        classified.stdout_text()
    );
    assert_eq!(data(&classified)["kind"], "send");
}

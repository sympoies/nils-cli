//! A confirmed clear rebinds the native notice runtime to the new provider
//! session, so the next mailbox wake still delivers natively (#4510), whichever
//! order the host reports the old conversation's end and the new one's start.
use super::composer::module_trace;
use super::*;
use pretty_assertions::assert_eq;

/// Starts the synthetic native module in the clear lifecycle and returns once
/// the module finished the clear events and is polling again. Whether it
/// rebound to the new provider session id is the test's own assertion.
fn clear_module_peer(fixture: &super::super::Fixture, order: &str) -> std::process::Child {
    let (module, _) = bind_modeled_peer(fixture);
    let mut command = nils_test_support::node::command();
    command
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude-notice-clear.mjs"))
        .arg(fixture.root())
        .arg(module)
        .arg(order)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
    let mut child = command.spawn().expect("synthetic native module");
    let ready = fixture.root().join("module-clear-ready");
    while !ready.exists() {
        if child.try_wait().unwrap().is_some() {
            let output = child.wait_with_output().unwrap();
            panic!(
                "synthetic native module exited before the clear lifecycle finished: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    child
}

#[test]
fn claude_notice_confirmed_clear_rebinds_and_delivers_the_next_notice() {
    // `end-only` is a host that reports no second start after a clear.
    for order in ["end-start", "start-end", "end-only"] {
        confirmed_clear_rebinds(order);
    }
}

fn confirmed_clear_rebinds(order: &str) {
    let fixture = super::super::Fixture::new("claude");
    let module = clear_module_peer(&fixture, order);
    let root = fixture.root();
    // The rebind contract: a confirmed clear leaves ready.json bound to the
    // new provider session id, never the stale pre-clear identity. Delivery
    // never rewrites ready.json, so this read is the durable bound state.
    let ready: Value = serde_json::from_slice(
        &fs::read(root.join("state/sessions/guarded/claude-notice/runtime-one/ready.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        ready["binding"]["provider_session_id"],
        json!("provider-two"),
        "the notice runtime must rebind to the new provider session id after a confirmed clear ({order})"
    );
    // The daemon confirms the clear: the record and the provider transcript
    // move to the new conversation the rebound module observes.
    let record_path = root.join("state/sessions/guarded/session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
    record["provider_resume"]["session_id"] = json!("provider-two");
    fs::write(&record_path, serde_json::to_vec(&record).unwrap()).unwrap();
    let transcript = root.join("provider-config/projects/synthetic/provider-two.jsonl");
    fs::write(
        &transcript,
        format!(
            "{}\n",
            json!({"type":"summary","sessionId":"provider-two","cwd":root})
        ),
    )
    .unwrap();
    let output = send_notice(&fixture, "synthetic\n");
    let trace = module_trace(module);
    assert_eq!(
        output.code,
        0,
        "{} {}",
        output.stdout_text(),
        output.stderr_text()
    );
    assert_eq!(
        output.stdout_json()["data"]["native"]["transport"],
        "claude_mod"
    );
    assert_eq!(
        output.stdout_json()["data"]["submission"]["enter_presses"],
        0
    );
    let expected = format!(
        "<!-- agent-notice:v1 kind=mailbox source=synthetic -->\n\n{MAILBOX_NOTICE_FIRST_LINE}\nsynthetic\n"
    );
    assert_eq!(trace["submits"], json!([expected]));
    assert_eq!(trace["authorizations"], 1);
    assert_eq!(trace["reports"].as_array().map(|r| r.len()), Some(1));
    assert_eq!(trace["reports"][0]["outcome"], "accepted");
    assert_eq!(
        ready["binding"]["launch"]["session_id"],
        json!("guarded"),
        "the rebind keeps the runtime launch identity"
    );
    fixture.no_delivery();
}

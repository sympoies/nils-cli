//! Native composer facts are independent of the synthetic terminal render.
use super::*;
use pretty_assertions::assert_eq;

pub(super) fn unfamiliar_screen(root: &Path) {
    fs::write(
        root.join("captured-layout"),
        json!({"input":"", "pane":"unfamiliar synthetic composer layout\n", "start":[0,0], "prefix_end":[0,0]}).to_string(),
    ).unwrap();
}

#[test]
fn non_idle_native_notice_refuses_at_admission_without_claim_or_text() {
    let fixture = super::super::Fixture::new("claude");
    let peer = Peer::start(&fixture, "accepted");
    let activity = fixture.root().join("state/sessions/guarded/activity.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&activity).unwrap()).unwrap();
    state["state"]["phase"] = json!("working");
    fs::write(activity, serde_json::to_vec(&state).unwrap()).unwrap();

    let output = send_notice(&fixture, "synthetic\n");
    let result = fixture.refused(&output, "send-session-not-idle");
    assert_eq!(result["error"]["details"]["guard"], "idle");
    assert_eq!(result["error"]["details"]["stage"], "admission");
    assert_eq!(result["error"]["details"]["pasted"], false);
    assert_eq!(result["error"]["details"]["submitted"], false);
    assert!(peer.text.lock().unwrap().is_empty());
    assert!(!peer.consumed_before_text.load(Ordering::SeqCst));
    super::refusals::no_claim(&fixture);
}

#[test]
fn queued_native_notice_waits_until_the_operator_clears_the_draft() {
    let fixture = super::super::Fixture::new("claude");
    let root = fixture.root();
    let activity = root.join("state/sessions/guarded/activity.json");
    let idle = root.join("waiting-activity");
    let idle_bytes = fs::read(&activity).unwrap();
    fs::write(&idle, &idle_bytes).unwrap();
    let mut working: Value = serde_json::from_slice(&idle_bytes).unwrap();
    working["state"]["phase"] = json!("working");
    fs::write(&activity, working.to_string()).unwrap();

    let peer = Peer::start(&fixture, "queued-draft");
    let body = "synthetic queued notice\n";
    let key = "queued-native-once";
    let output = std::thread::scope(|scope| {
        let sender = scope.spawn(|| send_notice_with_flags(&fixture, body, key, &["--queue"]));
        let deadline = Instant::now() + Duration::from_secs(5);
        // A second liveness probe means the sender retried its busy admission.
        while !sender.is_finished() && Instant::now() < deadline {
            let calls = fs::read_to_string(root.join("calls")).unwrap();
            if calls
                .lines()
                .filter(|line| line.starts_with("[\"has-session\","))
                .count()
                >= 2
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let observed_busy_retry = Instant::now() < deadline && !sender.is_finished();
        fs::write(root.join("composer"), "native human draft").unwrap();
        fs::write(root.join("cursor"), "6").unwrap();
        fs::rename(&idle, &activity).unwrap();
        let output = sender.join().unwrap();
        assert!(
            observed_busy_retry,
            "sender did not wait for the busy runtime"
        );
        output
    });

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
        "<!-- agent-notice:v1 kind=mailbox source=synthetic -->\n\n{MAILBOX_NOTICE_FIRST_LINE}\n{body}"
    );
    assert_eq!(*peer.text.lock().unwrap(), [expected]);
    assert!(peer.consumed_before_text.load(Ordering::SeqCst));
    fixture.refused(
        &send_notice_with_flags(&fixture, body, key, &["--queue"]),
        "send-idempotency-key-used",
    );
    let transcript = root.join("provider-config/projects/synthetic/provider-one.jsonl");
    assert_eq!(fs::read_to_string(transcript).unwrap().lines().count(), 2);
    assert_eq!(fs::read_to_string(root.join("composer")).unwrap(), "");
    assert_eq!(fs::read_to_string(root.join("cursor")).unwrap(), "0");
    fixture.no_delivery();
}

#[test]
fn authenticated_empty_notice_ignores_unfamiliar_screen_at_authorization() {
    for before_offer in [false, true] {
        let fixture = super::super::Fixture::new("claude");
        let peer = Peer::start(&fixture, "unfamiliar-authorization");
        if before_offer {
            unfamiliar_screen(fixture.root());
        }
        let output = send_notice(&fixture, "synthetic\n");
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
        assert_eq!(peer.text.lock().unwrap().len(), 1);
        assert!(peer.consumed_before_text.load(Ordering::SeqCst));
        fixture.no_delivery();
        assert_eq!(
            fs::read_to_string(fixture.root().join("composer")).unwrap(),
            ""
        );
    }
}

/// Starts the synthetic native module and returns once it is polling. It runs
/// until `module_trace` closes its stdin after the sender has returned, so
/// neither a slow module start nor a slow sender races a wall-clock deadline.
fn module_peer(fixture: &super::super::Fixture, mode: &'static str) -> std::process::Child {
    let (module, _) = bind_modeled_peer(fixture);
    let mut command = nils_test_support::node::command();
    command
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude-notice-composer.mjs"),
        )
        .arg(fixture.root())
        .arg(module)
        .arg(mode)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
    let mut child = command.spawn().expect("synthetic native module");
    let ready = fixture.root().join("module-ready");
    while !ready.exists() {
        if child.try_wait().unwrap().is_some() {
            let output = child.wait_with_output().unwrap();
            panic!(
                "synthetic native module exited before it was ready: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    child
}

pub(super) fn module_trace(mut child: std::process::Child) -> Value {
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn native_draft_and_cursor_refuse_before_authorization() {
    let cases: &[(&str, &[&str])] = &[
        ("draft-before", &[]),
        ("cursor-before", &[]),
        ("cursor-before", &["--queue"]),
    ];
    crate::cases::for_each_case(cases, |&(mode, flags)| {
        let fixture = super::super::Fixture::new("claude");
        let module = module_peer(&fixture, mode);
        let output = send_notice_with_flags(&fixture, "synthetic\n", "claude-native-once", flags);
        let trace = module_trace(module);
        let refusal = fixture.refused(&output, "notice-native-unavailable");
        assert_eq!(
            refusal["error"]["details"]["reason"],
            if mode == "draft-before" {
                "authorization-composer-not-empty"
            } else {
                "authorization-cursor"
            }
        );
        // One negative observation request, with no authorization granted.
        assert_eq!(trace["authorizations"], 1);
        assert_eq!(trace["submits"], json!([]));
        assert_eq!(trace["clears"], 0);
        assert!(!trace["reads"].as_array().unwrap().is_empty());
        assert_eq!(
            fs::read_to_string(fixture.root().join("composer")).unwrap(),
            if mode == "draft-before" {
                "native human draft"
            } else {
                ""
            }
        );
        super::refusals::no_claim(&fixture);
    });
}

#[test]
fn module_second_read_preserves_late_draft_and_consumed_attempt() {
    let fixture = super::super::Fixture::new("claude");
    let module = module_peer(&fixture, "draft-after");
    let output = send_notice(&fixture, "synthetic\n");
    let trace = module_trace(module);
    fixture.refused(&output, "notice-native-unconfirmed");
    assert_eq!(
        trace["reads"],
        json!([
            {"text":"", "cursor":0}, {"text":"new human draft", "cursor":15}
        ])
    );
    assert_eq!(trace["authorizations"], 1);
    assert_eq!(trace["submits"], json!([]));
    assert_eq!(trace["clears"], 0);
    assert_eq!(trace["reports"].as_array().unwrap().len(), 1);
    assert_eq!(trace["reports"][0]["outcome"], "unknown");
    assert_eq!(trace["reports"][0]["after_empty"], false);
    assert_eq!(
        fs::read_to_string(fixture.root().join("composer")).unwrap(),
        "new human draft"
    );
    fixture.refused(
        &send_notice(&fixture, "synthetic\n"),
        "send-idempotency-key-used",
    );
    fixture.no_delivery();
    assert!(
        fixture
            .root()
            .join("state/history/claude-notices/ledger.jsonl")
            .is_file()
    );
}

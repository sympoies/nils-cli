//! Structured Claude submits exercise both HTTP routes with a socket-bound tmux model.
use super::{Fixture, Value, fs, json};
use pretty_assertions::assert_eq;
use reqwest::blocking::Client;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[path = "../common/serve_fixture.rs"]
mod serve_fixture;

#[path = "structured_wrapped.rs"]
mod wrapped;

const TOKEN: &str = "synthetic-structured-prompt-token";
const TEXT: &str = "inspect the fixture";
const BOX: &str = "────────────────────────────";
const PROMPT: &str = "/sessions/guarded/prompt/v2";
const HTTP_TIMEOUT: Duration = Duration::from_secs(60);

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(None)) {
            return;
        }
        // SAFETY: this positive PID belongs to our unreaped fixture child.
        // SIGINT lets serve drain its handlers and finish their tmux probes.
        let signaled = unsafe { libc::kill(self.0.id() as libc::pid_t, libc::SIGINT) } == 0;
        let deadline = Instant::now() + Duration::from_secs(8);
        while signaled && Instant::now() < deadline {
            if self.0.try_wait().is_ok_and(|status| status.is_some()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
        if !std::thread::panicking() {
            panic!("serve fixture did not drain before teardown");
        }
    }
}

fn wait_until(ready: impl FnMut() -> bool) {
    wait_within(Duration::from_secs(15), ready);
}

fn wait_within(limit: Duration, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !ready() {
        assert!(Instant::now() < deadline, "fixture condition timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn event(root: &Path, event_id: &str, kind: &str, turn: &str) {
    let mut child = Command::new(nils_test_support::bin::resolve("agent-session"))
        .args([
            "activity", "event", "guarded", "--stdin", "--format", "json",
        ])
        .env_clear()
        .env("PATH", serve_fixture::SYSTEM_PATH)
        .env("HOME", root.join("home"))
        .env("AGENT_SESSION_STATE_DIR", root.join("state"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    write!(
        child.stdin.take().unwrap(),
        "{}",
        json!({
            "schema_version": "agent-session.turn-event.v1",
            "event_id": event_id,
            "runtime_id": "runtime-one",
            "provider": "claude",
            "provider_turn_id": turn,
            "kind": kind,
            "confidence": "authoritative"
        })
    )
    .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
}

fn submit(fixture: &Fixture, require_idle: bool, hook: bool) -> (u16, Value) {
    submit_text(fixture, require_idle, hook, TEXT)
}

fn submit_text(fixture: &Fixture, require_idle: bool, hook: bool, text: &str) -> (u16, Value) {
    let (_server, url) = start_server(fixture.root());
    post(fixture.root(), &url, require_idle, hook, text)
}

fn start_server(root: &Path) -> (Server, String) {
    let state = root.join("state");
    let endpoint = state.join("coordination/daemon-endpoint.json");
    let binary = nils_test_support::bin::resolve("agent-session");
    let mut server = Server(
        serve_fixture::command(root, &binary, &state, &root.join("tmux"), |cmd| {
            cmd.args([
                "--bind",
                "127.0.0.1:0",
                "--token",
                TOKEN,
                "--machine",
                "fixture",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        })
        .spawn()
        .unwrap(),
    );
    wait_until(|| {
        assert!(server.0.try_wait().unwrap().is_none(), "serve exited");
        endpoint.exists()
    });
    let endpoint: Value = serde_json::from_slice(&fs::read(endpoint).unwrap()).unwrap();
    let url = endpoint["url"].as_str().unwrap();
    event(root, "idle-start", "turn_started", "idle-turn");
    event(root, "idle-done", "turn_completed", "idle-turn");
    (server, url.to_owned())
}

fn post(root: &Path, url: &str, require_idle: bool, hook: bool, text: &str) -> (u16, Value) {
    let client = Client::builder()
        .no_proxy()
        .timeout(HTTP_TIMEOUT)
        .build()
        .unwrap();

    let request_ended = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let observer = hook.then(|| {
            scope.spawn(|| {
                let submitted = root.join("submissions");
                // A withheld Enter leaves only the end of the request to wait
                // for, so outlast the client instead of racing the send budget.
                wait_within(HTTP_TIMEOUT + Duration::from_secs(15), || {
                    submitted.exists() || request_ended.load(Ordering::Acquire)
                });
                if submitted.exists() {
                    event(root, "composer-hook", "turn_started", "composer-turn");
                }
            })
        });
        let response = client
            .post(format!("{url}{PROMPT}"))
            .bearer_auth(TOKEN)
            .json(&json!({
                "text": text,
                "expected_session_incarnation": "runtime-one",
                "request_id": "composer-attempt",
                "require_idle": require_idle,
            }))
            .send();
        // Before the unwrap, so a failed request also ends the observer.
        request_ended.store(true, Ordering::Release);
        if let Some(observer) = observer {
            observer.join().unwrap();
        }
        let response = response.unwrap();
        (response.status().as_u16(), response.json().unwrap())
    })
}

fn fixture(flags: &[&str], rendering: Option<&str>) -> Fixture {
    let fixture = Fixture::new("claude");
    let path = fixture.root().join("state/sessions/guarded/session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record.as_object_mut().unwrap().remove("provider_resume");
    fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
    for flag in flags {
        fs::write(fixture.root().join(flag), "").unwrap();
    }
    if let Some(rendering) = rendering {
        fs::write(fixture.root().join("render-after-paste"), rendering).unwrap();
    }
    fixture
}

fn enter_count(fixture: &Fixture) -> usize {
    fixture
        .calls()
        .iter()
        .filter(|call| call[0] == "send-keys" && call.last().is_some_and(|key| key == "Enter"))
        .count()
}

fn assert_joined_failure_preserves_owner_edit(require_idle: bool) {
    let fixture = fixture(&["fail-joined-after-paste", "inject-draft"], None);
    let (status, response) = submit(&fixture, require_idle, false);
    assert!(
        fixture.root().join("paste-completed").exists(),
        "{response}"
    );
    assert_eq!(enter_count(&fixture), 0, "{response}");
    assert_eq!(
        fs::read_to_string(fixture.root().join("composer")).unwrap(),
        format!("{TEXT} user addition")
    );
    assert!(status >= 400, "{response}");
}

#[test]
fn idle_failed_joined_capture_preserves_a_visible_owner_edit() {
    assert_joined_failure_preserves_owner_edit(true);
}

#[test]
fn direct_failed_joined_capture_preserves_a_visible_owner_edit() {
    assert_joined_failure_preserves_owner_edit(false);
}

#[test]
fn wrapped_owner_edit_with_failed_join_withholds_enter() {
    let rendered = format!("{BOX}\n❯ inspect the\n  fixture user addition\n{BOX}\n");
    for require_idle in [false, true] {
        let fixture = fixture(
            &["fail-joined-after-paste", "inject-draft"],
            Some(&rendered),
        );
        let (status, response) = submit(&fixture, require_idle, false);
        assert_eq!(enter_count(&fixture), 0, "{response}");
        assert_eq!(
            fs::read_to_string(fixture.root().join("composer")).unwrap(),
            format!("{TEXT} user addition")
        );
        assert!(status >= 400, "{response}");
    }
}

#[test]
fn owner_edit_read_while_the_paste_settles_withholds_enter() {
    // Only the idle-guarded route reads the composer while the paste settles.
    let fixture = fixture(&["inject-draft", "capture-once-after-paste"], None);
    let (status, response) = submit(&fixture, true, false);
    assert_eq!(enter_count(&fixture), 0, "{response}");
    assert!(status >= 400, "{response}");
}

#[test]
fn owner_edit_read_after_a_swallowed_enter_withholds_the_retry() {
    // Longer than the probe, so the edited composer still looks pending.
    let text = "inspect the fixture and report every issue ".repeat(3);
    let text = text.trim_end();
    for require_idle in [false, true] {
        let fixture = fixture(&["edit-shown-once-after-enter"], None);
        let (status, response) = submit_text(&fixture, require_idle, false, text);
        assert!(fixture.root().join("edit-shown").exists(), "{response}");
        assert_eq!(enter_count(&fixture), 1, "{response}");
        assert!(status >= 400, "{response}");
    }
}

#[test]
fn owned_marker_submits_long_prompt_once_with_hook() {
    let mut outcomes = Vec::new();
    for require_idle in [false, true] {
        let fixture = fixture(&["collapse-paste"], None);
        let (status, response) = submit_text(&fixture, require_idle, true, &"x".repeat(801));
        let receipt = &response["data"]["receipt"];
        outcomes.push((
            status,
            enter_count(&fixture),
            receipt["outcome"].clone(),
            receipt["delivery_proof"].clone(),
        ));
    }
    assert_eq!(
        outcomes,
        vec![(200, 1, json!("submitted"), json!("hook_turn")); 2]
    );
}

#[test]
fn owned_marker_without_joined_confirmation_is_refused_after_cleanup() {
    for require_idle in [false, true] {
        let fixture = fixture(&["collapse-paste", "fail-joined-after-paste"], None);
        let (status, response) = submit_text(&fixture, require_idle, false, &"x".repeat(801));
        assert_eq!(enter_count(&fixture), 0, "{response}");
        assert_eq!(status, if require_idle { 409 } else { 500 }, "{response}");
        let receipt = &response["error"]["details"]["receipt"];
        assert_eq!(
            receipt["composer_cleanup"],
            json!({"cleared":true,"remaining_input":"empty"}),
            "{response}"
        );
        assert_eq!(receipt["outcome"], "refused", "{response}");
    }
}

#[test]
fn visible_conflicting_composer_holds_enter() {
    let mut violations = Vec::new();
    for rendering in [
        format!("{BOX}\n❯ inspect another\n  fixture\n{BOX}\n"),
        format!("{BOX}\n❯ [Pasted text #1]\n{BOX}\n"),
        format!("{BOX}\n❯ {TEXT} [Pasted text #1]\n{BOX}\n"),
        format!("{BOX}\n❯ {TEXT}\n{BOX}\nEnter to confirm\n"),
    ] {
        for require_idle in [false, true] {
            let fixture = fixture(&[], Some(&rendering));
            let (status, response) = submit(&fixture, require_idle, false);
            assert!(
                fixture.root().join("paste-completed").exists(),
                "{response}"
            );
            if enter_count(&fixture) != 0 || status < 400 {
                violations.push(format!(
                    "require_idle={require_idle}, rendering={rendering:?}: {response}"
                ));
            }
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

#[test]
fn standalone_confirmation_dialog_is_not_an_unobservable_composer() {
    let rendered = "Do you want to proceed?\n❯ 1. Yes\n  2. No\nEsc to cancel\n";
    for require_idle in [false, true] {
        let fixture = fixture(&[], Some(rendered));
        let (status, response) = submit(&fixture, require_idle, false);
        assert!(fixture.root().join("paste-completed").exists());
        assert_eq!(enter_count(&fixture), 0, "{response}");
        assert!(status >= 400, "{response}");
    }
}

#[test]
fn failed_pane_reads_over_a_confirmation_dialog_withhold_enter() {
    let dialog = "Do you want to proceed?\n❯ 1. Yes\n  2. No\nEsc to cancel\n";
    let failures = &["fail-joined-after-paste", "fail-physical-after-paste"][..];
    let check = |flags: &[&str], rendering: Option<&str>, hook: bool, require_idle: bool| {
        let fixture = fixture(flags, rendering);
        let (_server, url) = start_server(fixture.root());
        let (status, response) = post(fixture.root(), &url, require_idle, hook, TEXT);
        assert!(fixture.root().join("paste-completed").exists());
        assert_eq!(enter_count(&fixture), 0, "{response}");
        assert_eq!(status, if require_idle { 409 } else { 500 }, "{response}");
        let receipt = &response["error"]["details"]["receipt"];
        assert_eq!(receipt["outcome"], "unknown", "{response}");
        assert_eq!(receipt["code"], "structured-prompt-outcome-unknown");
        assert_eq!(receipt["observation"], "capture-failed", "{response}");
        assert_eq!(
            receipt["composer_cleanup"],
            json!({"cleared":false,"remaining_input":"unobservable"})
        );
        assert_eq!(
            fs::read_to_string(fixture.root().join("composer")).unwrap(),
            TEXT
        );
        if rendering == Some(dialog) {
            let (_, replay) = post(fixture.root(), &url, require_idle, false, TEXT);
            assert_eq!(&replay["error"]["details"]["receipt"], receipt);
            assert_eq!(enter_count(&fixture), 0);
            assert_eq!(
                fixture
                    .calls()
                    .iter()
                    .filter(|call| call[0] == "paste-buffer")
                    .count(),
                1
            );
        }
    };
    // Each case reads until the send deadline, so run them side by side.
    std::thread::scope(|scope| {
        for (flags, rendering, hook) in [
            (failures, Some(dialog), true),
            (failures, None, true),
            (failures, None, false),
            (&[][..], Some("  \n"), false),
        ] {
            for require_idle in [true, false] {
                scope.spawn(move || check(flags, rendering, hook, require_idle));
            }
        }
    });
}

/// More reads than the paste settling window makes, so the verifier meets the
/// outage on both routes. Counted, not timed, to stay independent of load.
const OUTAGE_CAPTURES: usize = 30;

fn submit_through_outage(rendering: Option<&str>, require_idle: bool) -> (Fixture, u16, Value) {
    let fixture = fixture(&[], rendering);
    let captures = OUTAGE_CAPTURES.to_string();
    fs::write(fixture.root().join("outage-captures"), captures).unwrap();
    let (status, response) = submit(&fixture, require_idle, true);
    (fixture, status, response)
}

#[test]
fn pane_reads_that_recover_without_a_dialog_submit_once() {
    for require_idle in [false, true] {
        let (fixture, status, response) = submit_through_outage(None, require_idle);
        assert_eq!(enter_count(&fixture), 1, "{response}");
        assert_eq!(status, 200, "{response}");
        assert_eq!(response["data"]["receipt"]["outcome"], "submitted");
        assert_eq!(response["data"]["receipt"]["delivery_proof"], "hook_turn");
    }
}

#[test]
fn pane_reads_that_recover_over_a_dialog_withhold_enter() {
    let dialog = "Do you want to proceed?\n❯ 1. Yes\n  2. No\nEsc to cancel\n";
    for require_idle in [false, true] {
        let (fixture, status, response) = submit_through_outage(Some(dialog), require_idle);
        assert_eq!(enter_count(&fixture), 0, "{response}");
        assert!(status >= 400, "{response}");
        // The refusal rests on the dialog that was read, not on failed reads.
        let receipt = &response["error"]["details"]["receipt"];
        assert_eq!(receipt["observation"], Value::Null, "{response}");
    }
}

#[test]
fn unreadable_composer_after_empty_admission_submits_once_with_hook() {
    let drawn_wrap = format!("{BOX}\n❯ inspect the\n  fixture\n{BOX}\n");
    for (flags, rendering) in [
        (
            &["fail-physical-after-paste"][..],
            Some("unknown composer\n"),
        ),
        (&["fail-joined-after-paste"][..], None),
        (&[][..], Some("unknown composer\n")),
        (&[][..], Some(drawn_wrap.as_str())),
        (&["fail-joined-after-paste"][..], Some(drawn_wrap.as_str())),
    ] {
        for require_idle in [false, true] {
            let fixture = fixture(flags, rendering);
            let (status, response) = submit(&fixture, require_idle, true);
            assert_eq!(enter_count(&fixture), 1, "{response}");
            assert_eq!(status, 200, "{response}");
            assert_eq!(response["data"]["receipt"]["outcome"], "submitted");
            assert_eq!(response["data"]["receipt"]["delivery_proof"], "hook_turn");
        }
    }
}

#[test]
fn unreadable_paste_does_not_override_a_guarded_runtime_change() {
    let fixture = fixture(
        &[
            "replace-runtime-after-paste",
            "fail-joined-after-paste",
            "fail-physical-after-paste",
        ],
        None,
    );
    let (status, response) = submit(&fixture, true, false);
    assert!(fixture.root().join("paste-completed").exists());
    assert_eq!(enter_count(&fixture), 0, "{response}");
    assert_eq!(status, 409, "{response}");
    assert_eq!(
        fs::read_to_string(fixture.root().join("composer")).unwrap(),
        TEXT
    );
}

#[test]
fn unreadable_composer_after_empty_admission_stays_unknown_without_hook() {
    for (require_idle, expected_status) in [(false, 500), (true, 409)] {
        let fixture = fixture(&[], Some("unknown composer\n"));
        let (status, response) = submit(&fixture, require_idle, false);
        assert_eq!(enter_count(&fixture), 1, "{response}");
        assert_eq!(status, expected_status, "{response}");
        let receipt = &response["error"]["details"]["receipt"];
        assert_eq!(receipt["outcome"], "unknown");
        assert_eq!(receipt["composer_cleanup"]["remaining_input"], "empty");
    }
}

#[test]
fn a_claude_runtime_exit_does_not_acknowledge_a_structured_prompt() {
    for (require_idle, expected_status) in [(false, 500), (true, 409)] {
        let fixture = fixture(&["exit-after-enter"], None);
        let (status, response) = submit(&fixture, require_idle, false);
        assert_eq!(enter_count(&fixture), 1, "{response}");
        assert_eq!(status, expected_status, "{response}");
        let receipt = &response["error"]["details"]["receipt"];
        assert_eq!(receipt["outcome"], "unknown");
        assert_eq!(
            receipt["composer_cleanup"]["remaining_input"],
            "unobservable"
        );
    }
}

#[test]
fn exact_joined_single_row_pane_clear_needs_provider_proof() {
    for (require_idle, expected_status) in [(true, 409), (false, 500)] {
        let fixture = fixture(&[], None);
        let (status, response) = submit(&fixture, require_idle, false);
        assert_eq!(enter_count(&fixture), 1, "{response}");
        assert_eq!(
            fs::read_to_string(fixture.root().join("composer")).unwrap(),
            ""
        );
        assert_eq!(
            status, expected_status,
            "require_idle={require_idle}: {response}"
        );
        assert_eq!(
            response["error"]["details"]["receipt"]["outcome"],
            "unknown"
        );
    }
}

#[test]
fn exact_joined_single_row_with_hook_records_provider_proof() {
    for require_idle in [false, true] {
        let fixture = fixture(&[], None);
        let (status, response) = submit(&fixture, require_idle, true);
        assert_eq!(status, 200, "{response}");
        assert_eq!(enter_count(&fixture), 1);
        assert_eq!(response["data"]["receipt"]["outcome"], "submitted");
        assert_eq!(response["data"]["receipt"]["delivery_proof"], "hook_turn");
    }
}

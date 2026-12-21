//! Structured Claude submits exercise both HTTP routes with a socket-bound tmux model.
use super::{Fixture, Value, fs, json};
use pretty_assertions::assert_eq;
use reqwest::blocking::Client;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[path = "../common/serve_fixture.rs"]
mod serve_fixture;

const TOKEN: &str = "synthetic-structured-prompt-token";
const TEXT: &str = "inspect the fixture";
const BOX: &str = "────────────────────────────";
const PROMPT: &str = "/sessions/guarded/prompt/v2";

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

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready() {
        assert!(Instant::now() < deadline, "fixture condition timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn event(root: &std::path::Path, event_id: &str, kind: &str, turn: &str) {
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

fn serve(fixture: &Fixture) -> (Server, String) {
    let root = fixture.root();
    let state = root.join("state");
    let endpoint = state.join("coordination/daemon-endpoint.json");
    let binary = nils_test_support::bin::resolve("agent-session");
    if endpoint.exists() {
        fs::remove_file(&endpoint).unwrap();
    }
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
            .env("PYTHONDONTWRITEBYTECODE", "1")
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
    (server, endpoint["url"].as_str().unwrap().to_owned())
}

fn submit(fixture: &Fixture, require_idle: bool, hook: bool) -> (u16, Value) {
    let root = fixture.root();
    let (_server, url) = serve(fixture);
    event(root, "idle-start", "turn_started", "idle-turn");
    event(root, "idle-done", "turn_completed", "idle-turn");
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap();

    let response_received = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let observer = hook.then(|| {
            scope.spawn(|| {
                let submitted = root.join("submissions");
                wait_until(|| submitted.exists() || response_received.load(Ordering::Acquire));
                if submitted.exists() {
                    event(root, "composer-hook", "turn_started", "composer-turn");
                }
            })
        });
        let response = client
            .post(format!("{url}{PROMPT}"))
            .bearer_auth(TOKEN)
            .json(&json!({
                "text": TEXT,
                "expected_session_incarnation": "runtime-one",
                "request_id": "composer-attempt",
                "require_idle": require_idle,
            }))
            .send()
            .unwrap();
        response_received.store(true, Ordering::Release);
        if let Some(observer) = observer {
            observer.join().unwrap();
        }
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
fn unreadable_composer_after_empty_admission_submits_once_with_hook() {
    let drawn_wrap = format!("{BOX}\n❯ inspect the\n  fixture\n{BOX}\n");
    for (flags, rendering) in [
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
fn unreadable_composer_after_empty_admission_stays_unknown_without_hook() {
    for require_idle in [false, true] {
        let fixture = fixture(
            &["fail-joined-after-paste", "fail-physical-after-paste"],
            None,
        );
        let (status, response) = submit(&fixture, require_idle, false);
        assert_eq!(enter_count(&fixture), 1, "{response}");
        assert_eq!(status, 500, "{response}");
        let receipt = &response["error"]["details"]["receipt"];
        assert_eq!(receipt["outcome"], "unknown");
        assert_eq!(receipt["composer_cleanup"]["remaining_input"], "empty");
    }
}

#[test]
fn a_claude_runtime_exit_does_not_acknowledge_a_structured_prompt() {
    for require_idle in [false, true] {
        let fixture = fixture(&["exit-after-enter"], None);
        let (status, response) = submit(&fixture, require_idle, false);
        assert_eq!(enter_count(&fixture), 1, "{response}");
        assert_eq!(status, 500, "{response}");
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
    for require_idle in [true, false] {
        let fixture = fixture(&[], None);
        let (status, response) = submit(&fixture, require_idle, false);
        assert_eq!(enter_count(&fixture), 1, "{response}");
        assert_eq!(
            fs::read_to_string(fixture.root().join("composer")).unwrap(),
            ""
        );
        assert_eq!(status, 500, "require_idle={require_idle}: {response}");
        assert_eq!(
            response["error"]["details"]["receipt"]["outcome"],
            "unknown"
        );
    }
}

#[test]
fn exact_joined_single_row_with_hook_records_provider_proof() {
    for require_idle in [false, true] {
        let fixture = fixture(&["measure-structured-admission"], None);
        let (status, response) = submit(&fixture, require_idle, true);
        assert_eq!(status, 200, "{response}");
        assert_eq!(enter_count(&fixture), 1);
        assert_eq!(response["data"]["receipt"]["outcome"], "submitted");
        assert_eq!(response["data"]["receipt"]["delivery_proof"], "hook_turn");
        let timestamp = |name| {
            fs::read_to_string(fixture.root().join(name))
                .unwrap()
                .parse::<u64>()
                .unwrap()
        };
        let elapsed = timestamp("enter-ns")
            .checked_sub(timestamp("admission-ns"))
            .expect("fixture monotonic clock went backwards");
        eprintln!(
            "Structured Claude admission-to-Enter (require_idle={require_idle}): {elapsed} ns"
        );
    }
}

#[test]
fn settle_preserves_the_original_claim_while_confirmation_is_visible() {
    let fixture = fixture(
        &["fail-joined-after-paste", "fail-physical-after-paste"],
        None,
    );
    let (status, response) = submit(&fixture, false, false);
    assert!(status >= 400, "{response}");
    assert_eq!(
        response["error"]["details"]["receipt"]["outcome"],
        "unknown"
    );
    assert_eq!(enter_count(&fixture), 0, "{response}");
    let root = fixture.root();
    assert_eq!(fs::read_to_string(root.join("composer")).unwrap(), TEXT);
    fs::remove_file(root.join("fail-joined-after-paste")).unwrap();
    fs::remove_file(root.join("fail-physical-after-paste")).unwrap();
    let dialog = root.join("render-physical-after-paste");
    fs::write(
        &dialog,
        format!("{BOX}\n❯ {TEXT}\n{BOX}\nEnter to confirm\n"),
    )
    .unwrap();
    let (_server, url) = serve(&fixture);
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(25))
        .build()
        .unwrap();
    let settle = || {
        client
            .post(format!(
                "{url}{PROMPT}/composer-attempt/settle?expected_session_incarnation=runtime-one"
            ))
            .bearer_auth(TOKEN)
            .json(&json!({}))
            .send()
            .unwrap()
    };
    let response: Value = settle().json().unwrap();
    assert_eq!(enter_count(&fixture), 0, "{response}");
    assert_eq!(fs::read_to_string(root.join("composer")).unwrap(), TEXT);
    fs::remove_file(dialog).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            wait_until(|| root.join("submissions").exists());
            event(root, "settle-hook", "turn_started", "settle-turn");
        });
        let response = settle();
        let status = response.status();
        let response: Value = response.json().unwrap();
        assert!(status.is_success(), "{response}");
        assert_eq!(response["data"]["receipt"]["outcome"], "submitted");
        assert_eq!(enter_count(&fixture), 1, "{response}");
        assert_eq!(
            fixture
                .calls()
                .iter()
                .filter(|call| call[0] == "paste-buffer")
                .count(),
            1
        );
    });
}

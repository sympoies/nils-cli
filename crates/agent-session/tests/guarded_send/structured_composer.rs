//! Structured Claude submits exercise both HTTP routes with a socket-bound tmux model.
use super::{Fixture, Value, fs, json};
use pretty_assertions::assert_eq;
use reqwest::blocking::Client;
use std::io::Write;
use std::process::{Child, Command, Stdio};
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
        let _ = self.0.kill();
        let _ = self.0.wait();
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

fn submit(fixture: &Fixture, require_idle: bool, hook: bool) -> (u16, Value) {
    let root = fixture.root();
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
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap();

    std::thread::scope(|scope| {
        let observer = hook.then(|| {
            scope.spawn(|| {
                wait_until(|| root.join("submissions").exists());
                event(root, "composer-hook", "turn_started", "composer-turn");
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
fn unavailable_or_ambiguous_composer_holds_enter() {
    let mut violations = Vec::new();
    for (flags, rendering) in [
        (&["fail-joined-after-paste"][..], None),
        (
            &["fail-joined-after-paste", "fail-physical-after-paste"][..],
            None,
        ),
        (
            &[][..],
            Some(format!("{BOX}\n❯ inspect the\n  fixture\n{BOX}\n")),
        ),
        (&[][..], Some("unknown composer\n".to_owned())),
        (&[][..], Some(format!("{BOX}\n❯ \n{BOX}\n"))),
    ] {
        for require_idle in [false, true] {
            let fixture = fixture(flags, rendering.as_deref());
            let (status, response) = submit(&fixture, require_idle, false);
            assert!(
                fixture.root().join("paste-completed").exists(),
                "{response}"
            );
            if enter_count(&fixture) != 0 || status < 400 {
                violations.push(format!("require_idle={require_idle}, flags={flags:?}, rendering={rendering:?}: {response}"));
            }
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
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
        let fixture = fixture(&[], None);
        let (status, response) = submit(&fixture, require_idle, true);
        assert_eq!(status, 200, "{response}");
        assert_eq!(enter_count(&fixture), 1);
        assert_eq!(response["data"]["receipt"]["outcome"], "submitted");
        assert_eq!(response["data"]["receipt"]["delivery_proof"], "hook_turn");
    }
}

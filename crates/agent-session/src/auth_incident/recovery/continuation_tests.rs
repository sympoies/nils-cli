//! A failed turn whose session is held busy only by background work continues
//! in the running process, once, through the native notice module.
use super::*;
use crate::cli::AgentKind;
use crate::send::claude_notice::{self, runtime};
use nils_test_support::{EnvGuard, GlobalStateLock, fixture::Fixture as Isolated};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::fs::Permissions;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

mod late_calls;
mod open_cases;

const ID: &str = "background-fixture";
const LAUNCH: &str = "background-incarnation";
const CONVERSATION: &str = "provider-conversation";
const VERSION: &str = "2.1.330";
const EMPTY: &str = "────────────────────\n❯\u{a0}\n────────────────────\n  status\n";
const DRAFT: &str = "────────────────────\n❯\u{a0}unsent draft\n────────────────────\n  status\n";

fn private_dir(path: &Path) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, Permissions::from_mode(0o700)).unwrap();
}

fn executable(path: &Path, body: &str) -> PathBuf {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, Permissions::from_mode(0o755)).unwrap();
    path.to_path_buf()
}

/// A running managed Claude session bound to `alpha` at generation 1, with an
/// attached notice module.
struct Fixture {
    root: PathBuf,
    context: CliContext,
    record: SessionRecord,
    tmux: PathBuf,
    submitted: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    module: Option<JoinHandle<()>>,
    _env: [EnvGuard; 4],
    _isolated: Arc<Isolated>,
    _lock: GlobalStateLock,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.module.take().map(JoinHandle::join);
    }
}

impl Fixture {
    /// Its latest turn failed on authentication beside background work.
    fn new() -> Self {
        let fixture = Self::started();
        fixture.fail_turn("turn-1");
        fixture.native(json!({"status": "shell"}));
        fixture
    }

    fn started() -> Self {
        let lock = GlobalStateLock::new();
        let isolated = Arc::new(Isolated::new());
        let root = isolated.runtime_dir().canonicalize().unwrap();
        let context = CliContext {
            state_dir: root.clone(),
            host: None,
        };
        let env = environment(&root, &lock);
        let mut record: SessionRecord = serde_json::from_value(json!({
            "schema_version": crate::SESSION_DOCUMENT_VERSION, "id": ID, "agent": "claude",
            "mode": "interactive", "title": null, "cwd": root, "tmux_session": "as-background",
            "prompt_file": null, "log_file": null, "agent_args": [],
            "created_at": "2030-01-01T00:00:00Z", "updated_at": "2030-01-01T00:00:00Z",
            "provider_resume": {"provider": "claude", "session_id": CONVERSATION,
                "captured_at": "2030-01-01T00:00:00Z", "capture_method": "fixture",
                "resume_args": ["--resume", CONVERSATION]},
            "runtime": {"kind": "tmux", "tmux_session": "as-background", "generation": 1,
                "started_at": "2030-01-01T00:00:00Z", "launch_id": LAUNCH}
        }))
        .unwrap();
        fs::create_dir_all(session_dir(&context, ID)).unwrap();
        crate::claude_account::bind_initial(&mut record, "alpha", "explicit").unwrap();
        assert!(generation::baseline(&record).is_some());
        crate::write_session_record(&context, &record).unwrap();
        crate::activity::activate_runtime(&context, &record).unwrap();
        let tmux = tmux(&root, &context);
        let submitted = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let module = attach_module(
            &context,
            &record,
            isolated.clone(),
            submitted.clone(),
            stop.clone(),
        );
        let fixture = Self {
            root,
            context,
            record,
            tmux,
            submitted,
            stop,
            module: Some(module),
            _env: env,
            _isolated: isolated,
            _lock: lock,
        };
        fixture.hook(json!({"hook_event_name": "SessionStart", "source": "startup"}));
        fixture
    }

    fn hook(&self, mut payload: Value) {
        payload["session_id"] = json!(CONVERSATION);
        crate::activity::ingest_provider_hook_input(
            &self.context,
            AgentKind::Claude,
            None,
            crate::activity::ProviderHookInput {
                id: ID,
                runtime_id: LAUNCH,
                payload: &serde_json::to_vec(&payload).unwrap(),
                attention_authority: None,
            },
        )
        .unwrap();
    }

    fn start_turn(&self, turn: &str) {
        self.hook(
            json!({"hook_event_name": "UserPromptSubmit", "prompt": "synthetic",
            "prompt_id": turn}),
        );
    }

    fn fail_turn(&self, turn: &str) {
        self.start_turn(turn);
        self.stop_failure(turn);
    }

    fn stop_failure(&self, turn: &str) {
        self.hook(json!({"hook_event_name": "StopFailure", "prompt_id": turn,
            "error": "authentication_failed"}));
    }

    fn start_tool(&self, turn: &str) {
        self.hook(json!({"hook_event_name": "PreToolUse", "prompt_id": turn,
            "tool_name": "Bash", "tool_use_id": format!("call-{turn}"),
            "tool_input": {"command": "true"}}));
    }

    /// What `claude agents --json` reports for this conversation.
    fn native(&self, mut entry: Value) {
        entry["sessionId"] = json!(CONVERSATION);
        fs::write(self.root.join("agents.json"), json!([entry]).to_string()).unwrap();
    }

    fn publish(&self, n: u64) {
        publish(&self.root, n);
    }

    fn tick(&self, now: i64) {
        super::tick(&self.context, &self.record, &self.tmux, now).unwrap();
    }

    fn incident(&self, index: usize) -> Value {
        let path = session_dir(&self.context, ID).join(FILE);
        let store: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        store["incidents"][index].clone()
    }

    fn receipt(&self) -> Value {
        self.incident(0)["same_account_recovery"].clone()
    }

    fn submissions(&self) -> Vec<String> {
        self.submitted.lock().unwrap().clone()
    }

    /// The process and its background work were neither stopped nor typed into.
    fn assert_untouched(&self, case: &str) {
        let current = crate::load_session_record(&self.context, ID).unwrap();
        assert!(runtime_matches(&self.record, &current), "{case}");
        assert!(account_matches(&current, "alpha"), "{case}");
        let log = fs::read_to_string(self.root.join("tmux.log")).unwrap_or_default();
        for effect in ["kill-session", "new-session", "send-keys", "paste-buffer"] {
            assert!(!log.contains(effect), "{case}: {effect}\n{log}");
        }
    }
}

fn publish(root: &Path, n: u64) {
    fs::write(
        root.join("credential-state.json"),
        generation::tests::envelope(n).to_string(),
    )
    .unwrap();
}

fn inventory(root: &Path, capabilities: &[&str]) {
    fs::write(
        root.join("inventory.json"),
        json!({"schema_version": "agent-session.account-broker.v2", "provider": "claude",
            "capabilities": capabilities, "accounts": [{"account": "alpha"}, {"account": "beta"}]})
        .to_string(),
    )
    .unwrap();
}

/// Synthetic broker, usage read and session listing. Nothing here reaches a
/// provider or holds a credential value.
fn environment(root: &Path, lock: &GlobalStateLock) -> [EnvGuard; 4] {
    let alpha = root.join("alpha");
    private_dir(&alpha);
    fs::write(alpha.join(".credentials.json"), "{}").unwrap();
    inventory(root, &["credential_state_v1"]);
    publish(root, 1);
    let quoted = shell_words::quote(root.to_str().unwrap()).into_owned();
    fs::write(
        root.join("materialized.json"),
        json!({"schema_version": "agent-session.account-broker.v2", "provider": "claude",
            "account": "alpha", "config_dir": alpha})
        .to_string(),
    )
    .unwrap();
    let broker = executable(
        &root.join("broker"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$1\" >> {quoted}/broker.log\ncase \"$1\" in\n\
             list) cat {quoted}/inventory.json ;;\n\
             credential-state) cat {quoted}/credential-state.json ;;\n\
             select) cat {quoted}/selection.json ;;\n\
             materialize) cat {quoted}/materialized.json ;;\n*) exit 1 ;;\nesac\n"
        ),
    );
    let usage = json!({"schema_version": "claude-cli.diag.rate-limits.v1",
        "command": "diag rate-limits", "mode": "single", "ok": true,
        "result": {"provider": "claude", "ok": true, "source": "network"}});
    executable(
        &root.join("claude-cli"),
        &format!("#!/bin/sh\nprintf '%s\\n' '{usage}'\n"),
    );
    let agents = executable(
        &root.join("claude-agents"),
        &format!("#!/bin/sh\ncat {quoted}/agents.json\n"),
    );
    let path = std::env::join_paths(std::iter::once(root.to_path_buf()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    [
        EnvGuard::set(
            lock,
            "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER",
            &json!([broker]).to_string(),
        ),
        EnvGuard::set(lock, "PATH", path.to_str().unwrap()),
        EnvGuard::set(lock, "AGENT_SESSION_CLAUDE_BIN", agents.to_str().unwrap()),
        EnvGuard::set(lock, crate::notice::WRITERS_ENV, "1"),
    ]
}

/// A running detached pane. It never reports a pane process, so a stop cannot
/// prove one and nothing is ever signalled.
fn tmux(root: &Path, context: &CliContext) -> PathBuf {
    fs::write(root.join("screen"), EMPTY).unwrap();
    fs::write(
        root.join("env"),
        format!(
            "AGENT_SESSION_ID={ID}\nAGENT_SESSION_STATE_DIR={}\nAGENT_SESSION_RUNTIME_ID={LAUNCH}\n",
            crate::display_path(&context.state_dir)
        ),
    )
    .unwrap();
    let quoted = shell_words::quote(root.to_str().unwrap()).into_owned();
    executable(
        &root.join("tmux"),
        &format!(
            r#"#!/bin/sh
root={quoted}
printf '%s\n' "$*" >> "$root/tmux.log"
case "$1" in
  has-session | list-clients) exit 0 ;;
  capture-pane) cat "$root/screen" ;;
  show-environment)
    while [ "$#" -ge 4 ]; do
      grep "^$4=" "$root/env" || exit 1
      shift 4
      [ "$#" -eq 0 ] || shift
    done ;;
  *) exit 1 ;;
esac
"#
        ),
    )
}

/// The provider side of the notice module: it accepts every offer, so only the
/// controller's own admission can hold a continuation back.
fn attach_module(
    context: &CliContext,
    record: &SessionRecord,
    isolated: Arc<Isolated>,
    submitted: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    let root = &context.state_dir;
    let transcript = root
        .join("alpha/projects/example")
        .join(format!("{CONVERSATION}.jsonl"));
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(
        &transcript,
        format!(
            "{}\n",
            json!({"type": "summary", "sessionId": CONVERSATION, "cwd": record.cwd})
        ),
    )
    .unwrap();
    let dir = runtime::module_dir(root, record).unwrap();
    private_dir(&dir);
    private_dir(&dir.join("hooks"));
    private_dir(&root.join("agent-session"));
    let namespace = claude_notice::sha256(format!("{}\0{ID}\0{LAUNCH}", root.display()).as_bytes());
    let socket = format!("agent-session/cn-{}.sock", &namespace[..16]);
    let launch = claude_notice::Launch::from_record(record).unwrap();
    let module = claude_notice::sha256(runtime::MODULE.as_bytes());
    let nonce = "a".repeat(64);
    let binding = json!({"launch": launch, "provider": "claude",
        "provider_session_id": CONVERSATION, "provider_version": VERSION, "module_sha256": module});
    for (name, value) in [
        (
            "bootstrap.json",
            json!({"schema_version": "agent-session.claude-notice-runtime.v1", "launch": launch,
                "module_sha256": module, "provider_version": VERSION, "socket_path": root.join(&socket),
                "nonce": nonce}),
        ),
        (
            "ready.json",
            json!({"schema_version": runtime::READY_SCHEMA, "binding": binding, "nonce": nonce,
                "terminal": true, "timer_started": true}),
        ),
        (
            "offer.json",
            json!({"schema_version": runtime::OFFER_SCHEMA, "state": "idle"}),
        ),
    ] {
        crate::write_private_file(&dir.join(name), value.to_string().as_bytes()).unwrap();
    }
    crate::write_private_file(&dir.join("hooks/register.js"), runtime::MODULE.as_bytes()).unwrap();
    assert!(runtime::readiness(context, record).is_some());
    std::thread::spawn(move || {
        let mut last = Value::Null;
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
            let Some(offer) = fs::read(dir.join("offer.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .filter(|offer| offer["op"].is_string() && offer["op"] != last)
            else {
                continue;
            };
            last = offer["op"].clone();
            let Some(authorized) = post(
                &isolated,
                &socket,
                "/authorize",
                &json!({"schema_version": "agent-session.claude-notice-authorize.v1",
                    "op": last, "binding": binding, "nonce": nonce, "terminal": true,
                    "box_empty": true, "cursor": 0}),
            ) else {
                continue;
            };
            let text = authorized["text"].as_str().unwrap();
            let mut submitted = submitted.lock().unwrap();
            submitted.push(text.to_owned());
            let origin = |as_user: &str| json!({"kind": "plugin", "name": claude_notice::PLUGIN, as_user: true});
            writeln!(
                fs::OpenOptions::new()
                    .append(true)
                    .open(&transcript)
                    .unwrap(),
                "{}",
                json!({"type": "user", "sessionId": CONVERSATION, "uuid": uuid::Uuid::new_v4().to_string(),
                    "version": VERSION, "promptSource": "system", "isSidechain": false,
                    "origin": origin("asUser"), "message": {"role": "user", "content": text}})
            )
            .unwrap();
            post(
                &isolated,
                &socket,
                "/result",
                &json!({"schema_version": "agent-session.claude-notice-result.v1", "op": last,
                    "binding": binding, "nonce": nonce, "outcome": "accepted",
                    "after_empty": true, "returned_text": text, "origin": origin("as_user")}),
            );
        }
    })
}

/// One module request. A refused authorization closes the connection.
fn post(isolated: &Isolated, socket: &str, path: &str, value: &Value) -> Option<Value> {
    let mut stream =
        std::os::unix::net::UnixStream::connect(isolated.runtime_dir().join(socket)).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let body = value.to_string();
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: notice.invalid\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    let (head, body) = response.split_once("\r\n\r\n")?;
    head.starts_with("HTTP/1.1 200 ")
        .then(|| serde_json::from_str(body).unwrap())
}

#[test]
fn automatic_recovery_checks_claude_settings_before_stopping() {
    let mut fixture = Fixture::new();
    fixture.native(json!({"status": "idle"}));
    fs::write(
        fixture.root.join("rules.json"),
        r#"{"model":"fixture-only"}"#,
    )
    .unwrap();
    fixture.record.agent_args = vec!["--settings".into(), "rules.json".into()];
    crate::write_session_record(&fixture.context, &fixture.record).unwrap();
    fixture.publish(2);
    fixture.tick(100);

    let receipt = fixture.receipt();
    let journal = crate::lifecycle::read(&fixture.context, ID, 100).unwrap();
    let rows = journal["records"].as_array().unwrap();
    assert!(rows.iter().all(|row| row["operation"] != "stop"));
    assert_eq!(receipt["last_reason"], "invalid-claude-settings");
    assert_eq!(receipt["state"], "deferred_until_idle");
    fixture.assert_untouched("invalid settings");
}

#[test]
fn background_work_gets_one_continuation_in_the_running_process() {
    let fixture = Fixture::new();
    fixture.tick(100);
    assert_eq!(fixture.submissions().len(), 0, "no newer publication yet");
    fixture.publish(2);
    fixture.tick(115);

    let submitted = fixture.submissions();
    assert_eq!(submitted.len(), 1, "{}", fixture.receipt());
    let notice = crate::notice::parse_notice(&submitted[0]).unwrap();
    assert_eq!(notice.body, crate::auto_resume::CONTINUATION_MESSAGE);
    let receipt = fixture.receipt();
    assert_eq!(receipt["state"], "deferred_until_idle", "{receipt}");
    assert_eq!(receipt["last_reason"], "background_work");
    assert_eq!(receipt["continuation"], "submitted");
    assert_eq!(receipt["replayed"], false);
    fixture.assert_untouched("continued");
    let status = report::for_record(&fixture.context, &fixture.record).unwrap();
    assert_eq!(
        serde_json::to_value(status).unwrap()["reason"],
        "background_work"
    );
    // Every other input stays quarantined until the turn proves healthy, and
    // callers that wait for idle still see background work as `working`.
    assert!(ensure_input_allowed(&fixture.context, &fixture.record).is_err());
    let busy = idle::require_claude_native_idle(&fixture.record, None).unwrap_err();
    assert_eq!(busy.details().unwrap()["state"], "working");

    // A crash after the send lost the receipt's evidence of it.
    let path = session_dir(&fixture.context, ID).join(FILE);
    let mut store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    store["incidents"][0]["same_account_recovery"]
        .as_object_mut()
        .unwrap()
        .remove("continuation");
    fs::write(&path, store.to_string()).unwrap();
    fixture.tick(130);
    fixture.tick(145);
    assert_eq!(fixture.submissions().len(), 1);
    assert_eq!(fixture.receipt()["continuation"], "unknown");
    fixture.assert_untouched("after a crash");
}

#[test]
fn a_second_authentication_failure_falls_back_to_the_guarded_restart() {
    let fixture = Fixture::new();
    fixture.publish(2);
    fixture.tick(100);
    assert_eq!(fixture.submissions().len(), 1, "{}", fixture.receipt());
    fixture.fail_turn("turn-2");
    fixture.tick(115);
    // A still newer publication does not earn this incident another message.
    fixture.publish(3);
    fixture.tick(130);
    assert_eq!(fixture.submissions().len(), 1);
    assert_eq!(fixture.receipt()["state"], "deferred_until_idle");
    fixture.assert_untouched("background work still runs");

    // Once the background work ended, the restart path owns the session. This
    // pane cannot prove a stop, so it refuses there instead of deferring.
    fixture.native(json!({"status": "idle"}));
    fixture.tick(145);
    let receipt = fixture.receipt();
    assert_eq!(receipt["state"], "blocked", "{receipt}");
    assert_eq!(receipt["last_reason"], "session-termination-failed");
    assert_eq!(fixture.submissions().len(), 1);
}

#[test]
fn one_publication_continues_a_runtime_only_once() {
    let fixture = Fixture::new();
    fixture.publish(2);
    fixture.tick(100);
    assert_eq!(fixture.submissions().len(), 1, "{}", fixture.receipt());
    fixture.start_turn("turn-2");
    fixture.hook(
        json!({"hook_event_name": "Notification", "notification_type": "idle_prompt",
        "prompt_id": "turn-2"}),
    );
    fixture.tick(115);
    assert_eq!(fixture.receipt()["state"], "recovered_in_place");

    // The continued process already had this publication when it failed again.
    fixture.fail_turn("turn-3");
    fixture.tick(130);
    fixture.tick(145);
    let second = fixture.incident(1)["same_account_recovery"].clone();
    assert_eq!(second["state"], "deferred_until_idle", "{second}");
    assert_eq!(second["last_reason"], "background_work");
    assert_eq!(fixture.submissions().len(), 1);
    fixture.assert_untouched("second incident");
}

#[test]
fn foreground_work_a_prompt_or_a_draft_gets_no_continuation() {
    for (case, reason) in [
        ("running_turn", "working"),
        ("unreported_turn", "working"),
        ("open_tool", "provider-tool-pending"),
        ("permission_prompt", "permission-prompt"),
        ("draft", "background_work"),
        ("no_notice_module", "background_work"),
    ] {
        let fixture = if case == "open_tool" {
            Fixture::with_tool_left_open("shell")
        } else {
            Fixture::new()
        };
        match case {
            "running_turn" => fixture.start_turn("turn-2"),
            "unreported_turn" => fixture.native(json!({"status": "busy"})),
            "open_tool" => {}
            "permission_prompt" => fixture.native(json!({"status": "waiting",
                "waitingFor": "permission prompt"})),
            "draft" => fs::write(fixture.root.join("screen"), DRAFT).unwrap(),
            _ => {
                let dir = runtime::module_dir(&fixture.root, &fixture.record).unwrap();
                fs::remove_file(dir.join("ready.json")).unwrap();
            }
        }
        fixture.publish(2);
        fixture.tick(100);
        fixture.tick(115);
        let receipt = fixture.receipt();
        assert_eq!(receipt["state"], "deferred_until_idle", "{case}: {receipt}");
        assert_eq!(receipt["last_reason"], reason, "{case}");
        assert!(receipt["continuation"].is_null(), "{case}: {receipt}");
        assert_eq!(fixture.submissions().len(), 0, "{case}");
        fixture.assert_untouched(case);
    }
}

#[test]
fn a_publication_after_a_terminal_failover_refusal_still_continues() {
    for reason in ["publication_deadline", "capability_missing"] {
        let fixture = Fixture::new();
        if reason == "capability_missing" {
            inventory(&fixture.root, &[]);
        }
        fixture.tick(100);
        fixture.tick(220);
        assert_eq!(fixture.receipt()["last_reason"], reason);
        failover::tick(&fixture.context, &fixture.record, &fixture.tmux, 220).unwrap();
        let refusal = fixture.incident(0)["failover"].clone();
        assert_eq!(refusal["state"], "blocked_no_credential");
        assert_eq!(refusal["reason"], "policy_capability_missing");

        inventory(&fixture.root, &["credential_state_v1"]);
        fixture.publish(2);
        fixture.tick(235);
        failover::tick(&fixture.context, &fixture.record, &fixture.tmux, 235).unwrap();
        assert_eq!(
            fixture.submissions().len(),
            1,
            "{reason}: {}",
            fixture.receipt()
        );
        assert_eq!(fixture.receipt()["last_reason"], "background_work");
        // The policy refusal stands: no selection and no account switch.
        assert_eq!(fixture.incident(0)["failover"], refusal);
        let broker = fs::read_to_string(fixture.root.join("broker.log")).unwrap();
        assert!(!broker.lines().any(|verb| verb == "select"));
        fixture.assert_untouched(reason);
    }
}

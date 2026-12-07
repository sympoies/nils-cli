//! Bridge turn lifecycle against a scripted stdio provider with synthetic rows.

use std::fs;
use std::time::{Duration, Instant};

use clap::Parser;
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::tests::{BEARER, Tmux, executable, launch_serve};
use crate::{CliContext, cli};

/// Switches are files in the working directory: `finish` ends the turn,
/// `open-tool` leaves a tool call without a terminal status, `late-update`
/// emits a tool call after the response.
const PROVIDER: &str = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.5.22'; exit 0; fi
[ "$*" = "acp --sandbox" ] || exit 10
SID=f9bff36a-8b35-4a34-8be3-706623580c78
IFS= read -r line || exit 11
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r line || exit 12
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
IFS= read -r line || exit 13
printf '%s\n' '{"jsonrpc":"2.0","id":4,"result":{}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"current_mode_update","currentModeId":"plan"}}}'
waiter=
while IFS= read -r line; do
  case "$line" in
    *'"method":"session/prompt"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '%s' "$line" | grep -q '"sessionId":"'$SID'"' || exit 30
      printf '%s' "$line" | grep -q 'synthetic prompt' || exit 31
      touch prompt-seen
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/request_permission","id":31,"params":{"options":[{"kind":"allow_once","optionId":"allow"},{"kind":"reject_once","optionId":"reject"}]}}'
      IFS= read -r reply || exit 32
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"agent_message_chunk"}}}'
      if [ -f open-tool ]; then
        printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"tool_call","toolCallId":"t1","status":"in_progress"}}}'
      fi
      (
        while [ ! -f finish ]; do sleep 0.05; done
        printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
        if [ -f late-update ]; then
          sleep 0.2
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"tool_call","toolCallId":"t2","status":"in_progress"}}}'
        fi
      ) &
      waiter=$!
      ;;
    *'"method":"session/cancel"'*)
      touch cancel-seen
      [ -f ignore-cancel ] && continue
      kill $waiter 2>/dev/null
      printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"cancelled"}}'
      ;;
  esac
done
"#;

pub(super) struct Harness {
    // Fields drop in order: stop the tmux server and bridge before the
    // directory they write into is removed.
    pub(super) tmux: Tmux,
    _lock: GlobalStateLock,
    _env: Vec<EnvGuard>,
    _dir: nils_test_support::tempdir::ScopedTempDir,
    pub(super) root: std::path::PathBuf,
    pub(super) context: CliContext,
}

fn harness() -> Harness {
    harness_with(PROVIDER)
}

pub(super) fn harness_with(provider: &str) -> Harness {
    let lock = GlobalStateLock::new();
    let (dir, tmux_socket) = nils_test_support::short_socket_path("tmux.sock");
    let root = dir.path().canonicalize().unwrap();
    let tmux_bin = nils_common::process::find_in_path("tmux").unwrap();
    let tmux = Tmux(root.join("tmux"));
    executable(
        &tmux.0,
        &format!(
            "#!/bin/sh\nexec {} -S {} -f /dev/null \"$@\"\n",
            shell_words::quote(tmux_bin.to_str().unwrap()),
            shell_words::quote(tmux_socket.to_str().unwrap()),
        ),
    );
    executable(&root.join("fake-agy"), provider);
    let settings = root.join(".gemini/antigravity-cli/settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(
        &settings,
        br#"{"agentMode":"plan","toolPermission":"strict","permissions":{"allow":[],"ask":["command(*)"]}}"#,
    )
    .unwrap();
    std::os::unix::fs::PermissionsExt::set_mode(
        &mut fs::metadata(&settings).unwrap().permissions(),
        0o600,
    );
    fs::set_permissions(
        &settings,
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .unwrap();
    let env = vec![
        EnvGuard::set(&lock, "HOME", root.to_str().unwrap()),
        EnvGuard::set(
            &lock,
            "AGENT_HOME",
            root.join("agent-home").to_str().unwrap(),
        ),
        EnvGuard::set(&lock, "XDG_RUNTIME_DIR", root.to_str().unwrap()),
        EnvGuard::remove(&lock, "TMUX"),
        EnvGuard::remove(&lock, "AGENT_SESSION_ID"),
        EnvGuard::remove(&lock, "AGENT_SESSION_BIN"),
        EnvGuard::remove(&lock, "AGENT_RUNTIME_TRUSTED_CLI_ROOT"),
        EnvGuard::remove(&lock, "AGENT_SESSION_AGY_MODEL"),
    ];
    let context = CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    Harness {
        _lock: lock,
        _env: env,
        _dir: dir,
        root,
        context,
        tmux,
    }
}

impl Harness {
    fn start(&self, id: &str) -> Value {
        self.start_with(id, &[])
    }

    /// Switches the scripted provider reads when it receives the prompt.
    pub(super) fn start_with(&self, id: &str, switches: &[&str]) -> Value {
        self.launch(id, switches, true)
    }

    /// A session with no initial prompt starts idle.
    pub(super) fn start_idle(&self, id: &str) -> Value {
        self.launch(id, &[], false)
    }

    fn launch(&self, id: &str, switches: &[&str], initial_prompt: bool) -> Value {
        for switch in switches {
            self.touch(switch);
        }
        let provider = self.root.join("fake-agy");
        let mut argv = vec![
            "agent-session",
            "start",
            "--agent",
            "agy",
            "--id",
            id,
            "--cwd",
            self.root.to_str().unwrap(),
            "--tmux-bin",
            self.tmux.0.to_str().unwrap(),
            "--agent-bin",
            provider.to_str().unwrap(),
        ];
        if initial_prompt {
            argv.extend(["--prompt", "synthetic prompt"]);
        }
        let cli = cli::Cli::try_parse_from(argv).unwrap();
        let cli::Command::Start(args) = cli.command else {
            panic!("start command")
        };
        let started = crate::start_session(
            &self.context,
            *args,
            crate::StartFailureDisposition::ReturnError,
        );
        assert_eq!(started.as_ref().err().map(crate::CliError::code), None);
        serde_json::to_value(started.unwrap().result).unwrap()
    }

    pub(super) fn turn_state(&self, id: &str) -> Value {
        let record = crate::load_session_record(&self.context, id).unwrap();
        let view = crate::activity::activity_status_for_record(&self.context, &record).unwrap();
        serde_json::to_value(view.turn_state).unwrap()
    }

    pub(super) fn wait_phase(&self, id: &str, phase: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let state = self.turn_state(id);
            if state["phase"] == phase {
                return state;
            }
            assert!(
                Instant::now() < deadline,
                "phase stayed {} instead of {phase}",
                state["phase"]
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Projection is ordered but asynchronous: wait for the count to land.
    pub(super) fn wait_denials(&self, id: &str, count: u64) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let state = self.turn_state(id);
            if state["current_turn"]["restricted_denial_count"] == count {
                return state;
            }
            assert!(
                Instant::now() < deadline,
                "denial count never reached {count}"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    pub(super) fn touch(&self, name: &str) {
        fs::write(self.root.join(name), b"").unwrap();
    }

    pub(super) fn wait_file(&self, name: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.root.join(name).exists() {
            assert!(Instant::now() < deadline, "{name} never appeared");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn interrupt(&self, incarnation: &Value) -> (u16, Value) {
        let (_daemon, url) = launch_serve(&self.context, &self.tmux, &self.root);
        interrupt_via(&url, incarnation)
    }
}

fn interrupt_via(url: &reqwest::Url, incarnation: &Value) -> (u16, Value) {
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let response = client
        .post(url.join("sessions/agy-turn/interrupt").unwrap())
        .bearer_auth(BEARER)
        .json(&json!({"expected_session_incarnation": incarnation}))
        .send()
        .unwrap();
    (
        response.status().as_u16(),
        response.json::<Value>().unwrap(),
    )
}

fn pane(h: &Harness, id: &str) -> String {
    let record = crate::load_session_record(&h.context, id).unwrap();
    crate::capture_visible_pane(
        &h.tmux.0,
        &crate::managed_tmux_pane_target(&record.tmux_session),
    )
    .unwrap_or_default()
}

#[test]
fn initial_prompt_projects_work_denials_and_completion() {
    let h = harness();
    h.start("agy-turn");
    h.wait_file("prompt-seen");
    h.wait_phase("agy-turn", "working");
    let working = h.wait_denials("agy-turn", 1);
    assert_eq!(working["current_turn"]["restricted_denial_count"], 1);
    assert!(working["last_turn"].is_null());

    h.touch("finish");
    let waiting = h.wait_phase("agy-turn", "waiting");
    assert_eq!(waiting["last_turn"]["outcome"], "completed");
    assert_eq!(waiting["last_turn"]["restricted_denial_count"], 1);
    assert!(waiting["current_turn"].is_null());
    let capture = pane(&h, "agy-turn");
    assert!(!capture.contains("synthetic prompt"));
}

#[test]
fn interrupt_cancels_only_the_active_turn_with_typed_outcomes() {
    let h = harness();
    let view = h.start("agy-turn");
    let incarnation = view["session_incarnation"].clone();
    h.wait_file("prompt-seen");
    h.wait_phase("agy-turn", "working");

    let (status, stale) = h.interrupt(&json!("stale-incarnation"));
    assert_eq!(
        (status, stale["error"]["code"].clone()),
        (409, json!("session-incarnation-conflict"))
    );
    assert!(!h.root.join("cancel-seen").exists());

    let (status, body) = h.interrupt(&incarnation);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["outcome"], "interrupted");
    assert!(h.root.join("cancel-seen").is_file());
    let waiting = h.wait_phase("agy-turn", "waiting");
    assert_eq!(waiting["last_turn"]["outcome"], "interrupted");

    fs::remove_file(h.root.join("cancel-seen")).unwrap();
    let (status, body) = h.interrupt(&incarnation);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["outcome"], "no_active_turn");
    assert!(!h.root.join("cancel-seen").exists());
}

#[test]
fn open_tool_work_keeps_admission_closed_after_the_response() {
    let h = harness();
    let view = h.start_with("agy-turn", &["open-tool"]);
    h.wait_file("prompt-seen");
    h.wait_phase("agy-turn", "working");
    h.touch("finish");
    // The prompt response arrived, but a tool call has no terminal status.
    std::thread::sleep(Duration::from_millis(1500));
    let state = h.turn_state("agy-turn");
    assert_eq!(state["phase"], "working");
    assert!(state["last_turn"].is_null());
    let (status, body) = h.interrupt(&view["session_incarnation"]);
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (503, json!("agy-interrupt-unavailable"))
    );
}

#[test]
fn background_update_after_completion_closes_admission() {
    let h = harness();
    let view = h.start_with("agy-turn", &["late-update"]);
    h.wait_file("prompt-seen");
    h.wait_phase("agy-turn", "working");
    h.touch("finish");
    std::thread::sleep(Duration::from_millis(1500));
    // Completion is observed, but later provider work must close control.
    assert_eq!(h.turn_state("agy-turn")["phase"], "waiting");
    let (status, body) = h.interrupt(&view["session_incarnation"]);
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (503, json!("agy-interrupt-unavailable"))
    );
}

fn set_record(h: &Harness, change: impl FnOnce(&mut crate::SessionRecord)) {
    let mut record = crate::load_session_record(&h.context, "agy-turn").unwrap();
    change(&mut record);
    crate::write_session_record(&h.context, &record).unwrap();
}

#[test]
fn unsupported_and_target_changed_refusals_are_typed() {
    let h = harness();
    let view = h.start("agy-turn");
    let incarnation = view["session_incarnation"].clone();
    h.wait_file("prompt-seen");
    h.wait_phase("agy-turn", "working");
    let (_daemon, url) = launch_serve(&h.context, &h.tmux, &h.root);

    let original = crate::load_session_record(&h.context, "agy-turn").unwrap();
    set_record(&h, |record| {
        record
            .runtime
            .as_mut()
            .unwrap()
            .extra
            .insert("agy_acp_profile".into(), json!("not-a-verified-profile"));
    });
    let (status, body) = interrupt_via(&url, &incarnation);
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (409, json!("agy-interrupt-unsupported"))
    );

    set_record(&h, |record| *record = original.clone());
    set_record(&h, |record| {
        record.runtime.as_mut().unwrap().generation += 1
    });
    let (status, body) = interrupt_via(&url, &incarnation);
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (409, json!("agy-interrupt-target-changed"))
    );
    assert!(!h.root.join("cancel-seen").exists());
}

#[test]
fn concurrent_interrupt_is_busy_and_an_ignored_cancel_is_outcome_unknown() {
    let h = harness();
    let view = h.start_with("agy-turn", &["ignore-cancel"]);
    let incarnation = view["session_incarnation"].clone();
    h.wait_file("prompt-seen");
    h.wait_phase("agy-turn", "working");
    let (_daemon, url) = launch_serve(&h.context, &h.tmux, &h.root);

    let first = {
        let (url, incarnation) = (url.clone(), incarnation.clone());
        std::thread::spawn(move || interrupt_via(&url, &incarnation))
    };
    h.wait_file("cancel-seen");
    let (status, body) = interrupt_via(&url, &incarnation);
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (409, json!("agy-interrupt-busy"))
    );
    // The provider never ends the prompt, so the first request has no proof.
    let (status, body) = first.join().unwrap();
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (502, json!("agy-interrupt-outcome-unknown"))
    );
}

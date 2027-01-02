//! Bridge turn lifecycle against a scripted stdio provider with synthetic rows.

use std::fs;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use clap::Parser;
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::tests::{BEARER, Tmux, executable, launch_serve};
use crate::{CliContext, CliError, cli};

/// Switches are files in the working directory: `finish` ends the turn,
/// `open-tool` leaves a tool call without a terminal status, `late-update`
/// emits a tool call after the response.
pub(super) const PROVIDER: &str = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.5.32'; exit 0; fi
if [ "$*" = "acp --help" ]; then echo '  --stdio  Run over stdio'; exit 0; fi
[ "$*" = "acp --stdio" ] || exit 10
SID=f9bff36a-8b35-4a34-8be3-706623580c78
IFS= read -r line || exit 11
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r line || exit 12
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
IFS= read -r line || exit 13
printf '%s\n' '{"jsonrpc":"2.0","id":5,"result":{}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"current_mode_update","currentModeId":"default"}}}'
waiter=
while IFS= read -r line; do
  case "$line" in
    *'"method":"session/prompt"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '%s' "$line" | grep -q '"sessionId":"'$SID'"' || exit 30
      printf '%s' "$line" | grep -q 'synthetic prompt' || exit 31
      touch prompt-seen
      if [ -f question ]; then
        while IFS= read -r update; do
          printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":%s}}\n' "$SID" "$update"
        done < question
        continue
      fi
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/request_permission","id":31,"params":{"sessionId":"'$SID'","options":[{"kind":"allow_once","optionId":"allow"},{"kind":"reject_once","optionId":"reject"}]}}'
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
      if [ -f question ]; then
        printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"tool_call_update","toolCallId":"q1","status":"failed"}}}'
      else
        kill $waiter 2>/dev/null
      fi
      printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"cancelled"}}'
      ;;
  esac
done
"#;

pub(crate) struct Harness {
    // Harness::drop stops the launched sessions before the fields drop: the
    // tmux server stop, then the scoped tempdir they write into is removed.
    pub(crate) tmux: Tmux,
    pub(crate) sessions: Mutex<Vec<String>>,
    pub(crate) lock: GlobalStateLock,
    _env: Vec<EnvGuard>,
    _dir: nils_test_support::tempdir::ScopedTempDir,
    pub(crate) root: std::path::PathBuf,
    pub(crate) provider: std::path::PathBuf,
    pub(crate) context: CliContext,
}

impl Drop for Harness {
    fn drop(&mut self) {
        // #4509: a provider-side process can outlive the test body — a turn
        // still running, a writer subshell mid-iteration. Stop every session
        // this harness launched and wait for the recorded bridge and provider
        // processes to be gone before the scoped tempdir drops: a writer that
        // is still alive recreates entries in the harness root while
        // remove_dir_all runs and fails the drop. The pane process group takes
        // SIGKILL so writers that ignore SIGHUP cannot survive the teardown.
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for id in sessions.iter() {
            let Ok(record) = crate::load_session_record(&self.context, id) else {
                continue;
            };
            let target = crate::exact_tmux_target(&record.tmux_session);
            // A live session means the pane tree is live and belongs to this
            // launch (the persisted identity carries this launch id), so the
            // recorded process group is still this tree's: SIGKILL it before
            // any member is reaped and the group id could be reused.
            let session_alive = Command::new(&self.tmux.0)
                .arg("has-session")
                .arg("-t")
                .arg(&target)
                .output()
                .is_ok_and(|output| output.status.success());
            let group = crate::persisted_tmux_runtime_identity(&record)
                .ok()
                .flatten()
                .and_then(|identity| identity.process_group_id);
            if session_alive
                && let Some(group) = group
                && group > 1
            {
                let _ = unsafe { libc::kill(-group, libc::SIGKILL) };
            }
            let _ = Command::new(&self.tmux.0)
                .arg("kill-session")
                .arg("-t")
                .arg(&target)
                .output();
            // verify_stopped is zombie-aware and portable: it confirms the
            // recorded bridge and provider incarnations are gone.
            let deadline = Instant::now() + Duration::from_secs(10);
            while super::control::verify_stopped(&record).is_err() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

fn harness() -> Harness {
    harness_with(PROVIDER)
}

pub(crate) fn harness_with(provider: &str) -> Harness {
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
    let provider_path = root.join("fake-agy");
    executable(&provider_path, provider);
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
        // The renewal wait is minutes in production; tests inject a short
        // limit so an expired login reaches the end of the wait quickly.
        EnvGuard::set(&lock, "NILS_AGENT_SESSION_TEST_AGY_RENEWAL_WAIT_MS", "2500"),
    ];
    let context = CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let git = nils_test_support::fixture::Fixture::new();
    let status = git
        .command("git")
        .current_dir(&workspace)
        .args(["init", "--quiet"])
        .status()
        .unwrap();
    assert!(status.success());
    Harness {
        tmux,
        sessions: Mutex::new(Vec::new()),
        lock,
        _env: env,
        _dir: dir,
        root: workspace,
        provider: provider_path,
        context,
    }
}

impl Harness {
    fn start(&self, id: &str) -> Value {
        self.start_with(id, &[])
    }

    /// Switches the scripted provider reads when it receives the prompt.
    pub(crate) fn start_with(&self, id: &str, switches: &[&str]) -> Value {
        self.launch(id, switches, true)
    }

    /// A session with no initial prompt starts idle.
    /// The provider home: HOME, agy settings and AGENT_HOME live here,
    /// outside the workspace.
    pub(crate) fn home(&self) -> &std::path::Path {
        self.provider.parent().unwrap()
    }

    pub(crate) fn start_idle(&self, id: &str) -> Value {
        self.launch(id, &[], false)
    }

    /// A session with no initial prompt; a refusal is observable, so a
    /// refused launch still exercises its own failure path.
    pub(super) fn start_idle_outcome(&self, id: &str) -> Result<Value, CliError> {
        self.launch_outcome(id, &[], false)
    }

    fn launch(&self, id: &str, switches: &[&str], initial_prompt: bool) -> Value {
        let started = self.launch_outcome(id, switches, initial_prompt);
        assert_eq!(started.as_ref().err().map(CliError::code), None);
        started.unwrap()
    }

    fn launch_outcome(
        &self,
        id: &str,
        switches: &[&str],
        initial_prompt: bool,
    ) -> Result<Value, CliError> {
        for switch in switches {
            self.touch(switch);
        }
        self.launch_with(id, &[], initial_prompt)
    }

    /// Start with extra `start` arguments; a refusal is returned, not asserted.
    pub(super) fn launch_with(
        &self,
        id: &str,
        extra: &[&str],
        initial_prompt: bool,
    ) -> Result<Value, CliError> {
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
            self.provider.to_str().unwrap(),
        ];
        if initial_prompt {
            argv.extend(["--prompt", "synthetic prompt"]);
        }
        argv.extend(extra);
        let cli = cli::Cli::try_parse_from(argv).unwrap();
        let cli::Command::Start(mut args) = cli.command else {
            panic!("start command")
        };
        crate::agy::select_account(&mut args)?;
        let started = crate::start_session(
            &self.context,
            *args,
            crate::StartFailureDisposition::ReturnError,
        );
        let started = started?;
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(id.to_string());
        Ok(serde_json::to_value(started.result).unwrap())
    }

    pub(super) fn turn_state(&self, id: &str) -> Value {
        let record = crate::load_session_record(&self.context, id).unwrap();
        let view = crate::activity::activity_status_for_record(&self.context, &record).unwrap();
        serde_json::to_value(view.turn_state).unwrap()
    }

    pub(crate) fn wait_phase(&self, id: &str, phase: &str) -> Value {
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

    /// A send receipt can precede turn projection. Startup or the previous
    /// turn can still show waiting. Pass Value::Null for the first turn.
    pub(crate) fn wait_next_result(&self, id: &str, previous: &Value) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let state = self.turn_state(id);
            let last = &state["last_turn"];
            if last.is_object()
                && last["provider_turn_id"] != previous["last_turn"]["provider_turn_id"]
            {
                return state;
            }
            assert!(Instant::now() < deadline, "{state}");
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

    pub(crate) fn touch(&self, name: &str) {
        fs::write(self.root.join(name), b"").unwrap();
    }

    pub(super) fn wait_file(&self, name: &str) {
        self.wait_file_with_timeout(name, Duration::from_secs(10));
    }

    /// Like [`Self::wait_file`] with an explicit bound. Reserved for setups
    /// whose cost is not the contract under test, so a slow host does not
    /// fail them at the shared 10 s limit.
    pub(super) fn wait_file_with_timeout(&self, name: &str, timeout: Duration) {
        let deadline = Instant::now() + timeout;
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

// agy 1.6.4 reports a tool and text, without a permission request.
fn question_updates(name: &str) -> [Value; 3] {
    [
        json!({"sessionUpdate":"tool_call","toolCallId":"q1","kind":"other",
            "name":name,"status":"in_progress"}),
        json!({"sessionUpdate":"tool_call_update","toolCallId":"q1","status":"pending"}),
        json!({"sessionUpdate":"agent_message_chunk","content":{
            "type":"text","text":"Which color?\n1. Blue\n2. Green"}}),
    ]
}

#[test]
fn pending_question_signals_attention_and_keeps_interrupt_available() {
    use super::clear::Conversation;
    use super::turn::{Tracker, View};
    use crate::activity::TurnEventKind;

    for (name, expected) in [
        ("other_tool", None),
        ("ask_question", Some(TurnEventKind::AttentionRequested)),
    ] {
        let view = std::sync::Arc::new(Mutex::new(View::Idle));
        let mut tracker = Tracker::new(Conversation::new("conversation"), view.clone());
        let (request, _) = tracker.begin().unwrap();
        let mut observe = |update| {
            tracker
                .observe(&json!({"method":"session/update",
                    "params":{"sessionId":"conversation","update":update}}))
                .map(|event| event.kind)
        };
        let [start, pending, text] = question_updates(name);
        assert_eq!(observe(start), None);
        let signal = observe(pending.clone());
        assert_eq!(observe(text), None);
        assert_eq!(observe(pending), None);
        assert_eq!(*view.lock().unwrap(), View::Active);
        let (reply, _result) = tokio::sync::oneshot::channel();
        assert_eq!(tracker.arm_interrupt(reply), Some(request));
        assert_eq!(signal, expected, "{name}");
        let mut finish = |id| {
            tracker.observe(&json!({"method":"session/update","params":{
                "sessionId":"conversation","update":{"sessionUpdate":"tool_call_update",
                "toolCallId":id,"status":"completed"}}}))
        };
        assert!(finish("unrelated").is_none());
        assert_eq!(
            finish("q1").map(|event| event.kind),
            expected.map(|_| TurnEventKind::AttentionCleared)
        );
    }
}

#[test]
fn question_attention_clears_with_its_own_key_on_resume_and_failure() {
    use super::clear::Conversation;
    use super::turn::{Tracker, View};
    use crate::activity::TurnEventKind::{AttentionCleared, AttentionRequested};

    let view = std::sync::Arc::new(Mutex::new(View::Idle));
    let mut tracker = Tracker::new(Conversation::new("conversation"), view);
    tracker.begin().unwrap();
    let mut observe = |update| {
        tracker
            .observe(&json!({"method":"session/update",
                "params":{"sessionId":"conversation","update":update}}))
            .map(|event| (event.kind, event.question.unwrap()))
    };
    let [start, pending, _] = question_updates("ask_question");
    assert_eq!(observe(start), None);
    let mut keys = Vec::new();
    for end in ["in_progress", "failed"] {
        let (kind, key) = observe(pending.clone()).unwrap();
        assert_eq!(kind, AttentionRequested);
        let ended = json!({"sessionUpdate":"tool_call_update","toolCallId":"q1","status":end});
        assert_eq!(observe(ended), Some((AttentionCleared, key)), "{end}");
        keys.push(key);
    }
    assert_ne!(keys[0], keys[1]);
}

#[test]
fn open_question_projects_clarification_and_receives_cancel() {
    let h = harness();
    let frames: String = question_updates("ask_question")
        .iter()
        .map(|update| format!("{update}\n"))
        .collect();
    fs::write(h.root.join("question"), frames).unwrap();
    let view = h.start("agy-turn");
    let state = h.wait_phase("agy-turn", "needs_input");
    let current = &state["current_turn"];
    assert_eq!(current["attention"]["kind"], "clarification");
    assert_eq!(current["attention"]["pending_count"], 1);
    assert_eq!(current["restricted_denial_count"], 0);
    assert!(state["last_turn"].is_null());
    assert!(!state.to_string().contains("Which color"));

    // The fake provider scripts a failed call followed by a cancelled response.
    let (status, body) = h.interrupt(&view["session_incarnation"]);
    assert!(h.root.join("cancel-seen").is_file());
    assert_eq!(status, 200);
    assert_eq!(body["data"]["outcome"], "interrupted");
    let waiting = h.wait_phase("agy-turn", "waiting");
    assert_eq!(waiting["last_turn"]["outcome"], "interrupted");
    assert!(waiting["current_turn"].is_null());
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
fn target_changed_refusal_is_typed() {
    let h = harness();
    let view = h.start("agy-turn");
    let incarnation = view["session_incarnation"].clone();
    h.wait_file("prompt-seen");
    h.wait_phase("agy-turn", "working");
    let (_daemon, url) = launch_serve(&h.context, &h.tmux, h.home());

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
    let (_daemon, url) = launch_serve(&h.context, &h.tmux, h.home());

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

/// The deterministic form of the #4509 tempdir leak. A provider whose writer
/// keeps creating a new file in the harness root while the session is live
/// races `ScopedTempDir::drop`: a writer that outlives the harness makes the
/// directory non-empty at teardown. A slow hosted runner hits this class of
/// race when a provider-side process is still writing at drop time; the
/// writer here ignores SIGHUP so it survives the tmux hangup teardown and the
/// race reproduces on every platform. The harness must stop the provider-side
/// processes before the scoped tempdir drops.
#[test]
fn a_live_provider_writer_is_stopped_before_the_scoped_tempdir_is_removed() {
    let provider = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.5.32'; exit 0; fi
if [ "$*" = "acp --help" ]; then echo '  --stdio  Run over stdio'; exit 0; fi
[ "$*" = "acp --stdio" ] || exit 10
# Create the teardown backlog before the first sleep. Otherwise 99 sleep
# launches must finish before the harness can see leak-writer-5000. The
# writer is hard-capped at 20,000 files and exits on the first failed write,
# so a leaked writer cannot exhaust the host filesystem. The done marker
# records a self-exit (cap reached or write failure) so the test can tell a
# stopped writer from one that finished before teardown.
(
    trap '' HUP
    trap ': > leak-writer-done' EXIT
    i=0
    batch=5000
    limit=20000
    while [ "$i" -lt "$limit" ]; do
        end=$((i + batch))
        [ "$end" -gt "$limit" ] && end=$limit
        while [ "$i" -lt "$end" ]; do
            i=$((i + 1))
            : > "leak-writer-$i" || exit 1
        done
        # Keep writing during teardown without flooding the shared filesystem.
        batch=50
        sleep 0.002 2>/dev/null || :
    done
) >/dev/null 2>&1 &
SID=f9bff36a-8b35-4a34-8be3-706623580c78
IFS= read -r line || exit 11
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r line || exit 12
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
IFS= read -r line || exit 13
printf '%s\n' '{"jsonrpc":"2.0","id":5,"result":{}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"current_mode_update","currentModeId":"default"}}}'
while IFS= read -r line; do :; done
"#;
    let h = harness_with(provider);
    h.start_idle("agy-leak");
    // The writer is live in the harness root; ending the test here leaves it
    // running unless the harness stops it before the tempdir drops. Wait for
    // enough entries that the teardown unlink pass outlasts several writer
    // burst cycles, so a writer that survives the teardown always loses the
    // race with remove_dir_all. The 5,000 shell file creations are setup, not
    // the contract under test, and can outlast the shared 10 s wait on a
    // loaded host; give this one setup a longer bounded wait instead.
    h.wait_file_with_timeout("leak-writer-5000", Duration::from_secs(60));
    // The writer has a hard cap: if it already finished (cap reached or a
    // write failed) before teardown starts, dropping the harness proves
    // nothing about the harness stop, so fail instead of passing by accident.
    assert!(
        !h.root.join("leak-writer-20000").exists() && !h.root.join("leak-writer-done").exists(),
        "leak writer finished before teardown: the test cannot prove the harness stops a live writer"
    );
    let root = h.root.clone();
    // A writer that outlives the harness makes the scoped tempdir drop panic;
    // surface that as a plain assertion so the failure names the contract.
    let leaked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(h))).is_err();
    assert!(!leaked);
    assert!(!root.exists());
}

#[test]
fn launch_runs_an_unattended_command_and_worktree_write() {
    use super::wake_tests::{PROVIDER as WAKE_PROVIDER, permission_request, queue_wake, wake};

    const COMMAND: &str = "git rev-parse --is-inside-work-tree > command-output && \
        semantic-commit commit --type test --subject smoke && git-cli push --format json && \
        forge-cli pr create --kind feature --base main --title smoke --body-file pr.md";
    let provider = WAKE_PROVIDER
        .replace(
            r#"printf '%s\n' "$reply" >> replies"#,
            &format!(
                r#"printf '%s\n' "$reply" >> replies
        case "$reply" in
          *'"optionId":"allow"'*) export PATH="$PWD/delivery-bin:$PATH"; {COMMAND} || exit 34 ;;
        esac
        printf '%s\n' "$(cat write-request)"
        IFS= read -r reply || exit 33
        printf '%s\n' "$reply" >> replies
        case "$reply" in
          *'"optionId":"allow"'*) printf '%s\n' 'fixture change' > worktree.txt ;;
        esac"#
            ),
        )
        .replacen(
            "SID=f9bff36a",
            "[ -z \"${GEMINI_API_KEY+x}\" ] || exit 39\nSID=f9bff36a",
            1,
        );
    let h = harness_with(&provider);
    let settings = h
        .provider
        .parent()
        .unwrap()
        .join(".gemini/antigravity-cli/settings.json");
    let bin = h.root.join("delivery-bin");
    fs::create_dir(&bin).unwrap();
    for tool in ["semantic-commit", "git-cli", "forge-cli"] {
        executable(
            &bin.join(tool),
            &format!("#!/bin/sh\nprintf '%s %s\\n' '{tool}' \"$*\" >> delivery-calls\n"),
        );
    }
    let _credential = EnvGuard::set(&h.lock, "GEMINI_API_KEY", "synthetic-credential-canary");
    fs::write(
        &settings,
        r#"{"toolPermission":"always-proceed","useG1Credits":false}"#,
    )
    .unwrap();

    const ID: &str = "agy-unattended";
    let started = h.launch_with(ID, &[], false);
    assert_eq!(started.as_ref().err().map(CliError::code), None);
    let record = crate::load_session_record(&h.context, ID).unwrap();

    let execute: Value = serde_json::from_str(&permission_request(COMMAND)).unwrap();
    fs::write(h.root.join("permission-request"), execute.to_string()).unwrap();
    let path = h.root.join("worktree.txt");
    let edit = json!({
        "jsonrpc": "2.0", "method": "session/request_permission", "id": 32,
        "params": {
            "sessionId": execute["params"]["sessionId"],
            "toolCall": {
                "toolCallId": "edit-fixture", "kind": "edit", "name": "write_file",
                "rawInput": {"Path": path, "Content": "fixture change\n"},
                "locations": [{"path": path}]
            },
            "options": [
                {"kind": "allow_once", "optionId": "allow"},
                {"kind": "reject_once", "optionId": "reject"}
            ]
        }
    });
    fs::write(h.root.join("write-request"), edit.to_string()).unwrap();
    h.touch("finish");
    let candidate = queue_wake(&h, ID);
    assert_eq!(wake(&h, ID, &candidate), super::wake::Outcome::Submitted);
    let finished = h.wait_next_result(ID, &Value::Null);
    assert_eq!(finished["phase"], "waiting");
    let replies = super::wake_tests::replies(&h);
    assert_eq!(replies.len(), 2);
    for reply in replies {
        assert_eq!(reply["result"]["outcome"]["optionId"], "allow");
    }
    assert_eq!(
        fs::read_to_string(h.root.join("command-output")).unwrap(),
        "true\n"
    );
    assert_eq!(fs::read_to_string(path).unwrap(), "fixture change\n");
    assert_eq!(
        fs::read_to_string(h.root.join("delivery-calls")).unwrap(),
        concat!(
            "semantic-commit commit --type test --subject smoke\n",
            "git-cli push --format json\n",
            "forge-cli pr create --kind feature --base main --title smoke --body-file pr.md\n",
        ),
    );
    assert_eq!(finished["last_turn"]["restricted_denial_count"], 0);

    fs::write(
        &settings,
        r#"{"toolPermission":"always-proceed","useG1Credits":true}"#,
    )
    .unwrap();
    let denied = super::send::dispatch(
        &h.context,
        &record,
        "next prompt",
        Duration::from_secs(1),
        None,
    );
    assert!(
        denied.is_err(),
        "credits-enabled agy must not receive a prompt"
    );
    assert_eq!(super::wake_tests::prompts(&h).len(), 1);
}

/// The scripted provider, with one addition: when `exit-after-finish` is
/// present, the provider ends right after the terminal response, so the
/// bridge's provider-exit branch ends the loop while the turn record is
/// still queued for projection. The provider pid is captured before the
/// waiter subshell spawns: inside a dash subshell `$PPID` names the main
/// shell's parent (the bridge), so killing it would end the bridge itself
/// instead of the provider.
fn exit_after_finish_provider() -> String {
    PROVIDER.replacen(
        r#"      (
        while [ ! -f finish ]; do sleep 0.05; done
        printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
        if [ -f late-update ]; then"#,
        r#"      provider_pid=$$
      (
        while [ ! -f finish ]; do sleep 0.05; done
        printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
        if [ -f exit-after-finish ]; then
          sleep 0.2
          kill "$provider_pid"
        fi
        if [ -f late-update ]; then"#,
        1,
    )
}

/// Exclusive flock on the session's `.activity.lock`, held for the guard's
/// life: while it lives, `ingest` cannot complete, so a queued observation
/// stays unrecorded. The file is held only for its flock.
struct ActivityLock {
    _file: std::fs::File,
}

impl ActivityLock {
    fn acquire(h: &Harness, id: &str) -> Self {
        use std::os::fd::AsRawFd;
        let path = crate::session_dir(&h.context, id).join(".activity.lock");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) }, 0);
        Self { _file: file }
    }
}

#[test]
fn a_provider_exit_after_a_turn_result_still_records_the_turn() {
    let h = harness_with(&exit_after_finish_provider());
    h.start_with("agy-turn", &["exit-after-finish"]);
    h.wait_file("prompt-seen");
    h.wait_phase("agy-turn", "working");
    let record = crate::load_session_record(&h.context, "agy-turn").unwrap();
    let lock = ActivityLock::acquire(&h, "agy-turn");
    h.touch("finish");
    // The provider exits right after the terminal response. The bridge must
    // wait for the queued record to land before it exits; on the unfixed
    // bridge the process exits while the record is still blocked on the lock.
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        assert!(
            super::control::verify_stopped(&record).is_err(),
            "bridge exited while the queued turn record was still blocked"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(lock);
    let deadline = Instant::now() + Duration::from_secs(10);
    while super::control::verify_stopped(&record).is_err() {
        assert!(
            Instant::now() < deadline,
            "bridge never stopped after the lock was released"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let state = h.turn_state("agy-turn");
    assert_eq!(state["phase"], "waiting");
    assert_eq!(state["last_turn"]["outcome"], "completed");
    assert!(state["current_turn"].is_null());
}

#[test]
fn a_drain_limit_that_elapses_still_exits_without_the_record() {
    let h = harness_with(&exit_after_finish_provider());
    // Shorten the drain limit so the timeout is reached without waiting
    // the production budget. The bridge reads this at drain time.
    let _drain_limit = EnvGuard::set(
        &h.lock,
        "NILS_AGENT_SESSION_TEST_AGY_PROJECTION_DRAIN_MS",
        "500",
    );
    h.start_with("agy-turn", &["exit-after-finish"]);
    h.wait_file("prompt-seen");
    h.wait_phase("agy-turn", "working");
    let record = crate::load_session_record(&h.context, "agy-turn").unwrap();
    let lock = ActivityLock::acquire(&h, "agy-turn");
    h.touch("finish");
    // The provider exits right after the terminal response and the lock
    // stays held, so the queued record cannot land. The bridge must wait
    // for its drain limit, report the loss on its stderr, and still exit
    // instead of waiting out the projector's retry deadline.
    let started = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(5);
    while super::control::verify_stopped(&record).is_err() {
        assert!(Instant::now() < deadline, "bridge outlived its drain limit");
        std::thread::sleep(Duration::from_millis(25));
    }
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(400),
        "bridge exited before its drain limit: {waited:?}"
    );
    drop(lock);
    let stderr = bridge_stderr_reports_unwritten_records(&h, "agy-turn");
    assert!(
        stderr.contains("queued turn records were not written"),
        "bridge stderr: {stderr}"
    );
    assert_stored_turn_is_open(&h);
}

// After exit, the status view can project a failed turn even when the
// bridge never wrote the result. Check what the bridge actually stored.
fn assert_stored_turn_is_open(h: &Harness) {
    let path = crate::session_dir(&h.context, "agy-turn").join("activity.json");
    let document: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let state = &document["state"];
    assert_eq!(state["phase"], "working");
    assert!(state["current_turn"].is_object());
    assert!(state["last_turn"].is_null());
}

/// The bridge pane's stderr, polled until it holds the unwritten-records
/// report: the pane's tail collector flushes after the bridge exits.
fn bridge_stderr_reports_unwritten_records(h: &Harness, id: &str) -> String {
    let path = crate::session_dir(&h.context, id).join(".startup-stderr.log");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let text = fs::read_to_string(&path).unwrap_or_default();
        if text.contains("queued turn records were not written") || Instant::now() >= deadline {
            return text;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn a_worker_retry_exhaustion_reports_the_unwritten_records_on_stderr() {
    let h = harness_with(&exit_after_finish_provider());
    // Shorten the projector's per-report retry deadline so holding the
    // activity lock through worker expiry takes seconds, not 30 s. The
    // turn-start observation lands before the lock is held.
    let _deadline = EnvGuard::set(
        &h.lock,
        "NILS_AGENT_SESSION_TEST_AGY_PROJECTION_DEADLINE_MS",
        "2000",
    );
    h.start_with("agy-turn", &["exit-after-finish"]);
    h.wait_file("prompt-seen");
    h.wait_phase("agy-turn", "working");
    let record = crate::load_session_record(&h.context, "agy-turn").unwrap();
    let lock = ActivityLock::acquire(&h, "agy-turn");
    h.touch("finish");
    // The provider exits right after the terminal response, but the lock
    // stays held past the worker's retry deadline: the record cannot land
    // and the worker gives up, dropping the rest of the queue. The bridge
    // must report that on its stderr instead of exiting as if the queue
    // had drained.
    let deadline = Instant::now() + Duration::from_secs(10);
    while super::control::verify_stopped(&record).is_err() {
        assert!(
            Instant::now() < deadline,
            "bridge outlived the worker retry deadline"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(lock);
    let stderr = bridge_stderr_reports_unwritten_records(&h, "agy-turn");
    assert!(
        stderr.contains("queued turn records were not written"),
        "bridge stderr: {stderr}"
    );
    assert_stored_turn_is_open(&h);
}

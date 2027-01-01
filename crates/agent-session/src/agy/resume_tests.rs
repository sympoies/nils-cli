//! Managed resume of a stopped agy session against a method-dispatch stdio
//! provider with synthetic rows.

use std::fs;
use std::time::{Duration, Instant};

use nils_test_support::EnvGuard;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::turn_tests::{Harness, harness_with};
use super::{PROCESS_KEY, control};
use crate::{AgentKind, CliError, SessionRecord};

mod continuation_tests;
mod exact;

const SID: &str = "f9bff36a-8b35-4a34-8be3-706623580c78";
const ID: &str = "agy-resume";
const CANARY: &str = "resume-replay-canary";

/// Every received method is appended to `methods.log`. Switches are files in
/// the working directory: `no-load` withholds the load capability, `wrong-id`
/// replays another conversation, `new-other` starts another conversation,
/// `model-offered` makes a new conversation offer one model option to select,
/// `model-reported` makes it report the model it currently runs without one
/// having been selected. A loaded conversation always offers one model option
/// to select.
const PROVIDER: &str = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.5.32'; exit 0; fi
if [ "$*" = "acp --help" ]; then printf '  --stdio  Run over stdio\n  --process-per-session  Separate workers\n'; exit 0; fi
if [ "$*" = "usage --json" ]; then printf '%s\n' '{"response":"fixture\tWeekly Limit Remaining\t50%\t"}'; exit 0; fi
if [ "$*" = "models" ]; then printf 'fixture-configured\tFixture Configured\nfixture-other\tFixture Other\n'; exit 0; fi
case "$*" in "acp --stdio"|"acp --stdio --process-per-session") ;; *) exit 10 ;; esac
SID=f9bff36a-8b35-4a34-8be3-706623580c78
OTHER=0b6e3c39-5d0e-4c1e-9d0e-6a3c1a2b7f41
MODES='"modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}'
# A conversation the owner never chose a model for still reports the model the
# provider currently runs, which the owner never picked.
[ -f model-reported ] && MODES='"models":{"currentModelId":"fixture-provider"},"modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}'
# Extract the simple fields in these synthetic frames in this shell. Linux
# verifies a stable process list at stop, so do not spawn parser processes.
string_field() {
  rest=${line#*\"$1\":\"}
  field=${rest%%\"*}
  [ "$rest" != "$line" ] || field=
}
while IFS= read -r line; do
  string_field method
  method=$field
  [ -n "$method" ] || continue
  id=${line#*\"id\":}
  id=${id%%[!0-9]*}
  string_field sessionId
  sid=$field
  printf '%s\n' "$method" >> methods.log
  case "$method" in
    initialize)
      caps='{"loadSession":true,"sessionCapabilities":{"close":{}}}'
      [ -f no-load ] && caps='{}'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":%s}}\n' "$id" "$caps" ;;
    session/new)
      worker=original
      new=$SID
      [ -f new-other ] && new=$OTHER
      if [ -f model-offered ]; then
        printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s",%s,"configOptions":[{"id":"model","type":"select","currentValue":"fixture-default","options":[{"value":"fixture-configured"}]}]}}\n' "$id" "$new" "$MODES"
      else
        printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s",%s}}\n' "$id" "$new" "$MODES"
      fi ;;
    session/close)
      [ "$sid" = "$SID" ] && [ "$*" = "acp --stdio --process-per-session" ] || exit 12
      worker=closed
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
    session/prompt)
      [ "$sid" = "$SID" ] || exit 13
      if [ -f exact ]; then
        string_field text
        transcript="$HOME/.gemini/antigravity-cli/brain/$sid/.system_generated/logs/transcript_full.jsonl"
        printf '{"step_index":1,"type":"USER_INPUT","source":"USER_EXPLICIT","status":"DONE","content":"<USER_REQUEST>\\n%s\\n</USER_REQUEST>"}\n' "$field" >> "$transcript"
        [ -z "$recalled" ] || printf '%s\n' "$recalled" > recalled
      fi
      if [ -f rotated ] && [ "$worker" != fresh ]; then
        printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","messageId":"fixture","content":{"type":"text","text":"agent executor error: generating and executing: request failed: synthetic: oauth2: token expired and refresh token is not set"}}}}\n' "$sid"
      else
        printf '%s\n' "$id" >> effects
        printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}}}\n' "$sid"
      fi
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
    session/load)
      if [ "$worker" = closed ]; then worker=fresh; fi
      if [ -f exact ]; then
        string_field cwd
        [ "$field" = "$PWD" ] && [ "$sid" = "$SID" ] || exit 17
        IFS= read -r history < "$HOME/.gemini/antigravity-cli/brain/$sid/.system_generated/logs/transcript_full.jsonl" || exit 18
        recalled=$history
      fi
      if [ -f wrong-result ]; then
        printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s",%s}}\n' "$id" "$OTHER" "$MODES"
        continue
      fi
      replay=$sid
      [ -f wrong-id ] && replay=$OTHER
      for kind in user_message_chunk agent_message_chunk; do
        printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"%s","content":{"type":"text","text":"resume-replay-canary"}}}}\n' "$replay" "$kind"
      done
      printf '{"jsonrpc":"2.0","id":%s,"result":{%s,"configOptions":[{"id":"model","type":"select","currentValue":"fixture-default","options":[{"value":"fixture-configured"}]}]}}\n' "$id" "$MODES" ;;
    session/set_config_option)
      string_field value
      value=$field
      # The model option the bridge applied, for a resume that must inherit it.
      printf '%s\n' "$value" >> model-recorded
      printf '{"jsonrpc":"2.0","id":%s,"result":{"configOptions":[{"id":"model","type":"select","currentValue":"%s"}]}}\n' "$id" "$value" ;;
    session/set_mode)
      string_field modeId
      mode=$field
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"current_mode_update","currentModeId":"%s"}}}\n' "$sid" "$mode" ;;
  esac
done
"#;

fn stop(h: &Harness, id: &str) {
    let _lock = crate::acquire_session_record_lock(&h.context, id).unwrap();
    let mut record = crate::load_session_record(&h.context, id).unwrap();
    crate::stop_session_runtime_locked(&h.context, &mut record, &h.tmux.0).unwrap();
    // As a managed stop does, release the stopped incarnation's last heartbeat.
    crate::coordination::retire_after_verified_stop(&h.context, &record, &h.tmux.0).unwrap();
}

/// A launched, then stopped, session whose provider log starts empty.
fn stopped(h: &Harness, id: &str) -> SessionRecord {
    h.start_idle(id);
    stop(h, id);
    fs::write(h.root.join("methods.log"), b"").unwrap();
    crate::load_session_record(&h.context, id).unwrap()
}

fn resume(h: &Harness, id: &str) -> Result<(), CliError> {
    crate::resume_session_by_id(&h.context, id, &h.tmux.0).map(drop)
}

fn methods(h: &Harness) -> Vec<String> {
    fs::read_to_string(h.root.join("methods.log"))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn pane(h: &Harness, record: &SessionRecord) -> String {
    crate::capture_visible_pane(
        &h.tmux.0,
        &crate::managed_tmux_pane_target(&record.tmux_session),
    )
    .unwrap_or_default()
}

fn launch_id(record: &SessionRecord) -> &str {
    &record.runtime.as_ref().unwrap().launch_id
}

/// A refused resume leaves the stopped session and its conversation as they were.
fn assert_rolled_back(h: &Harness, before: &SessionRecord) {
    let after = crate::load_session_record(&h.context, &before.id).unwrap();
    assert_eq!(
        serde_json::to_value(&after.provider_resume).unwrap(),
        serde_json::to_value(&before.provider_resume).unwrap()
    );
    assert_eq!(launch_id(&after), launch_id(before));
    assert_eq!(
        crate::session_status(&h.context, &h.tmux.0, &after),
        "stopped"
    );
}

fn refusal(result: Result<(), CliError>) -> (String, Value) {
    let error = result.unwrap_err();
    (
        error.code().to_string(),
        error.details().cloned().unwrap_or(Value::Null),
    )
}

#[test]
fn start_reports_an_expired_access_only_login_before_spawning_agy() {
    let h = harness_with(PROVIDER);
    let login = h
        .home()
        .join(".gemini/antigravity-cli/antigravity-oauth-token");
    crate::write_private_file(
        &login,
        br#"{"token":{"access_token":"fixture","expiry":"2000-01-01T00:00:00Z"}}"#,
    )
    .unwrap();
    let err = h.start_idle_outcome(ID).unwrap_err();
    assert_eq!(err.code(), "agy-login-expired");
    assert!(!h.root.join("methods.log").exists());
}

#[test]
fn refreshed_access_only_login_reloads_before_the_next_prompt() {
    let h = harness_with(PROVIDER);
    let login = h
        .home()
        .join(".gemini/antigravity-cli/antigravity-oauth-token");
    let install = |expiry| {
        let fixture =
            json!({"token":{"access_token":uuid::Uuid::new_v4().to_string(), "expiry":expiry}});
        crate::write_private_file(&login, &serde_json::to_vec(&fixture).unwrap()).unwrap();
    };
    install("2097-01-01T00:00:00Z");
    h.start_with(ID, &[]);
    h.wait_file("effects");
    let launch = h.wait_phase(ID, "waiting");
    h.touch("rotated");
    let key = ["--idempotency-key", "renewed"];
    install("2000-01-01T00:00:00Z");
    let err = super::send_tests::send(&h, ID, "next", &key).unwrap_err();
    assert_eq!(err.code(), "agy-login-expired");
    assert_eq!(err.details().unwrap()["dispatched"], false);
    install("2099-01-01T00:00:00Z");
    super::send_tests::send(&h, ID, "next", &key).unwrap();
    let finished = h.wait_next_result(ID, &launch);
    assert_eq!(finished["phase"], "waiting");
    assert_eq!(finished["last_turn"]["outcome"], "completed");
    assert_eq!(
        fs::read_to_string(h.root.join("effects")).unwrap(),
        "100\n101\n"
    );
    assert_eq!(
        methods(&h),
        [
            "initialize",
            "session/new",
            "session/set_mode",
            "session/prompt",
            "session/close",
            "session/load",
            "session/set_mode",
            "session/prompt"
        ]
    );
    // The next rotation is observed by the mailbox path too. Neither the
    // replayed history nor the previous worker may confirm the new prompt.
    install("2100-01-01T00:00:00Z");
    let candidate = super::wake_tests::queue_wake(&h, ID);
    assert_eq!(
        super::wake_tests::wake(&h, ID, &candidate),
        super::wake::Outcome::Submitted
    );
    assert_eq!(
        fs::read_to_string(h.root.join("effects")).unwrap(),
        "100\n101\n102\n"
    );
    assert!(methods(&h)[8..].iter().map(String::as_str).eq([
        "session/close",
        "session/load",
        "session/set_mode",
        "session/prompt"
    ]));
}

#[test]
fn named_resume_keeps_the_isolated_account_and_refuses_an_unusable_binding() {
    let provider = PROVIDER.replace(
        "SID=f9bff36a",
        "printf launched > \"$HOME/provider-home\"\nSID=f9bff36a",
    );
    let h = harness_with(&provider);
    let account_root = h.home().join("accounts");
    let home = account_root.join("bound");
    let token = home.join(".gemini/antigravity-cli/antigravity-oauth-token");
    let marker = home.join("provider-home");
    let default_marker = h.home().join("provider-home");
    fs::create_dir_all(token.parent().unwrap()).unwrap();
    crate::write_private_file(
        &token,
        br#"{"token":{"access_token":"fixture-access","expiry":"2099-01-01T00:00:00Z"}}"#,
    )
    .unwrap();
    let _accounts = EnvGuard::set(
        &h.lock,
        "AGENT_SESSION_AGY_ACCOUNT_ROOT",
        account_root.to_str().unwrap(),
    );
    h.launch_with(ID, &["--account", "bound"], false).unwrap();
    let record = crate::load_session_record(&h.context, ID).unwrap();
    assert_eq!(super::bound(&record), Some("bound"));
    assert_eq!(
        crate::runtime_extra_string(&record, super::CREDITS_KEY),
        Some("disabled")
    );
    assert!(marker.is_file());
    assert!(!default_marker.exists());

    stop(&h, ID);
    fs::remove_file(&marker).unwrap();
    resume(&h, ID).unwrap();
    let record = crate::load_session_record(&h.context, ID).unwrap();
    assert_eq!(super::bound(&record), Some("bound"));
    assert_eq!(
        crate::runtime_extra_string(&record, super::HOME_KEY),
        home.to_str()
    );
    assert!(marker.is_file());
    assert!(!default_marker.exists());

    stop(&h, ID);
    let before = crate::load_session_record(&h.context, ID).unwrap();
    fs::remove_file(&marker).unwrap();
    fs::write(&token, b"{}").unwrap();
    assert_eq!(refusal(resume(&h, ID)).0, "agy-account-unavailable");
    assert_rolled_back(&h, &before);
    assert!(!marker.exists());
    assert!(!default_marker.exists());
}

#[test]
fn same_id_relaunch_keeps_the_model_the_conversation_ran_under() {
    // A relaunch reuses the record, so its runtime binding already carries the
    // model. Dropping every environment source proves the binding is what
    // holds it, rather than a launch environment that happens to be replayed.
    let h = harness_with(PROVIDER);
    {
        let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", "fixture-configured");
        // A new conversation has to offer the option for the start to select it.
        h.touch("model-offered");
        h.start_idle(ID);
        stop(&h, ID);
    }
    fs::write(h.root.join("methods.log"), b"").unwrap();
    fs::write(h.root.join("model-recorded"), b"").unwrap();
    let mut cleared = crate::load_session_record(&h.context, ID).unwrap();
    cleared.extra.remove("launch_env");
    crate::write_session_record(&h.context, &cleared).unwrap();
    assert_eq!(
        resume(&h, ID).err().map(|error| error.code().to_string()),
        None
    );
    let record = crate::load_session_record(&h.context, ID).unwrap();
    assert_eq!(
        crate::runtime_extra_string(&record, super::MODEL_KEY),
        Some("fixture-configured")
    );
    assert_eq!(
        fs::read_to_string(h.root.join("model-recorded"))
            .unwrap()
            .trim(),
        "fixture-configured"
    );
}

#[test]
fn resume_loads_the_recorded_conversation_once_without_a_turn() {
    let h = harness_with(PROVIDER);
    let before = stopped(&h, ID);
    // The model configured at resume time is applied to the loaded conversation.
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", "fixture-configured");
    assert_eq!(
        resume(&h, ID).err().map(|error| error.code().to_string()),
        None
    );

    let record = crate::load_session_record(&h.context, ID).unwrap();
    let runtime = record.runtime.as_ref().unwrap();
    let previous = before.runtime.as_ref().unwrap();
    assert_eq!(runtime.generation, previous.generation + 1);
    assert_ne!(runtime.launch_id, previous.launch_id);
    let conversation = record.provider_resume.as_ref().unwrap();
    assert_eq!(
        (
            conversation.session_id.as_str(),
            conversation.capture_method.as_str()
        ),
        (SID, "agy-acp-session-new")
    );
    // One load, no new conversation, no prompt; the model and mode are
    // applied again.
    assert_eq!(
        methods(&h),
        [
            "initialize",
            "session/load",
            "session/set_config_option",
            "session/set_mode"
        ]
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !pane(&h, &record).contains("agy ACP ready, mode default") {
        assert!(
            Instant::now() < deadline,
            "the resumed bridge never reported ready"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    // The running resumed bridge is the conversation's one writer.
    assert_eq!(
        crate::start_resume::conversation_lock(&h.context, AgentKind::Agy, SID)
            .err()
            .map(|error| error.code().to_string()),
        Some("coordination-lock-timeout".to_string())
    );
    // The replay is history, not a turn, and never reaches the pane.
    assert!(!pane(&h, &record).contains(CANARY));
    // The resumed bridge's own idle observation settles the startup phase
    // without a new turn (#5097).
    let state = h.wait_phase(ID, "waiting");
    assert_eq!(state["current_turn"], Value::Null);

    // The published processes are bound to the resumed launch: the prior
    // incarnation's processes under the current launch id are refused.
    let status = control::inspect(&h.context, &record).unwrap();
    assert_eq!(status.conversation_id, SID);
    let mut stale = record.clone();
    let prior = before.runtime.as_ref().unwrap().extra[PROCESS_KEY]["processes"].clone();
    stale.runtime.as_mut().unwrap().extra.insert(
        PROCESS_KEY.into(),
        json!({ "launch_id": runtime.launch_id, "processes": prior }),
    );
    assert_eq!(
        control::inspect(&h.context, &stale).unwrap_err().code(),
        "agy-runtime-binding-invalid"
    );
}

#[test]
fn resume_without_the_load_capability_is_refused_before_any_conversation() {
    let h = harness_with(PROVIDER);
    let before = stopped(&h, ID);
    h.touch("no-load");
    assert_eq!(refusal(resume(&h, ID)).0, "agy-resume-unsupported");
    // The capability was read from the provider; nothing was loaded or created.
    assert_eq!(methods(&h), ["initialize"]);
    assert_rolled_back(&h, &before);
}

#[test]
fn resume_refuses_a_replay_of_another_conversation() {
    let h = harness_with(PROVIDER);
    let before = stopped(&h, ID);
    h.touch("wrong-id");
    assert_eq!(
        refusal(resume(&h, ID)).0,
        "agy-resume-conversation-mismatch"
    );
    assert_eq!(methods(&h), ["initialize", "session/load"]);
    assert_rolled_back(&h, &before);
}

#[test]
fn resume_refuses_while_another_writer_holds_the_conversation() {
    let h = harness_with(PROVIDER);
    let before = stopped(&h, ID);
    let held = crate::start_resume::conversation_lock(&h.context, AgentKind::Agy, SID).unwrap();
    assert_eq!(refusal(resume(&h, ID)).0, "agy-resume-writer-live");
    assert_eq!(methods(&h), Vec::<String>::new(), "no provider was spawned");
    assert_rolled_back(&h, &before);
    drop(held);
}

#[test]
fn resume_refuses_while_another_record_runs_the_conversation() {
    let h = harness_with(PROVIDER);
    let before = stopped(&h, ID);
    // A second live record bound to the same conversation.
    h.touch("new-other");
    h.start_idle("agy-other");
    let mut other = crate::load_session_record(&h.context, "agy-other").unwrap();
    other.provider_resume.as_mut().unwrap().session_id = SID.into();
    crate::write_session_record(&h.context, &other).unwrap();
    fs::write(h.root.join("methods.log"), b"").unwrap();

    assert_eq!(refusal(resume(&h, ID)).0, "resume-source-live");
    assert_eq!(methods(&h), Vec::<String>::new());
    assert_rolled_back(&h, &before);
}

/// Kills the stand-in process before the harness waits for verified stops.
#[cfg(target_os = "linux")]
struct Alive(std::process::Child);

#[cfg(target_os = "linux")]
impl Drop for Alive {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(target_os = "linux")]
fn live_identity(alive: &Alive) -> Value {
    let pid = alive.0.id() as libc::pid_t;
    let identity = crate::read_linux_process_identity(pid).unwrap().unwrap();
    json!({ "pid": pid, "start_time": identity.start_time })
}

#[cfg(target_os = "linux")]
fn with_processes(record: &SessionRecord, value: Value) -> SessionRecord {
    let mut record = record.clone();
    record
        .runtime
        .as_mut()
        .unwrap()
        .extra
        .insert(PROCESS_KEY.into(), value);
    record
}

#[cfg(target_os = "linux")]
#[test]
fn resume_refuses_while_a_recorded_process_is_alive() {
    let h = harness_with(PROVIDER);
    let before = stopped(&h, ID);
    let alive = Alive(
        std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap(),
    );
    let processes = before.runtime.as_ref().unwrap().extra[PROCESS_KEY]["processes"].clone();
    let survivor = with_processes(
        &before,
        json!({
            "launch_id": launch_id(&before),
            "processes": { "bridge": processes["bridge"], "child": live_identity(&alive) },
        }),
    );
    crate::write_session_record(&h.context, &survivor).unwrap();

    let (code, details) = refusal(resume(&h, ID));
    assert_eq!(
        (code.as_str(), details["reason"].as_str()),
        ("session-termination-failed", Some("process-still-running"))
    );
    assert_eq!(methods(&h), Vec::<String>::new(), "no launch");
    assert_eq!(
        exact::run(&mut exact::start(&h, "fresh"))["error"]["code"],
        "resume-source-live"
    );
    assert!(methods(&h).is_empty());
    assert_rolled_back(&h, &survivor);
    drop(alive);
}

#[cfg(target_os = "linux")]
#[test]
fn stop_proof_checks_recorded_processes_of_every_launch() {
    let h = harness_with(PROVIDER);
    let before = stopped(&h, ID);
    let alive = Alive(
        std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap(),
    );
    let processes = before.runtime.as_ref().unwrap().extra[PROCESS_KEY]["processes"].clone();
    let tagged = |launch: &str, child: Value| {
        with_processes(
            &before,
            json!({
                "launch_id": launch,
                "processes": { "bridge": processes["bridge"], "child": child },
            }),
        )
    };
    let reason = |record: &SessionRecord| control::verify_stopped(record).err().map(|f| f.reason());
    // Stopped processes recorded under this or a prior launch prove the stop.
    assert_eq!(
        reason(&tagged(launch_id(&before), processes["child"].clone())),
        None
    );
    assert_eq!(
        reason(&tagged("prior-launch", processes["child"].clone())),
        None
    );
    // A live recorded process refuses whichever launch recorded it.
    for launch in [launch_id(&before), "prior-launch"] {
        assert_eq!(
            reason(&tagged(launch, live_identity(&alive))),
            Some("process-still-running")
        );
    }
    // A record without the launch tag proves nothing.
    assert_eq!(
        reason(&with_processes(&before, processes)),
        Some("runtime-identity-unavailable")
    );
    drop(alive);
}

#[test]
fn restart_of_an_agy_session_stays_withheld() {
    let h = harness_with(PROVIDER);
    stopped(&h, ID);
    let _lock = crate::acquire_session_record_lock(&h.context, ID).unwrap();
    let record = crate::load_session_record(&h.context, ID).unwrap();
    for kind in [
        crate::provider_continuity::Kind::Restart,
        crate::provider_continuity::Kind::Clear,
    ] {
        let refused = crate::resume_session::resume_session_with_kind(
            &h.context,
            record.clone(),
            &h.tmux.0,
            kind,
        )
        .err()
        .map(|error| error.code().to_string());
        assert_eq!(refused.as_deref(), Some("agy-resume-unsupported"));
    }
    assert_eq!(methods(&h), Vec::<String>::new());
}

/// Records written before the single launch mode carry the former profile
/// value in runtime extras. Both values load and resume into the one mode.
#[test]
fn a_record_with_a_former_profile_value_loads_and_resumes() {
    let h = harness_with(PROVIDER);
    h.start_idle(ID);
    for former in ["agy-restricted", "agy-autonomous"] {
        stop(&h, ID);
        let mut record = crate::load_session_record(&h.context, ID).unwrap();
        record
            .runtime
            .as_mut()
            .unwrap()
            .extra
            .insert("agy_acp_profile".into(), json!(former));
        crate::write_session_record(&h.context, &record).unwrap();
        fs::write(h.root.join("methods.log"), b"").unwrap();
        assert_eq!(
            resume(&h, ID).err().map(|error| error.code().to_string()),
            None,
            "{former}"
        );
        let after = crate::load_session_record(&h.context, ID).unwrap();
        assert_ne!(launch_id(&record), launch_id(&after));
        let status = control::inspect(&h.context, &after).unwrap();
        assert_eq!(status.conversation_id, SID);
        assert_eq!(
            methods(&h),
            ["initialize", "session/load", "session/set_mode"]
        );
    }
}

use super::*;
use crate::activity::agy_turn::{ContinuationRefusal, note_refusal};
use crate::agy::send::{Readiness, readiness};
use crate::agy::turn::{FIRST_PROMPT_REQUEST, Outcome};
use crate::agy::{send_tests, wake, wake_tests};
use crate::load_session_record;
use pretty_assertions::{assert_eq, assert_ne};

const EXPIRED: &str = "agy_login_expired";

const PEER: &str = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.6.2'; exit 0; fi
if [ "$*" = "acp --help" ]; then printf '  --stdio  Run over stdio\n  --process-per-session  Separate workers\n'; exit 0; fi
[ "$*" = "acp --stdio --process-per-session" ] || exit 10

sid=f9bff36a-8b35-4a34-8be3-706623580c78
login="$HOME/.gemini/antigravity-cli/antigravity-oauth-token"
modes='"modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}'
expiry='agent executor error: generating and executing: request failed: synthetic: oauth2: token expired and refresh token is not set'

response() {
  printf '{"jsonrpc":"2.0","id":%s,"result":{%s}}\n' "$id" "$1"
}
update() {
  printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{%s}}}\n' "$sid" "$1"
}
answer() {
  update '"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'"$1"'"}'
}
tool() {
  update '"sessionUpdate":"tool_call","toolCallId":"command-1","kind":"execute","status":"in_progress"'
  case "$1" in
    open) ;;
    unconfirmed) update '"sessionUpdate":"tool_call_update","toolCallId":"command-1","status":"completed"' ;;
    finished)
      printf 'command effect\n' >> effects
      update '"sessionUpdate":"tool_call_update","toolCallId":"command-1","status":"completed","rawOutput":{"exit_code":0}' ;;
  esac
}
# The marker tells a test that the failure reached the bridge's pipe. It must
# not need another child of the front process, which would look like a worker.
end_failed_turn() {
  response '"stopReason":"end_turn"'
  : > expiry-answer
  if [ -e direct-escape ]; then between_listings; fi
  if { [ -e exit-in-wait ] && [ ! -e exited ]; } || [ -e renew-in-wait ]; then
    # The response to this unknown method proves the bridge has reached
    # the wait and had its chance to capture the original worker.
    printf '%s\n' '{"jsonrpc":"2.0","id":777,"method":"fixture/barrier"}'
    IFS= read -r barrier || exit 18
    case "$barrier" in *'"id":777'*) ;; *) exit 19 ;; esac
    if [ -e renew-in-wait ]; then
      if [ -e escape-on-close ]; then
        start_escape
      else
        kill "$worker"
        wait "$worker" 2>/dev/null || :
        worker=
      fi
      mv newer-login "$login" || exit 21
      printf '%s\n' '{"jsonrpc":"2.0","method":"fixture/wake"}'
      return
    fi
    gate leave
    : > exited
    exit_front
  fi
}
start_escape() {
  # Stay in the pane until close, then leave before the front exits.
  /usr/bin/perl -MPOSIX -e '
    $SIG{HUP} = "IGNORE";
    until (-e "escape-entered") {
      exit unless -e "escape-on-close";
      select undef, undef, undef, 0.01;
    }
    POSIX::setsid() == $$ or die;
    open my $ready, ">", "escape-release" or die;
    select undef, undef, undef, 0.05 while -e "escape-on-close";
  ' > /dev/null &
  echo "$!" > survivor-pid
}

between_listings() {
  IFS= read -r go < capture-go || exit 22
  start_escape
  echo "$!" > capture-done
}

exit_front() {
  if [ -n "$worker" ]; then
    kill "$worker"
    wait "$worker" 2>/dev/null || :
  fi
  exit 15
}
late_call() {
  update '"sessionUpdate":"tool_call_update","toolCallId":"late-1","kind":"execute","status":"in_progress"'
}
# Deliver the withheld clear answer before this step of a reload is answered.
deliver_clear_answer() {
  [ -e "answer-during-$1" ] || return 0
  : > clear-answer-release
  while [ ! -e clear-answer-sent ]; do sleep 0.025; done
}
gate() {
  : > "$1-entered"
  tries=120
  while [ "$tries" -gt 0 ]; do
    [ -e "$1-release" ] && return
    sleep 0.025
    tries=$((tries - 1))
  done
  exit 14
}

# The worker owns the command, but killing the worker does not end it.
# The optional helper is another child of the front process.
ticker='while :; do echo tick >> "$0"; sleep 0.05; done'
start_worker() {
  if [ -e front-helper ]; then
    sh -c "$ticker" helper-ticks > /dev/null &
    echo "$!" > helper-pid
  fi
  if [ -e front-helper-parent ]; then
    sh -c 'sh -c "$1" helper-ticks & echo "$!" > helper-child-pid; wait' helper "$ticker" > /dev/null &
    echo "$!" > helper-pid
  fi
  sh -c 'sh -c "$1" command-ticks & echo "$!" > command-pid; wait' worker "$ticker" > /dev/null &
  worker=$!
  echo "$worker" > worker-pid
}

# Every session has a worker below the front process.
start_idle_worker() {
  if [ -e live-command ] || [ -e no-worker ] || [ -e no-capture ]; then return; fi
  if [ -e survivor ]; then
    sh -c 'trap "" HUP; sleep 60 & echo "$!" > survivor-pid; wait' > /dev/null &
    worker=$!
    return
  fi
  if [ -e deep-escape ] && [ ! -e expiry-answer ]; then
    ( between_listings; wait ) > /dev/null &
    worker=$!
    echo "$worker" > worker-pid
    return
  fi
  sleep 600 > /dev/null &
  worker=$!
}

leave_worker() {
  trap '' HUP
  start_idle_worker
  echo "$worker" > survivor-pid
  exit 15
}

prompt=0
news=0
failed=no
[ -e expiry-answer ] && failed=yes
closed=no
worker=
echo "$$" > front-pid
while IFS= read -r line; do
  method=$(printf '%s' "$line" | sed -n 's/.*"method":"\([^"]*\)".*/\1/p')
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  printf '%s\n' "$method" >> methods.log
  case "$method" in
    initialize)
      if [ "$failed" = yes ]; then
        if [ -e exit-again ]; then exit 16; fi
        if [ -e hold-setup ]; then : > setup-entered; IFS= read -r ignored; exit 20; fi
      fi
      response '"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"close":{}}}' ;;
    session/new)
      news=$((news + 1))
      if [ "$news" -gt 1 ] && [ -e clear-gated ]; then
        # A clear's session/new whose answer the test withholds: a background
        # holder delivers it once released, naming the fresh conversation the
        # abandoned attempt would have created (#4934).
        served_worker=$worker
        start_idle_worker
        old_worker=$worker
        old_sid=1d1add9f-bb28-4eca-8400-77337751c5f1
        worker=$served_worker
        (
          tries=400
          while [ ! -e clear-answer-release ] && [ "$tries" -gt 0 ]; do
            sleep 0.05
            tries=$((tries - 1))
          done
          [ -e clear-answer-release ] || exit 14
          printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s",%s}}\n' \
            "$id" "$old_sid" "$modes"
          : > clear-answer-sent
        ) &
      else
        if [ "$news" -gt 1 ]; then
          # A later session/new is a clear's fresh conversation: it answers
          # with a new id, which the bridge then serves (#4934).
          old_sid=$sid
          old_worker=$worker
          sid=1d1add9f-bb28-4eca-8400-77337751c5f1
        fi
        start_idle_worker
        response '"sessionId":"'"$sid"'",'"$modes"
      fi ;;
    session/set_mode)
      if [ "$closed" = yes ]; then deliver_clear_answer mode; fi
      response ''
      update '"sessionUpdate":"current_mode_update","currentModeId":"default"'
      # The new worker is loaded, and the old one still runs.
      if [ -e late-after-load ] && [ "$closed" = yes ]; then
        ( sleep 0.1; late_call; sleep 0.1; kill -9 "$worker" ) &
      fi ;;
    session/close)
      if [ -n "$old_worker" ]; then
        case "$line" in
          *"\"sessionId\":\"$old_sid\""*)
            kill "$old_worker"
            wait "$old_worker" 2>/dev/null || :
            old_worker=
            if [ -e clear-gated ]; then : > late-closed; fi
            response ''
            continue ;;
        esac
      fi
      case "$line" in *"\"sessionId\":\"$sid\""*) ;; *) exit 12 ;; esac
      if [ -e hold-reload ]; then gate reload; fi
      if [ -e exit-on-close ]; then
        if [ -e escape-on-close ]; then gate escape; fi
        if [ -e late-on-close ]; then late_call; fi
        exit_front
      fi
      deliver_clear_answer close
      if [ -e late-on-close ]; then late_call; fi
      if [ -n "$worker" ] && [ ! -e worker-lingers ]; then kill -9 "$worker"; worker=; fi
      if [ -e partial-close ]; then
        printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"tool_call_update",' "$sid"
        # Exit inside the confirmation window after the reload deadline.
        sleep 5.15
        exit 15
      fi
      if [ -e survivor-on-close ]; then leave_worker; fi
      closed=yes
      response '' ;;
    session/load)
      case "$line" in *"\"sessionId\":\"$sid\""*) ;; *) exit 12 ;; esac
      if [ -e load-fails ]; then
        # One failed load. A repeated close reports no late call again.
        rm load-fails late-on-close
        printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32603,"message":"synthetic"}}\n' "$id"
        continue
      fi
      deliver_clear_answer load
      if [ "$closed" = yes ] && [ -e survivor-on-load ]; then leave_worker; fi
      start_idle_worker
      update '"sessionUpdate":"tool_call_update","toolCallId":"command-1","status":"completed","rawOutput":{"exit_code":0}'
      response "$modes" ;;
    session/prompt)
      case "$line" in *"\"sessionId\":\"$sid\""*) ;; *) exit 12 ;; esac
      printf '%s\n' "$line" >> prompts
      prompt=$((prompt + 1))
      if [ "$prompt" -eq 1 ] && [ -e previous-command ]; then
        tool unconfirmed
        response '"stopReason":"end_turn"'
        continue
      fi
      if [ "$prompt" -eq 1 ] && [ -e launch-completes ]; then
        answer 'launch completed'
        response '"stopReason":"end_turn"'
        continue
      fi
      if [ "$failed" = yes ]; then
        if [ -e late-on-close ]; then late_call; fi
        if [ -e hold-continuation ] && [ ! -e continuation-entered ]; then gate continuation; fi
        if [ -e expire-again ]; then
          mv next-login "$login"
          answer "$expiry"
        else
          answer 'work completed'
        fi
      else
        if [ -e interrupt-first ]; then
          IFS= read -r cancel
          case "$cancel" in *'"method":"session/cancel"'*) ;; *) exit 13 ;; esac
          : > received-cancel
        fi
        if [ -e complete-command ]; then tool finished; fi
        if [ -e unconfirmed-command ]; then tool unconfirmed; fi
        if [ -e live-command ]; then start_worker; fi
        if [ -e no-worker ]; then
          ( sh -c "$ticker" command-ticks > /dev/null & echo "$!" > command-pid )
        fi
        if [ -e open-tool ]; then tool open; fi
        if [ -e newer-login ] && [ ! -e renew-in-wait ]; then mv newer-login "$login"; fi
        if [ -e unrelated-exit ]; then gate leave; exit_front; fi
        if [ -e quoted-answer ]; then
          answer "The logged failure was $expiry"
        elif [ -e unrelated-failure ]; then
          answer 'Reached the token limit'
          response '"stopReason":"max_tokens"'
          continue
        else
          answer "$expiry"
          failed=yes
          if [ -e delayed-login ]; then
            ( sleep 0.3; mv late-login "$login" ) &
          fi
          if [ -e late-update ]; then
            end_failed_turn
            tool open
            continue
          fi
        fi
      fi
      if [ "$prompt" -eq 1 ] && [ -e half-update ]; then
        if [ -e split-update ]; then
          response '"stopReason":"end_turn"'
          IFS= read -r go < capture-go || exit 22
          printf '{"jsonrpc":"2.0",'
          echo 0 > capture-done
        else
          # The end of the turn and the prefix share one write.
          printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n{"jsonrpc":"2.0",' "$id"
        fi
        : > expiry-answer
        (
          while [ ! -e half-release ]; do sleep 0.025; done
          printf '"method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"tool_call_update","toolCallId":"command-1","status":"completed"}}}\n' "$sid"
        ) &
        continue
      fi

      if [ "$failed" = yes ]; then end_failed_turn; else response '"stopReason":"end_turn"'; fi ;;
  esac
done
"#;

fn login(path: &std::path::Path, expiry: &str) {
    let fixture = json!({"token":{"access_token":"synthetic","expiry":expiry}});
    crate::write_private_file(path, &serde_json::to_vec(&fixture).unwrap()).unwrap();
}

fn start(switches: &[&str], newer_expiry: Option<&str>) -> Harness {
    run_capture_bridge();
    let h = harness_with(PEER);
    login(
        &h.home()
            .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        "2097-01-01T00:00:00Z",
    );
    if let Some(expiry) = newer_expiry {
        login(&h.root.join("newer-login"), expiry);
    }
    if switches.contains(&"expire-again") {
        login(&h.root.join("next-login"), "2100-01-01T00:00:00Z");
    }
    let _bridge = switches
        .iter()
        .any(|s| matches!(*s, "direct-escape" | "deep-escape" | "split-update"))
        .then(|| capture_bridge(&h));
    h.start_with(ID, switches);
    h
}

/// Run the real bridge in this test executable so the listing barrier is
/// compiled only for tests. The provider and ACP pipes are unchanged.
fn capture_bridge(h: &Harness) -> EnvGuard {
    let runner = h.home().join("capture-bridge");
    let test = std::thread::current();
    let script = format!(
        r#"#!/bin/sh
export NILS_AGENT_SESSION_TEST_AGY_CAPTURE_STATE="$2"
exec {} --exact {} --nocapture
"#,
        shell_words::quote(std::env::current_exe().unwrap().to_str().unwrap()),
        shell_words::quote(test.name().unwrap()),
    );
    crate::agy::tests::executable(&runner, &script);
    assert!(
        std::process::Command::new("mkfifo")
            .current_dir(&h.root)
            .args(["capture-go", "capture-done"])
            .status()
            .unwrap()
            .success()
    );
    EnvGuard::set(
        &h.lock,
        "AGENT_SESSION_TEST_RUNTIME_HELPER",
        runner.to_str().unwrap(),
    )
}

fn run_capture_bridge() {
    if let Some(state) = std::env::var_os("NILS_AGENT_SESSION_TEST_AGY_CAPTURE_STATE") {
        let context = crate::CliContext {
            state_dir: state.into(),
            host: None,
        };
        std::process::exit(crate::agy::run_bridge(&context, ID));
    }
}

fn prompts(h: &Harness) -> Vec<Value> {
    fs::read_to_string(h.root.join("prompts"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn events(h: &Harness) -> Vec<Value> {
    fs::read_to_string(crate::session_dir(&h.context, ID).join("activity.journal.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["event"].clone())
        .collect()
}

fn record(h: &Harness) -> SessionRecord {
    load_session_record(&h.context, ID).unwrap()
}

fn wait_for_admission(h: &Harness, expected: Readiness) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if readiness(&h.context, &record(h)) == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "admission did not reach {expected:?}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// The failed turn is on record before the recovery ends.
fn wait_recovery_ended(h: &Harness) {
    wait_projected(h, 2);
    let deadline = Instant::now() + Duration::from_secs(10);
    while readiness(&h.context, &record(h)) == Readiness::Busy {
        assert!(Instant::now() < deadline, "the recovery never ended");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn prompt_frames_after_turn(h: &Harness) -> Vec<Value> {
    h.wait_file("prompts");
    h.wait_phase(ID, "waiting");
    wait_for_admission(h, Readiness::Idle);
    let frames = prompts(h);
    // Every prompt starts one turn and ends it.
    wait_projected(h, 2 * frames.len());
    frames
}

/// Projection is asynchronous. While it writes a row, admission refuses with
/// `send-provider-event-pending` instead of reporting the bridge state.
fn wait_projected(h: &Harness, rows: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while terminal_events(h).len() < rows
        || crate::activity::pending::event_pending(&h.context, ID).unwrap()
    {
        assert!(
            Instant::now() < deadline,
            "turn event {rows} was not projected"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn terminal_events(h: &Harness) -> Vec<(String, Option<String>)> {
    events(h)
        .into_iter()
        .filter_map(|e| {
            let kind = e["kind"].as_str()?;
            matches!(kind, "turn_started" | "turn_failed" | "turn_completed").then(|| {
                (
                    kind.to_owned(),
                    e["failure_reason"].as_str().map(str::to_owned),
                )
            })
        })
        .collect()
}

fn bridge_entered_reload(h: &Harness) {
    // On the baseline the failed turn reaches idle immediately. Break there
    // so the regression fails on the missing close request, without a timeout.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if h.root.join("reload-entered").exists() {
            break;
        }
        if h.turn_state(ID)["last_turn"]["provider_failure_kind"] == EXPIRED
            && readiness(&h.context, &record(h)) == Readiness::Idle
        {
            assert!(
                h.root.join("reload-entered").exists(),
                "the bridge never entered reload"
            );
        }
        assert!(
            Instant::now() < deadline,
            "neither reload nor expiry was observed"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn expired_prompt_resumes_from_history_with_one_new_request() {
    let h = start(&["complete-command"], Some("2099-01-01T00:00:00Z"));
    let before = record(&h);
    let frames = prompt_frames_after_turn(&h);
    assert_eq!(frames.len(), 2, "one history-based continuation");
    assert_ne!(frames[0]["id"], frames[1]["id"]);
    assert_eq!(
        frames[0]["params"]["sessionId"],
        frames[1]["params"]["sessionId"]
    );
    assert_eq!(frames[0]["params"]["prompt"][0]["text"], "synthetic prompt");
    let continuation = frames[1]["params"]["prompt"][0]["text"].as_str().unwrap();
    assert!(continuation.contains("history") && continuation.contains("Do not repeat"));
    assert!(!continuation.contains("synthetic prompt"));
    assert_eq!(launch_id(&record(&h)), launch_id(&before));
    assert_eq!(
        fs::read_to_string(h.root.join("effects")).unwrap(),
        "command effect\n"
    );
    assert!(methods(&h).ends_with(&[
        "session/close".into(),
        "session/load".into(),
        "session/set_mode".into(),
        "session/prompt".into()
    ]));
    assert_eq!(
        terminal_events(&h),
        [
            ("turn_started".into(), None),
            ("turn_failed".into(), Some(EXPIRED.into())),
            ("turn_started".into(), None),
            ("turn_completed".into(), None),
        ]
    );
}

#[test]
fn an_expired_guarded_send_continues_once_and_keeps_its_claim() {
    let key = ["--idempotency-key", "expired-send"];
    for did_work in [true, false] {
        let mut switches = vec!["launch-completes"];
        if did_work {
            switches.push("complete-command");
        }
        let h = start(&switches, Some("2099-01-01T00:00:00Z"));
        assert_eq!(prompt_frames_after_turn(&h).len(), 1);

        // Work before the expiry confirms the send. An expiry alone does not,
        // but the bridge still continues the prompt that it delivered.
        let sent = send_tests::send(&h, ID, "guarded prompt", &key);
        if did_work {
            sent.unwrap();
        } else {
            assert_eq!(sent.unwrap_err().code(), "agy-no-provider-work");
        }
        let frames = prompt_frames_after_turn(&h);
        assert_eq!(frames.len(), 3, "launch, send and one continuation");
        assert_eq!(frames[1]["params"]["prompt"][0]["text"], "guarded prompt");
        let continuation = frames[2]["params"]["prompt"][0]["text"].as_str().unwrap();
        assert!(continuation.contains("history") && !continuation.contains("guarded prompt"));
        assert_eq!(h.turn_state(ID)["last_turn"]["outcome"], "completed");

        // The claim stays consumed: a retry cannot start the same task again.
        let _ = send_tests::send(&h, ID, "guarded prompt", &key);
        assert_eq!(prompt_frames_after_turn(&h).len(), 3);
    }
}

#[test]
fn no_newer_usable_login_keeps_the_failed_turn() {
    for expiry in [
        None,
        Some("2096-01-01T00:00:00Z"),
        Some("2000-01-01T00:00:00Z"),
    ] {
        let h = start(&[], expiry);
        assert_eq!(prompt_frames_after_turn(&h).len(), 1);
        assert!(!methods(&h).iter().any(|method| method == "session/close"));
        assert_eq!(
            h.turn_state(ID)["last_turn"]["provider_failure_kind"],
            EXPIRED
        );
        // The failed turn records why nothing continued.
        wait_refusal(&h, "no_newer_login");
    }
}

/// The renewal can land only after the bounded wait has already ended. The
/// failed turn stays recorded, nothing continues automatically, and the next
/// guarded send reloads the landed renewal on the same session — no restart.
#[test]
fn a_login_landing_after_the_wait_ends_reloads_on_the_next_send() {
    let h = start(&[], None);
    assert_eq!(prompt_frames_after_turn(&h).len(), 1);
    wait_refusal(&h, "no_newer_login");
    // The renewal lands after the wait ended and the session reached idle.
    login(
        &h.home()
            .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        "2099-01-01T00:00:00Z",
    );
    let key = ["--idempotency-key", "after-the-wait"];
    send_tests::send(&h, ID, "next task", &key).unwrap();
    let frames = prompt_frames_after_turn(&h);
    assert_eq!(frames.len(), 2, "the next message, not a continuation");
    assert_eq!(frames[1]["params"]["prompt"][0]["text"], "next task");
    assert_eq!(h.turn_state(ID)["last_turn"]["outcome"], "completed");
    assert!(methods(&h).ends_with(&[
        "session/close".into(),
        "session/load".into(),
        "session/set_mode".into(),
        "session/prompt".into()
    ]));
    // The session was not restarted: exactly one session/new.
    assert_eq!(
        methods(&h)
            .iter()
            .filter(|method| *method == "session/new")
            .count(),
        1
    );
    assert_eq!(
        terminal_events(&h),
        [
            ("turn_started".into(), None),
            ("turn_failed".into(), Some(EXPIRED.into())),
            ("turn_started".into(), None),
            ("turn_completed".into(), None),
        ]
    );
}

#[test]
fn a_second_expiry_ends_the_continuation_chain() {
    let h = start(&["expire-again"], Some("2099-01-01T00:00:00Z"));
    assert_eq!(
        prompt_frames_after_turn(&h).len(),
        2,
        "one continuation despite a third login"
    );
    assert_eq!(
        methods(&h)
            .iter()
            .filter(|method| *method == "session/close")
            .count(),
        1
    );
    assert_eq!(
        terminal_events(&h)
            .iter()
            .filter(|(_, reason)| reason.as_deref() == Some(EXPIRED))
            .count(),
        2
    );
}

#[test]
fn open_tool_expiry_does_not_reload_without_input() {
    let h = start(&["open-tool"], Some("2099-01-01T00:00:00Z"));
    h.wait_file("prompts");
    wait_for_admission(&h, Readiness::NeedsWorker);
    wait_open_tool_expiry(&h);
}

/// The failed turn is recorded, and nothing may treat the session as idle.
fn wait_open_tool_expiry(h: &Harness) {
    wait_projected(h, 2);
    assert_eq!(
        h.turn_state(ID)["last_turn"]["provider_failure_kind"],
        EXPIRED
    );
    assert_ne!(readiness(&h.context, &record(h)), Readiness::Idle);
    assert_eq!(prompts(h).len(), 1);
    assert!(!methods(h).iter().any(|method| method == "session/close"));
}

fn assert_one_prompt_on_a_replaced_worker(h: &Harness) -> Value {
    let frames = prompt_frames_after_turn(h);
    assert_eq!(frames.len(), 2, "the launch and the new prompt only");
    assert!(methods(h).ends_with(&[
        "session/close".into(),
        "session/load".into(),
        "session/set_mode".into(),
        "session/prompt".into()
    ]));
    frames[1]["params"]["prompt"][0]["text"].clone()
}

#[test]
fn open_tool_expiry_takes_the_next_send_on_a_replaced_worker() {
    let h = start(&["open-tool"], Some("2099-01-01T00:00:00Z"));
    wait_open_tool_expiry(&h);
    let sent = send_tests::send(&h, ID, "next guarded send", &[]);
    assert_eq!(sent.err().map(|error| error.code().to_owned()), None);
    assert_eq!(
        assert_one_prompt_on_a_replaced_worker(&h),
        "next guarded send"
    );
}

#[test]
fn open_tool_expiry_after_clear_accepts_the_next_send() {
    let h = harness_with(PEER);
    login(
        &h.home()
            .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        "2097-01-01T00:00:00Z",
    );
    h.touch("open-tool");
    h.start_idle(ID);
    let result = crate::conversation::run(
        &h.context,
        crate::cli::ConversationArgs {
            id: ID.into(),
            expect_idle: true,
            timeout: 5,
            tmux_bin: Some(h.tmux.0.clone()),
            format: crate::OutputFormat::Json,
        },
        crate::conversation::Operation::Clear(Default::default()),
    );
    assert_eq!(result, 0);
    let fresh = record(&h).provider_resume.unwrap().session_id;
    assert_ne!(fresh, SID);
    send_tests::send(&h, ID, "start work", &[]).unwrap();
    wait_projected(&h, 2);
    wait_for_admission(&h, Readiness::NeedsWorker);
    assert_eq!(
        h.turn_state(ID)["last_turn"]["provider_failure_kind"],
        EXPIRED
    );
    renew_login(&h);
    let sent = send_tests::send(&h, ID, "next guarded send", &[]);
    assert_eq!(sent.err().map(|error| error.code().to_owned()), None);
    assert_eq!(
        assert_one_prompt_on_a_replaced_worker(&h),
        "next guarded send"
    );
    assert_eq!(prompts(&h)[1]["params"]["sessionId"], fresh);
}

#[test]
fn open_tool_expiry_takes_a_queued_wake_once() {
    let h = start(&["open-tool"], None);
    wait_open_tool_expiry(&h);
    let candidate = wake_tests::queue_wake(&h, ID);
    // A refused wake keeps its only key for the login that arrives later.
    assert_eq!(
        wake::attempt(&h.context, &h.tmux.0, &record(&h), &candidate, 0),
        wake::Outcome::Deferred
    );
    let queued = crate::coordination::pending_notifications(&h.context).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].generation, candidate.generation);
    wait_open_tool_expiry(&h);
    login(
        &h.home()
            .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        "2099-01-01T00:00:00Z",
    );
    assert_eq!(
        wake_tests::wake(&h, ID, &candidate),
        wake::Outcome::Submitted
    );
    assert_one_prompt_on_a_replaced_worker(&h);
    assert_eq!(
        wake_tests::wake(&h, ID, &candidate),
        wake::Outcome::Deferred
    );
    assert_eq!(prompts(&h).len(), 2);
}

#[test]
fn open_tool_expiry_refuses_input_until_a_newer_login_arrives() {
    let h = start(&["open-tool"], None);
    let file = h
        .home()
        .join(".gemini/antigravity-cli/antigravity-oauth-token");
    let key = ["--idempotency-key", "after-expiry"];
    wait_open_tool_expiry(&h);
    // agy rejects its login minutes before the recorded expiry, so the
    // unchanged login still looks usable. An older one is no renewal either.
    for expiry in [None, Some("2096-01-01T00:00:00Z")] {
        if let Some(expiry) = expiry {
            login(&file, expiry);
        }
        let error = send_tests::send(&h, ID, "waiting send", &key).unwrap_err();
        assert_eq!(error.code(), "agy-login-expired");
        assert_eq!(error.details().unwrap()["dispatched"], false);
        assert_eq!(error.details().unwrap()["safe_to_retry"], true);
        wait_open_tool_expiry(&h);
    }
    login(&file, "2099-01-01T00:00:00Z");
    send_tests::send(&h, ID, "waiting send", &key).unwrap();
    assert_eq!(assert_one_prompt_on_a_replaced_worker(&h), "waiting send");
}

#[test]
fn late_tool_work_after_an_expiry_takes_the_next_send_on_a_replaced_worker() {
    let h = start(&["late-update"], None);
    wait_projected(&h, 2);
    let deadline = Instant::now() + Duration::from_secs(10);
    while readiness(&h.context, &record(&h)) == Readiness::Idle {
        assert!(Instant::now() < deadline, "the late update never arrived");
        std::thread::sleep(Duration::from_millis(25));
    }
    wait_open_tool_expiry(&h);
    login(
        &h.home()
            .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        "2099-01-01T00:00:00Z",
    );
    let sent = send_tests::send(&h, ID, "next guarded send", &[]);
    assert_eq!(sent.err().map(|error| error.code().to_owned()), None);
    assert_one_prompt_on_a_replaced_worker(&h);
}

#[test]
fn late_tool_work_during_a_recovery_stops_the_continuation() {
    // The newer login is already there, so the reload starts at once and
    // meets the late update.
    let h = start(&["late-update"], Some("2099-01-01T00:00:00Z"));
    wait_recovery_ended(&h);
    assert_eq!(prompts(&h).len(), 1, "nothing continues automatically");
    assert_ne!(readiness(&h.context, &record(&h)), Readiness::Idle);
    // The recovery already loaded the new worker, so the send needs no other.
    send_tests::send(&h, ID, "next guarded send", &[]).unwrap();
    assert_eq!(
        assert_one_prompt_on_a_replaced_worker(&h),
        "next guarded send"
    );
    let methods = methods(&h);
    let closes = methods.iter().filter(|method| *method == "session/close");
    assert_eq!(closes.count(), 1);
}

/// Start with a late tool update and a renewal wait far longer than the test.
fn late_update_during_a_long_wait(switches: &[&str]) -> (Harness, nils_test_support::EnvGuard) {
    let h = harness_with(PEER);
    let file = h
        .home()
        .join(".gemini/antigravity-cli/antigravity-oauth-token");
    login(&file, "2097-01-01T00:00:00Z");
    login(&h.root.join("late-login"), "2099-01-01T00:00:00Z");
    let wait = wait_limit(&h.lock, "60000");
    h.start_with(ID, switches);
    (h, wait)
}

#[test]
fn late_tool_work_during_the_renewal_wait_ends_the_wait() {
    let (h, _wait) = late_update_during_a_long_wait(&["late-update"]);
    // Without a newer login this state comes long before the wait limit.
    let deadline = Instant::now() + Duration::from_secs(10);
    while readiness(&h.context, &record(&h)) != Readiness::NeedsWorker {
        assert!(
            Instant::now() < deadline,
            "the wait ignored the late update"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    wait_open_tool_expiry(&h);
    let file = h
        .home()
        .join(".gemini/antigravity-cli/antigravity-oauth-token");
    fs::rename(h.root.join("late-login"), file).unwrap();
    send_tests::send(&h, ID, "next guarded send", &[]).unwrap();
    assert_eq!(
        assert_one_prompt_on_a_replaced_worker(&h),
        "next guarded send"
    );
}

/// A worker found out during the wait gets the same proof, key and late-call
/// rules as any other failed worker.
#[test]
fn an_unsettled_worker_after_the_renewal_wait_keeps_the_key_and_the_late_call() {
    let (h, _wait) = late_update_during_a_long_wait(&[
        "late-update",
        "late-on-close",
        "live-command",
        "worker-lingers",
        "front-helper",
    ]);
    h.wait_file("command-ticks");
    wait_for_admission(&h, Readiness::NeedsWorker);
    wait_projected(&h, 2);
    renew_login(&h);
    let key = ["--idempotency-key", "after-the-wait"];
    let refused = || {
        let error = send_tests::send(&h, ID, "next guarded send", &key).unwrap_err();
        assert_eq!(error.code(), "agy-worker-unsettled");
        assert_eq!(error.details().unwrap()["safe_to_retry"], true);
        assert_eq!(prompts(&h).len(), 1);
    };
    refused();
    for exited in ["helper-pid", "worker-pid"] {
        kill_fixture(&h, exited);
        refused();
    }
    kill_fixture(&h, "command-pid");
    send_tests::send(&h, ID, "next guarded send", &key).unwrap();
    assert_one_prompt_on_a_replaced_worker(&h);
    wait_for_admission(&h, Readiness::Idle);
}

#[test]
fn renewal_at_recovery_entry_waits_for_a_buffered_partial_update() {
    // The same write ends the turn and starts a tool update. Make the
    // renewal visible on the very first check after worker capture.
    let h = start(&["half-update"], Some("2099-01-01T00:00:00Z"));
    assert_pending_update(h);
}

#[test]
fn renewal_at_recovery_entry_waits_for_a_readable_pipe_prefix() {
    let h = start(
        &["half-update", "split-update"],
        Some("2099-01-01T00:00:00Z"),
    );
    assert_pending_update(h);
}

#[test]
fn renewal_before_close_waits_for_a_readable_pipe_prefix() {
    let h = start(
        &["half-update", "split-update", "write-before-close"],
        Some("2099-01-01T00:00:00Z"),
    );
    assert_pending_update(h);
}

fn assert_pending_update(h: Harness) {
    failure_observed(&h);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        (
            methods(&h).last().unwrap().as_str(),
            readiness(&h.context, &record(&h))
        ),
        ("session/prompt", Readiness::Busy)
    );
    h.touch("half-release");
    wait_for_admission(&h, Readiness::NeedsWorker);
    assert_eq!(prompts(&h).len(), 1);
}

#[test]
fn a_login_during_a_partial_late_frame_waits_for_its_end() {
    let (h, _wait) = start_with_long_wait(&["half-update"], "60000");
    failure_observed(&h);
    renew_login(&h);
    // Two polls of the login file later the bridge still waits.
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(readiness(&h.context, &record(&h)), Readiness::Busy);
    assert!(!methods(&h).iter().any(|method| method == "session/close"));
    h.touch("half-release");
    wait_for_admission(&h, Readiness::NeedsWorker);
    assert_eq!(prompts(&h).len(), 1, "nothing continues automatically");
}

#[test]
fn a_login_after_late_tool_work_does_not_continue_automatically() {
    let (h, _wait) = late_update_during_a_long_wait(&["late-update", "delayed-login"]);
    wait_projected(&h, 2);
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.root.join("late-login").exists()
        || readiness(&h.context, &record(&h)) == Readiness::Busy
    {
        assert!(Instant::now() < deadline, "the recovery never ended");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(prompts(&h).len(), 1, "nothing continues automatically");
    assert_eq!(readiness(&h.context, &record(&h)), Readiness::NeedsWorker);
    send_tests::send(&h, ID, "next guarded send", &[]).unwrap();
    assert_eq!(prompt_frames_after_turn(&h).len(), 2);
}

#[test]
fn a_worker_that_has_not_ended_keeps_input_refused_without_a_kill() {
    let h = start(
        &["open-tool", "live-command", "worker-lingers"],
        Some("2099-01-01T00:00:00Z"),
    );
    h.wait_file("command-ticks");
    wait_open_tool_expiry(&h);
    let error = send_tests::send(&h, ID, "next guarded send", &[]).unwrap_err();
    assert_eq!(error.code(), "agy-worker-unsettled");
    assert_eq!(error.details().unwrap()["dispatched"], false);
    assert_eq!(prompts(&h).len(), 1);
    assert_ne!(readiness(&h.context, &record(&h)), Readiness::Idle);
    let ticks = || fs::metadata(h.root.join("command-ticks")).unwrap().len();
    let before = ticks();
    std::thread::sleep(Duration::from_millis(500));
    assert!(ticks() > before, "an unproved process was killed");

    kill_fixture(&h, "worker-pid");
    send_tests::send(&h, ID, "next guarded send", &[]).unwrap();
    let after = ticks();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(ticks(), after, "the old command still runs");
    // The second send finds the new worker already loaded.
    assert_one_prompt_on_a_replaced_worker(&h);
    let methods = methods(&h);
    let closes = methods.iter().filter(|method| *method == "session/close");
    assert_eq!(closes.count(), 1);
}

fn kill_fixture(h: &Harness, pid_file: &str) {
    let pid = fs::read_to_string(h.root.join(pid_file)).unwrap();
    // SAFETY: kill takes no pointers. The fixture's process still runs.
    unsafe { libc::kill(pid.trim().parse().unwrap(), libc::SIGKILL) };
}

/// Nothing tells the worker from another child of the front process, so the
/// exit of one of them proves nothing about the other.
#[test]
fn another_child_of_the_front_is_not_taken_for_the_worker() {
    for helper in ["front-helper", "front-helper-parent"] {
        let h = start(
            &["open-tool", "live-command", "worker-lingers", helper],
            Some("2099-01-01T00:00:00Z"),
        );
        h.wait_file("command-ticks");
        h.wait_file("helper-ticks");
        wait_open_tool_expiry(&h);
        let size = |name: &str| fs::metadata(h.root.join(name)).unwrap().len();
        let refused = |running: &[&str]| {
            let error = send_tests::send(&h, ID, "next guarded send", &[]).unwrap_err();
            assert_eq!(error.code(), "agy-worker-unsettled");
            let before: Vec<_> = running.iter().map(|name| size(name)).collect();
            std::thread::sleep(Duration::from_millis(500));
            for (name, before) in running.iter().zip(before) {
                assert!(
                    size(name) > before,
                    "{name}: an unproved process was killed"
                );
            }
            assert_eq!(prompts(&h).len(), 1);
        };
        refused(&["command-ticks", "helper-ticks"]);
        kill_fixture(&h, "helper-pid");
        let running: &[&str] = match helper {
            "front-helper" => &["command-ticks"],
            _ => &["command-ticks", "helper-ticks"],
        };
        refused(running);
        kill_fixture(&h, "worker-pid");
        refused(running);
        kill_fixture(&h, "command-pid");
        if helper == "front-helper-parent" {
            kill_fixture(&h, "helper-child-pid");
        }
        send_tests::send(&h, ID, "next guarded send", &[]).unwrap();
        assert_one_prompt_on_a_replaced_worker(&h);
    }
}

/// The old worker first reports a call while it is closed, and the update
/// comes again during the new prompt.
fn send_after_a_call_reported_at_the_close(switches: &[&str]) {
    let h = start(switches, None);
    wait_recovery_ended(&h);
    renew_login(&h);
    let key = ["--idempotency-key", "late-at-close"];
    send_tests::send(&h, ID, "next guarded send", &key).unwrap();
    assert_eq!(
        assert_one_prompt_on_a_replaced_worker(&h),
        "next guarded send"
    );
    wait_for_admission(&h, Readiness::Idle);
}

#[test]
fn a_call_reported_during_an_idle_reload_does_not_refuse_the_send() {
    send_after_a_call_reported_at_the_close(&["late-on-close"]);
}

#[test]
fn a_call_reported_while_the_worker_is_replaced_does_not_close_the_new_one() {
    send_after_a_call_reported_at_the_close(&["late-on-close", "open-tool"]);
}

#[test]
fn a_call_reported_during_an_idle_reload_keeps_a_queued_wake() {
    let h = start(&["late-on-close"], None);
    wait_recovery_ended(&h);
    let candidate = wake_tests::queue_wake(&h, ID);
    renew_login(&h);
    assert_eq!(
        wake_tests::wake(&h, ID, &candidate),
        wake::Outcome::Submitted
    );
    assert_one_prompt_on_a_replaced_worker(&h);
}

/// The first attempt loads the new worker but cannot prove the end of the old
/// one. The key and the late call must both survive that refusal.
#[test]
fn an_unsettled_worker_keeps_the_key_and_the_late_call() {
    for expiry in [&[][..], &["open-tool"]] {
        let lingering = ["late-on-close", "live-command", "worker-lingers"];
        let h = start(&[&lingering[..], expiry].concat(), None);
        h.wait_file("command-ticks");
        wait_recovery_ended(&h);
        renew_login(&h);
        let key = ["--idempotency-key", "lingering"];
        for _ in 0..2 {
            let error = send_tests::send(&h, ID, "next guarded send", &key).unwrap_err();
            assert_eq!(error.code(), "agy-worker-unsettled");
            assert_eq!(error.details().unwrap()["safe_to_retry"], true);
            assert_eq!(prompts(&h).len(), 1);
        }
        kill_fixture(&h, "worker-pid");
        send_tests::send(&h, ID, "next guarded send", &key).unwrap();
        assert_one_prompt_on_a_replaced_worker(&h);
        wait_for_admission(&h, Readiness::Idle);
    }
}

/// Review F6 regression: the clear's login reload closes the old worker, and
/// the old worker reports a late tool call while it is closed. The reload's
/// result must reach the tracker exactly as on the send path: the clear
/// refuses instead of switching conversations, and input stays closed until
/// the old worker is proved to have ended.
#[test]
fn a_clear_refuses_while_the_worker_it_reloaded_has_not_ended() {
    let h = start(&["late-on-close", "live-command", "worker-lingers"], None);
    h.wait_file("command-ticks");
    wait_recovery_ended(&h);
    renew_login(&h);
    // The clear's own reload meets the old worker's late call: the switch
    // must not start.
    let refused =
        crate::agy::clear::clear(&h.context, &record(&h), crate::agy::CLEAR_TIMEOUT).unwrap_err();
    assert_eq!(refused.code(), "conversation-session-not-idle");
    assert_eq!(prompts(&h).len(), 1, "the refused clear wrote no prompt");
    assert_eq!(
        methods(&h)
            .iter()
            .filter(|method| *method == "session/new")
            .count(),
        1,
        "the refused clear never reached session/new"
    );
    wait_for_admission(&h, Readiness::NeedsWorker);
    // The same state refuses a send until the proof, as every unsettled-worker
    // test requires.
    let key = ["--idempotency-key", "after-the-refused-clear"];
    let error = send_tests::send(&h, ID, "next guarded send", &key).unwrap_err();
    assert_eq!(error.code(), "agy-worker-unsettled");
    assert_eq!(prompts(&h).len(), 1);
    kill_fixture(&h, "worker-pid");
    send_tests::send(&h, ID, "next guarded send", &key).unwrap();
    assert_one_prompt_on_a_replaced_worker(&h);
    wait_for_admission(&h, Readiness::Idle);
}

/// Review F4 regression: a refused clear's late `session/new` answer arrives
/// while the bridge waits for a renewed login. The wait must record and drop
/// the abandoned answer through the shared late-answer handling instead of
/// closing the bridge on a frame it cannot attribute, and the renewal must
/// still continue the interrupted task (#4934).
#[test]
fn a_refused_clears_late_answer_during_the_renewal_wait_does_not_close_the_bridge() {
    let (h, _wait) = start_with_long_wait(&["launch-completes", "clear-gated"], "60000");
    // The launch prompt completes, so the bridge is idle before the clear.
    assert_eq!(prompt_frames_after_turn(&h).len(), 1);
    // The clear's session/new answer is withheld: the attempt bound expires
    // and the clear is refused with the answer still outstanding.
    let refused =
        crate::agy::clear::clear(&h.context, &record(&h), crate::agy::CLEAR_TIMEOUT).unwrap_err();
    assert_eq!(refused.code(), "agy-clear-unavailable");
    // The next prompt expires with no newer login on disk: the guarded send
    // reports the failure and the bridge enters the renewal wait.
    let key = ["--idempotency-key", "during-the-wait"];
    let error = send_tests::send(&h, ID, "next guarded send", &key).unwrap_err();
    assert_eq!(error.code(), "agy-no-provider-work");
    h.wait_file("expiry-answer");
    wait_projected(&h, 4);
    assert_eq!(readiness(&h.context, &record(&h)), Readiness::Busy);
    // The withheld answer lands inside the wait. It names the conversation
    // the abandoned attempt would have created: the wait records and drops
    // it, and keeps waiting.
    h.touch("clear-answer-release");
    std::thread::sleep(Duration::from_millis(600));
    assert!(h.root.join("late-closed").exists());
    assert_eq!(
        readiness(&h.context, &record(&h)),
        Readiness::Busy,
        "the refused clear's late answer closed the bridge"
    );
    // The renewal still reloads and continues the interrupted task.
    renew_login(&h);
    let frames = prompt_frames_after_turn(&h);
    assert_eq!(frames.len(), 3, "the launch, the send and its continuation");
    let continuation = frames[2]["params"]["prompt"][0]["text"].as_str().unwrap();
    assert!(continuation.contains("Do not repeat"));
    let seen = methods(&h);
    assert_eq!(
        seen.iter()
            .filter(|method| *method == "session/new")
            .count(),
        2,
        "the launch and the refused clear, whose answer was dropped"
    );
    assert_eq!(
        seen.iter()
            .filter(|method| *method == "session/close")
            .count(),
        2,
        "one abandoned worker and one renewal reload"
    );
    assert_eq!(
        terminal_events(&h),
        [
            ("turn_started".into(), None),
            ("turn_completed".into(), None),
            ("turn_started".into(), None),
            ("turn_failed".into(), Some(EXPIRED.into())),
            ("turn_started".into(), None),
            ("turn_completed".into(), None),
        ]
    );
    wait_for_admission(&h, Readiness::Idle);
}

/// A login is renewed after a refused clear, and the withheld `session/new`
/// answer arrives while the next send reloads for it. Every read loop of the
/// reload must drop that answer (#4934).
fn a_send_whose_reload_receives_a_refused_clears_answer(during: &str) {
    let during = format!("answer-during-{during}");
    let h = start(
        &["launch-completes", "quoted-answer", "clear-gated", &during],
        None,
    );
    assert_eq!(prompt_frames_after_turn(&h).len(), 1);
    let refused =
        crate::agy::clear::clear(&h.context, &record(&h), crate::agy::CLEAR_TIMEOUT).unwrap_err();
    assert_eq!(refused.code(), "agy-clear-unavailable");
    renew_login(&h);
    let sent = send_tests::send(&h, ID, "next guarded send", &[]);
    assert!(h.root.join("clear-answer-sent").exists());
    assert_eq!(sent.err().map(|error| error.code().to_owned()), None);
    let frames = prompt_frames_after_turn(&h);
    assert_eq!(frames.len(), 2, "the launch and the send");
    assert!(h.root.join("late-closed").exists());
    assert_eq!(
        methods(&h)
            .iter()
            .filter(|method| *method == "session/close")
            .count(),
        2,
        "one abandoned worker and one reload"
    );
    assert_eq!(
        frames[1]["params"]["sessionId"],
        frames[0]["params"]["sessionId"]
    );
}

#[test]
fn a_refused_clears_answer_during_the_reload_close_does_not_close_input() {
    a_send_whose_reload_receives_a_refused_clears_answer("close");
}

#[test]
fn a_refused_clears_answer_during_the_reload_load_does_not_close_input() {
    a_send_whose_reload_receives_a_refused_clears_answer("load");
}

#[test]
fn a_refused_clears_answer_during_the_reload_options_does_not_close_input() {
    a_send_whose_reload_receives_a_refused_clears_answer("mode");
}

/// The clear's reload closes the old worker, which reports a late call, and
/// then fails. The late call is lost with the reload, so no later prompt may
/// run beside the old worker's command.
#[test]
fn a_clear_whose_reload_fails_keeps_input_closed() {
    let h = start(
        &[
            "late-on-close",
            "live-command",
            "worker-lingers",
            "load-fails",
        ],
        None,
    );
    h.wait_file("command-ticks");
    wait_recovery_ended(&h);
    renew_login(&h);
    let refused =
        crate::agy::clear::clear(&h.context, &record(&h), crate::agy::CLEAR_TIMEOUT).unwrap_err();
    assert_eq!(refused.code(), "agy-clear-unavailable");
    let sent = send_tests::send(&h, ID, "next guarded send", &[]);
    assert_eq!(prompts(&h).len(), 1, "a prompt ran beside the old command");
    assert!(sent.is_err());
    assert_eq!(readiness(&h.context, &record(&h)), Readiness::Unobservable);
}

/// A shell can reserve the idle bridge while a clear reloads. That refusal
/// ends with the shell, so the clear is busy and can wait for idle.
#[test]
fn a_shell_reservation_during_the_reload_refuses_the_clear_as_busy() {
    let h = start(&["launch-completes", "hold-reload"], None);
    assert_eq!(prompt_frames_after_turn(&h).len(), 1);
    renew_login(&h);
    let current = record(&h);
    let refused = std::thread::scope(|scope| {
        let clear = scope.spawn(|| {
            crate::agy::clear::clear(&h.context, &current, crate::agy::CLEAR_TIMEOUT).unwrap_err()
        });
        h.wait_file("reload-entered");
        let workspace = fs::File::open(&current.cwd).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let reservation = runtime
            .block_on(crate::agy::shell::reserve(&h.context, &current, &workspace))
            .unwrap();
        assert!(reservation.is_some());
        h.touch("reload-release");
        let refused = clear.join().unwrap();
        drop(reservation);
        refused
    });
    assert_eq!(refused.code(), "conversation-session-not-idle");
    wait_for_admission(&h, Readiness::Idle);
}

fn renew_login(h: &Harness) {
    let file = ".gemini/antigravity-cli/antigravity-oauth-token";
    login(&h.home().join(file), "2099-01-01T00:00:00Z");
}

#[test]
fn a_partial_late_frame_defers_the_send_that_replaces_the_worker() {
    let h = start(&["open-tool", "half-update"], Some("2099-01-01T00:00:00Z"));
    wait_open_tool_expiry(&h);
    let error = send_tests::send(&h, ID, "next guarded send", &[]).unwrap_err();
    assert_eq!(error.code(), "agy-worker-unsettled");
    assert_eq!(error.details().unwrap()["dispatched"], false);
    wait_open_tool_expiry(&h);
    h.touch("half-release");
    let deadline = Instant::now() + Duration::from_secs(10);
    while let Err(error) = send_tests::send(&h, ID, "next guarded send", &[]) {
        assert_eq!(error.code(), "agy-worker-unsettled");
        assert!(Instant::now() < deadline, "the late frame never settled");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_one_prompt_on_a_replaced_worker(&h);
}

/// The new worker is loaded, but the bridge still waits for the exit of the
/// old one. What it reports in that time is its own work.
#[test]
fn a_call_reported_while_the_old_worker_exits_does_not_close_the_new_one() {
    let h = start(
        &[
            "open-tool",
            "live-command",
            "worker-lingers",
            "late-after-load",
        ],
        Some("2099-01-01T00:00:00Z"),
    );
    h.wait_file("command-ticks");
    wait_open_tool_expiry(&h);
    let sent = send_tests::send(&h, ID, "next guarded send", &[]);
    assert_eq!(sent.err().map(|error| error.code().to_owned()), None);
    assert_one_prompt_on_a_replaced_worker(&h);
    wait_for_admission(&h, Readiness::Idle);
}

/// Without a child of the front process nothing shows which worker ended.
#[test]
fn a_front_without_a_worker_process_proves_no_exit() {
    let h = start(&["open-tool", "no-worker"], Some("2099-01-01T00:00:00Z"));
    h.wait_file("command-ticks");
    wait_open_tool_expiry(&h);
    let key = ["--idempotency-key", "no-worker"];
    for _ in 0..2 {
        let error = send_tests::send(&h, ID, "next guarded send", &key).unwrap_err();
        assert_eq!(error.code(), "agy-worker-unsettled");
        assert_eq!(error.details().unwrap()["safe_to_retry"], true);
    }
    assert_eq!(prompts(&h).len(), 1);
    kill_fixture(&h, "command-pid");
}

/// The bridge ends while it reloads for the new login. Neither a guarded send
/// nor a queued wake may lose its key, so both work after the resume.
#[test]
fn a_failed_idle_reload_keeps_the_key_and_the_wake_for_the_resumed_session() {
    let start = || {
        let h = start(&["launch-completes", "exit-on-close"], None);
        assert_eq!(prompt_frames_after_turn(&h).len(), 1);
        h
    };
    let resume_stopped = |h: &Harness| {
        assert_eq!(prompts(h).len(), 1, "nothing was written");
        // The runtime is still exiting when the refusal arrives.
        let deadline = Instant::now() + Duration::from_secs(10);
        while crate::session_status(&h.context, &h.tmux.0, &record(h)) != "stopped" {
            assert!(Instant::now() < deadline, "the runtime never exited");
            std::thread::sleep(Duration::from_millis(25));
        }
        stop(h, ID);
        fs::remove_file(h.root.join("exit-on-close")).unwrap();
        resume(h, ID).unwrap();
        wait_for_admission(h, Readiness::Idle);
    };

    let h = start();
    renew_login(&h);
    let key = ["--idempotency-key", "failed-reload"];
    let error = send_tests::send(&h, ID, "next guarded send", &key).unwrap_err();
    assert_eq!(error.code(), "agy-bridge-unavailable");
    assert_eq!(error.details().unwrap()["safe_to_retry"], true);
    resume_stopped(&h);
    send_tests::send(&h, ID, "next guarded send", &key).unwrap();
    assert_eq!(prompts(&h).len(), 2);
    drop(h);

    let h = start();
    let candidate = wake_tests::queue_wake(&h, ID);
    renew_login(&h);
    let deferred = wake::attempt(&h.context, &h.tmux.0, &record(&h), &candidate, 0);
    assert_eq!(deferred, wake::Outcome::Deferred);
    let queued = || crate::coordination::pending_notifications(&h.context).unwrap();
    assert_eq!(queued()[0].generation, candidate.generation);
    resume_stopped(&h);
    let carried = queued().pop().expect("the wake is still queued");
    assert_eq!(wake_tests::wake(&h, ID, &carried), wake::Outcome::Submitted);
    assert_eq!(prompts(&h).len(), 2);
}

#[test]
fn a_replaced_worker_leaves_no_running_command() {
    let h = start(&["open-tool", "live-command"], Some("2099-01-01T00:00:00Z"));
    h.wait_file("command-ticks");
    wait_open_tool_expiry(&h);
    let ticks = || fs::metadata(h.root.join("command-ticks")).unwrap().len();
    let sent = send_tests::send(&h, ID, "next guarded send", &[]);
    assert_eq!(sent.err().map(|error| error.code().to_owned()), None);
    let command = ticks();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(ticks(), command, "the old command still runs");
    assert_one_prompt_on_a_replaced_worker(&h);
}

#[test]
fn completed_tool_without_exit_status_defers_reload_to_the_next_send() {
    for switch in ["unconfirmed-command", "previous-command"] {
        let h = start(&[switch], Some("2099-01-01T00:00:00Z"));
        let initial = prompt_frames_after_turn(&h).len();
        if switch == "previous-command" {
            let prior = h.turn_state(ID);
            let result = send_tests::send(&h, ID, "first expiry", &[]);
            assert_eq!(result.unwrap_err().code(), "agy-no-provider-work");
            h.wait_next_result(ID, &prior);
        }
        let before = prompt_frames_after_turn(&h).len();
        assert_eq!(before, initial + usize::from(switch == "previous-command"));
        assert_eq!(
            h.turn_state(ID)["last_turn"]["provider_failure_kind"],
            EXPIRED
        );
        // The failed turn records why the worker was not replaced.
        assert_eq!(
            h.turn_state(ID)["last_turn"]["continuation_refused"],
            "unconfirmed_command"
        );
        assert!(!methods(&h).iter().any(|method| method == "session/close"));
        send_tests::send(&h, ID, "next guarded send", &[]).unwrap();
        assert_eq!(prompt_frames_after_turn(&h).len(), before + 1);
        assert_eq!(
            methods(&h)
                .iter()
                .filter(|method| *method == "session/close")
                .count(),
            1
        );
    }
}

#[test]
fn guarded_send_and_wake_defer_through_reload_and_continuation() {
    let h = start(
        &["hold-reload", "hold-continuation"],
        Some("2099-01-01T00:00:00Z"),
    );
    bridge_entered_reload(&h);
    let candidate = wake_tests::queue_wake(&h, ID);
    let key = ["--idempotency-key", "blocked-during-recovery"];
    // The first turn started and failed. The continuation then started.
    for (gate, prompt_count, rows) in [("reload", 1, 2), ("continuation", 2, 3)] {
        h.wait_file(&format!("{gate}-entered"));
        wait_projected(&h, rows);
        let err = send_tests::send(&h, ID, "competing prompt", &key).unwrap_err();
        assert_eq!(err.code(), "send-session-not-idle");
        assert_eq!(err.details().unwrap()["submitted"], false);
        assert_eq!(
            // Each gate exercises admission even within the previous
            // deferral's normal retry interval.
            wake::attempt(&h.context, &h.tmux.0, &record(&h), &candidate, 0),
            wake::Outcome::Deferred
        );
        assert_eq!(prompts(&h).len(), prompt_count);
        h.touch(&format!("{gate}-release"));
    }
    assert_eq!(prompt_frames_after_turn(&h).len(), 2);
    let queued = crate::coordination::pending_notifications(&h.context).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].generation, candidate.generation);
    assert_eq!(
        wake_tests::wake(&h, ID, &queued[0]),
        wake::Outcome::Submitted
    );
    assert_eq!(prompt_frames_after_turn(&h).len(), 3);
    assert_eq!(
        wake_tests::wake(&h, ID, &candidate),
        wake::Outcome::Deferred
    );
    send_tests::send(&h, ID, "competing prompt", &key).unwrap();
    assert_eq!(prompt_frames_after_turn(&h).len(), 4);
}

#[test]
fn interrupt_accepted_before_expiry_suppresses_recovery() {
    let h = start(&["interrupt-first"], Some("2099-01-01T00:00:00Z"));
    h.wait_file("prompts");
    assert_eq!(
        control::interrupt(&h.context, &record(&h)),
        Ok(Outcome::Failed)
    );
    assert_eq!(prompt_frames_after_turn(&h).len(), 1);
    assert_eq!(
        h.turn_state(ID)["last_turn"]["provider_failure_kind"],
        EXPIRED
    );
    assert!(!methods(&h).iter().any(|method| method == "session/close"));
    assert!(h.root.join("received-cancel").exists());
}

#[test]
fn interrupt_during_reload_finishes_setup_without_sending_a_prompt() {
    let h = start(&["hold-reload"], Some("2099-01-01T00:00:00Z"));
    bridge_entered_reload(&h);
    assert_eq!(
        control::interrupt(&h.context, &record(&h)),
        Ok(Outcome::Interrupted)
    );
    h.touch("reload-release");
    assert_eq!(prompt_frames_after_turn(&h).len(), 1);
    assert!(methods(&h).ends_with(&[
        "session/close".into(),
        "session/load".into(),
        "session/set_mode".into()
    ]));
    assert_eq!(
        h.turn_state(ID)["last_turn"]["provider_failure_kind"],
        EXPIRED
    );
}

/// The late renewal can start a continuation only after it lands. On the
/// baseline the failed turn reaches idle at once; break there so the
/// regression fails on the missing continuation, without a timeout.
fn wait_for_continuation_or_dead_end(h: &Harness) {
    let count =
        || fs::read_to_string(h.root.join("prompts")).map_or(0, |prompts| prompts.lines().count());
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if count() >= 2 {
            return;
        }
        if h.turn_state(ID)["last_turn"]["provider_failure_kind"] == EXPIRED
            && readiness(&h.context, &record(h)) == Readiness::Idle
        {
            // The whole continuation can run between the reads above.
            assert_eq!(
                count(),
                2,
                "the bridge never continued after the late renewal"
            );
        }
        assert!(
            Instant::now() < deadline,
            "neither a continuation nor a dead end was observed"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// The renewal authority can renew only inside the last 300 s of the login,
/// which is exactly when a working session already failed. The pulled login
/// therefore lands after the failure, and the bridge must still continue.
#[test]
fn a_login_renewed_after_the_failure_continues_once() {
    let h = harness_with(PEER);
    login(
        &h.home()
            .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        "2097-01-01T00:00:00Z",
    );
    login(&h.root.join("late-login"), "2099-01-01T00:00:00Z");
    h.start_with(ID, &["complete-command", "delayed-login"]);
    wait_for_continuation_or_dead_end(&h);
    let frames = prompt_frames_after_turn(&h);
    assert_eq!(frames.len(), 2, "one continuation after the late renewal");
    let continuation = frames[1]["params"]["prompt"][0]["text"].as_str().unwrap();
    assert!(continuation.contains("history") && continuation.contains("Do not repeat"));
    assert_eq!(
        fs::read_to_string(h.root.join("effects")).unwrap(),
        "command effect\n",
        "the command ran exactly once"
    );
    assert!(methods(&h).ends_with(&[
        "session/close".into(),
        "session/load".into(),
        "session/set_mode".into(),
        "session/prompt".into()
    ]));
    assert_eq!(
        terminal_events(&h),
        [
            ("turn_started".into(), None),
            ("turn_failed".into(), Some(EXPIRED.into())),
            ("turn_started".into(), None),
            ("turn_completed".into(), None),
        ]
    );
}

/// The harness injects a short renewal wait so a failed login reaches the
/// end of the wait quickly. These tests need the opposite: a wait long
/// enough that reaching idle proves the wait ended early.
fn wait_limit(
    lock: &nils_test_support::GlobalStateLock,
    millis: &str,
) -> nils_test_support::EnvGuard {
    nils_test_support::EnvGuard::set(lock, "NILS_AGENT_SESSION_TEST_AGY_RENEWAL_WAIT_MS", millis)
}

fn start_with_long_wait(
    switches: &[&str],
    wait_ms: &str,
) -> (Harness, nils_test_support::EnvGuard) {
    let h = harness_with(PEER);
    login(
        &h.home()
            .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        "2097-01-01T00:00:00Z",
    );
    let wait = wait_limit(&h.lock, wait_ms);
    h.start_with(ID, switches);
    (h, wait)
}

/// The bridge records the failed turn and enters the renewal wait in one step,
/// so a control action after that record lands inside the wait.
fn failure_observed(h: &Harness) {
    h.wait_file("expiry-answer");
    wait_projected(h, 2);
}

/// The reason is added to the record after the wait, without an event.
fn wait_refusal(h: &Harness, reason: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.turn_state(ID)["last_turn"]["continuation_refused"] != reason {
        assert!(
            Instant::now() < deadline,
            "{reason} was not added to the failed turn"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn failed_turn() -> [(String, Option<String>); 2] {
    [
        ("turn_started".into(), None),
        ("turn_failed".into(), Some(EXPIRED.into())),
    ]
}

fn wait_for_stop_or_continuation(h: &Harness, before: &SessionRecord) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while prompts(h).len() < 2 && control::verify_stopped(before).is_err() {
        assert!(Instant::now() < deadline, "provider did not settle");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn expect_replacement(h: &Harness, before: &SessionRecord) {
    wait_for_stop_or_continuation(h, before);
    assert_eq!(prompts(h).len(), 2, "one continuation after provider exit");
    let frames = prompt_frames_after_turn(h);
    assert_eq!(frames.len(), 2);
    assert_ne!(frames[0]["id"], frames[1]["id"]);
    assert_eq!(frames[1]["params"]["sessionId"], SID);
    let text = frames[1]["params"]["prompt"][0]["text"].as_str().unwrap();
    assert!(text.contains("history") && !text.contains("synthetic prompt"));
    assert_eq!(
        fs::read_to_string(h.root.join("effects")).unwrap(),
        "command effect\n"
    );
    let calls = methods(h);
    assert_eq!(calls.iter().filter(|m| *m == "initialize").count(), 2);
    assert!(calls.ends_with(&[
        "initialize".into(),
        "session/load".into(),
        "session/set_mode".into(),
        "session/prompt".into(),
    ]));
    let after = record(h);
    assert_eq!(launch_id(&after), launch_id(before));
    assert_ne!(control::front(&after), control::front(before));
    assert_eq!(
        control::inspect(&h.context, before).unwrap_err().code(),
        "agy-runtime-binding-invalid"
    );
    assert_eq!(
        control::inspect(&h.context, &after)
            .unwrap()
            .conversation_id,
        SID
    );
    assert_eq!(terminal_events(h).last().unwrap().0, "turn_completed");
}

#[test]
fn provider_exit_in_wait_continues_once_on_later_renewal() {
    let (h, _wait) = start_with_long_wait(&["complete-command", "exit-in-wait"], "60000");
    failure_observed(&h);
    let before = record(&h);
    h.touch("leave-release");
    h.wait_file("exited");
    let pid = control::front(&before).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while control::process_identity(pid).unwrap().is_some() {
        assert!(Instant::now() < deadline, "fixture provider still alive");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(!methods(&h).iter().any(|m| m == "session/close"));
    renew_login(&h);
    expect_replacement(&h, &before);
}

#[test]
fn provider_exit_in_reload_continues_once_with_current_renewal() {
    let h = start(
        &["complete-command", "hold-reload", "exit-on-close"],
        Some("2099-01-01T00:00:00Z"),
    );
    bridge_entered_reload(&h);
    let before = record(&h);
    h.touch("reload-release");
    expect_replacement(&h, &before);
}

fn wait_stopped(h: &Harness, code: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while control::verify_stopped(&record(h)).is_err() {
        assert!(
            Instant::now() < deadline,
            "bridge or provider still running"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let error = crate::agy::startup_refusal(&h.context, &record(h), false).unwrap();
    assert_eq!(error.code(), code);
}

fn wait_gap(h: &Harness) {
    failure_observed(h);
    h.touch("leave-release");
    h.wait_file("exited");
    wait_for_admission(h, Readiness::Unobservable);
}

#[test]
fn provider_exit_without_renewal_stops_with_the_expired_login() {
    let h = start(&["exit-in-wait"], None);
    wait_gap(&h);
    wait_stopped(&h, "agy-login-expired");
    assert_eq!(terminal_events(&h), failed_turn());
    assert_eq!(
        h.turn_state(ID)["last_turn"]["continuation_refused"],
        "no_newer_login"
    );
    assert_eq!(prompts(&h).len(), 1);
}

#[test]
fn provider_exit_ambiguous_reload_worker() {
    for phase in ["load", "close"] {
        let h = start(
            &[&format!("survivor-on-{phase}")],
            Some("2099-01-01T00:00:00Z"),
        );
        h.wait_file("survivor-pid");
        wait_for_stop_or_continuation(&h, &record(&h));
        let pid = fs::read_to_string(h.root.join("survivor-pid")).unwrap();
        assert!(
            control::process_identity(pid.trim().parse().unwrap())
                .unwrap()
                .is_some()
        );
        kill_fixture(&h, "survivor-pid");
        let calls = methods(&h);
        assert_eq!(
            (
                calls.iter().filter(|m| *m == "initialize").count(),
                prompts(&h).len()
            ),
            (1, 1),
            "{phase}"
        );
        assert_eq!(calls.last().unwrap(), &format!("session/{phase}"));
        wait_stopped(&h, "agy-login-expired");
    }
}

#[test]
fn provider_exit_reload_capture_must_exclude_escaped_child() {
    let h = start(
        &["renew-in-wait", "escape-on-close", "exit-on-close"],
        Some("2099-01-01T00:00:00Z"),
    );
    assert_escaped_child_blocks_replacement(h);
}

#[test]
fn provider_exit_second_listing_direct_child() {
    second_listing_escape("direct-escape");
}

#[test]
fn provider_exit_second_listing_deep_descendant() {
    second_listing_escape("deep-escape");
}

fn second_listing_escape(kind: &str) {
    let h = start(
        &[kind, "escape-on-close", "exit-on-close"],
        Some("2099-01-01T00:00:00Z"),
    );
    h.wait_file("second-listing-confirmed");
    assert_escaped_child_blocks_replacement(h);
}

fn assert_escaped_child_blocks_replacement(h: Harness) {
    h.wait_file("escape-release");
    wait_for_stop_or_continuation(&h, &record(&h));
    let pid = fs::read_to_string(h.root.join("survivor-pid")).unwrap();
    let pid = pid.trim().parse().unwrap();
    assert!(control::process_identity(pid).unwrap().is_some());
    // SAFETY: getsid takes only the fixture child's PID.
    assert_eq!(unsafe { libc::getsid(pid) }, pid);
    let calls = methods(&h);
    assert_eq!(
        (
            calls.iter().filter(|m| *m == "initialize").count(),
            prompts(&h).len()
        ),
        (1, 1)
    );
    assert_eq!(calls.last().unwrap(), "session/close");
    wait_stopped(&h, "agy-login-expired");
}

#[test]
fn provider_exit_reload_capture_must_be_available() {
    let h = start(
        &["renew-in-wait", "exit-on-close"],
        Some("2099-01-01T00:00:00Z"),
    );
    h.wait_file("expiry-answer");
    wait_for_stop_or_continuation(&h, &record(&h));
    assert_eq!(prompts(&h).len(), 1);
    assert_eq!(methods(&h).last().unwrap(), "session/close");
    wait_stopped(&h, "agy-login-expired");
}

#[test]
fn provider_exit_ambiguous_reload_partial_close() {
    let h = start(&["partial-close"], Some("2099-01-01T00:00:00Z"));
    h.wait_file("expiry-answer");
    wait_for_stop_or_continuation(&h, &record(&h));
    assert_eq!(prompts(&h).len(), 1);
    assert_eq!(methods(&h).last().unwrap(), "session/close");
    wait_stopped(&h, "agy-login-expired");
}

#[test]
fn provider_exit_with_uncertain_work_never_restarts() {
    for switch in ["survivor", "no-capture", "late-on-close"] {
        let h = start(
            &["exit-on-close", "hold-reload", switch],
            Some("2099-01-01T00:00:00Z"),
        );
        h.touch("reload-release");
        wait_stopped(&h, "agy-login-expired");
        assert_eq!(terminal_events(&h), failed_turn());
        assert_eq!(methods(&h).last().unwrap(), "session/close", "{switch}");
        assert_eq!(prompts(&h).len(), 1);
        if switch == "survivor" {
            let pid = fs::read_to_string(h.root.join("survivor-pid")).unwrap();
            assert!(
                control::process_identity(pid.trim().parse().unwrap())
                    .unwrap()
                    .is_some()
            );
            kill_fixture(&h, "survivor-pid");
        }
    }
}

#[test]
fn provider_exit_after_an_unconfirmed_command_or_open_tool_cannot_continue() {
    for switch in ["unconfirmed-command", "open-tool"] {
        let h = start(&[switch], Some("2099-01-01T00:00:00Z"));
        failure_observed(&h);
        kill_fixture(&h, "front-pid");
        wait_stopped(&h, "agy-login-expired");
        assert_eq!(terminal_events(&h), failed_turn());
        assert_eq!(methods(&h).last().unwrap(), "session/prompt");
        assert_eq!(prompts(&h).len(), 1);
    }
}

#[test]
fn provider_exit_with_no_expiry_keeps_the_ordinary_failure() {
    let h = start(&["unrelated-exit"], Some("2099-01-01T00:00:00Z"));
    h.touch("leave-release");
    wait_stopped(&h, "agy-acp-provider-unavailable");
    assert_eq!(methods(&h).last().unwrap(), "session/prompt");
    assert_eq!(prompts(&h).len(), 1);
}

#[test]
fn provider_exit_never_starts_a_third_front() {
    for switch in ["exit-again", "expire-again"] {
        let h = start(
            &["exit-on-close", "hold-reload", switch],
            Some("2099-01-01T00:00:00Z"),
        );
        h.touch("reload-release");
        wait_stopped(&h, "agy-login-expired");
        assert_eq!(methods(&h).iter().filter(|m| *m == "initialize").count(), 2);
        assert_eq!(
            prompts(&h).len(),
            if switch == "exit-again" { 1 } else { 2 }
        );
        assert_eq!(
            h.turn_state(ID)["last_turn"]["provider_failure_kind"],
            EXPIRED
        );
    }
}

#[test]
fn provider_exit_allows_interrupt_stop_and_delete_in_gap_and_setup() {
    for setup in [false, true] {
        for action in ["interrupt", "stop", "delete"] {
            let (h, _wait) = start_with_long_wait(&["exit-in-wait", "hold-setup"], "60000");
            wait_gap(&h);
            if setup {
                renew_login(&h);
                h.wait_file("setup-entered");
            }
            let current = record(&h);
            let start = Instant::now();
            match action {
                "interrupt" => {
                    assert_eq!(
                        control::interrupt(&h.context, &current),
                        Ok(Outcome::Interrupted)
                    );
                    wait_stopped(&h, "agy-login-expired");
                }
                "stop" => stop(&h, ID),
                _ => assert!(
                    crate::delete_session(&h.context, ID, h.tmux.0.clone())
                        .unwrap()
                        .deleted
                ),
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "{action} waited for setup"
            );
            assert!(control::verify_stopped(&current).is_ok());
            assert_eq!(prompts(&h).len(), 1);
        }
    }
}

#[test]
fn provider_exit_with_failed_publication_leaves_no_child_or_acp_request() {
    use std::os::unix::fs::PermissionsExt;
    let (h, _wait) = start_with_long_wait(&["exit-in-wait"], "60000");
    wait_gap(&h);
    let before = record(&h);
    let dir = crate::session_dir(&h.context, ID);
    let original = fs::metadata(&dir).unwrap().permissions();
    // The record remains readable but atomic replacement cannot create its
    // temporary file. The refusal lives in the writable coordination subdir.
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
    renew_login(&h);
    wait_stopped(&h, "agy-login-expired");
    fs::set_permissions(&dir, original).unwrap();
    assert_eq!(control::front(&record(&h)), control::front(&before));
    assert_eq!(methods(&h).iter().filter(|m| *m == "initialize").count(), 1);
    let group = crate::persisted_tmux_runtime_identity(&before)
        .unwrap()
        .unwrap()
        .process_group_id
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !matches!(
        crate::process_group_status(group),
        crate::ProcessGroupStatus::Stopped
    ) {
        assert!(Instant::now() < deadline, "unpublished provider survived");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn the_failed_turn_survives_a_provider_exit_during_the_wait() {
    let (h, _wait) = start_with_long_wait(&[], "60000");
    failure_observed(&h);
    assert_eq!(readiness(&h.context, &record(&h)), Readiness::Busy);
    kill_fixture(&h, "front-pid");
    wait_for_admission(&h, Readiness::Unobservable);
    assert_eq!(terminal_events(&h), failed_turn());
    let state = h.turn_state(ID);
    assert_eq!(state["last_turn"]["provider_failure_kind"], EXPIRED);
    assert_eq!(state["current_turn"], Value::Null);
}

#[test]
fn the_failed_turn_survives_a_stop_during_the_wait() {
    let (h, _wait) = start_with_long_wait(&[], "60000");
    failure_observed(&h);
    assert_eq!(readiness(&h.context, &record(&h)), Readiness::Busy);
    {
        let _lock = crate::acquire_session_record_lock(&h.context, ID).unwrap();
        crate::stop_session_runtime_locked(&h.context, &mut record(&h), &h.tmux.0).unwrap();
    }
    wait_for_admission(&h, Readiness::Unobservable);
    assert_eq!(terminal_events(&h), failed_turn());
    let state = h.turn_state(ID);
    assert_eq!(state["last_turn"]["provider_failure_kind"], EXPIRED);
    assert_eq!(state["current_turn"], Value::Null);
}

#[test]
fn an_empty_wait_adds_only_its_reason_to_the_recorded_failure() {
    let (h, _wait) = start_with_long_wait(&[], "8000");
    failure_observed(&h);
    let before = h.turn_state(ID);
    assert_eq!(readiness(&h.context, &record(&h)), Readiness::Busy);
    assert_eq!(before["last_turn"]["provider_failure_kind"], EXPIRED);
    wait_refusal(&h, "no_newer_login");
    wait_for_admission(&h, Readiness::Idle);
    let mut after = h.turn_state(ID);
    after["last_turn"]
        .as_object_mut()
        .unwrap()
        .remove("continuation_refused");
    assert_eq!(after, before);
    assert_eq!(terminal_events(&h), failed_turn());
}

/// The reason is written after input may have opened, so it must not touch a
/// turn that started since then.
#[test]
fn a_late_reason_changes_nothing_once_a_newer_turn_exists() {
    let path = |h: &Harness| crate::session_dir(&h.context, ID).join("activity.json");
    let note = |h: &Harness, runtime: &str| {
        let refusal = ContinuationRefusal::NoNewerLogin;
        let before = fs::read(path(h)).unwrap();
        let written = note_refusal(&h.context, ID, runtime, FIRST_PROMPT_REQUEST, refusal);
        assert!(!written.unwrap());
        assert_eq!(fs::read(path(h)).unwrap(), before);
    };
    let h = start(&["hold-continuation"], Some("2099-01-01T00:00:00Z"));
    h.wait_file("continuation-entered");
    wait_projected(&h, 3);
    let runtime = launch_id(&record(&h)).to_owned();
    // The failed turn is still the last one, but the next one is running.
    note(&h, &runtime);
    h.touch("continuation-release");
    prompt_frames_after_turn(&h);
    note(&h, &runtime);
    drop(h);

    let h = start(&[], None);
    prompt_frames_after_turn(&h);
    wait_refusal(&h, "no_newer_login");
    note(&h, "another-runtime");
}

#[test]
fn an_interrupt_during_the_wait_ends_it_without_continuing() {
    let (h, _wait) = start_with_long_wait(&[], "20000");
    h.wait_file("prompts");
    failure_observed(&h);
    // The wait consumes the interrupt at once and sends no continuation.
    assert_eq!(
        control::interrupt(&h.context, &record(&h)),
        Ok(Outcome::Interrupted)
    );
    // Idle arrives far before the 20 s limit, so the interrupt ended the wait.
    let deadline = Instant::now() + Duration::from_secs(5);
    while readiness(&h.context, &record(&h)) != Readiness::Idle {
        assert!(
            Instant::now() < deadline,
            "the interrupt did not end the renewal wait"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    // The failed turn is projected asynchronously like any record.
    wait_projected(&h, 2);
    assert_eq!(prompts(&h).len(), 1);
    assert!(!methods(&h).iter().any(|method| method == "session/close"));
    assert_eq!(
        h.turn_state(ID)["last_turn"]["provider_failure_kind"],
        EXPIRED
    );
}

#[test]
fn a_queued_mailbox_wake_stays_queued_through_the_wait() {
    let (h, _wait) = start_with_long_wait(&[], "8000");
    h.wait_file("prompts");
    failure_observed(&h);
    // The recorded failure does not open input for the wake.
    wait_projected(&h, 2);
    let candidate = wake_tests::queue_wake(&h, ID);
    // The recovering failure keeps input busy: the send is refused and the
    // wake stays queued while the bridge waits for the renewal.
    let err = send_tests::send(&h, ID, "competing prompt", &[]).unwrap_err();
    assert_eq!(err.code(), "send-session-not-idle");
    assert_eq!(
        wake::attempt(&h.context, &h.tmux.0, &record(&h), &candidate, 0),
        wake::Outcome::Deferred
    );
    assert_eq!(prompts(&h).len(), 1);
    // The wait ends without a renewal; the failed turn stays recorded.
    wait_for_admission(&h, Readiness::Idle);
    wait_refusal(&h, "no_newer_login");
    // The queued wake still runs on the same session, without a restart.
    let queued = crate::coordination::pending_notifications(&h.context).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].generation, candidate.generation);
    assert_eq!(
        wake_tests::wake(&h, ID, &queued[0]),
        wake::Outcome::Submitted
    );
    assert_eq!(prompt_frames_after_turn(&h).len(), 2);
}

#[test]
fn deleting_during_the_wait_is_not_delayed() {
    let (h, _wait) = start_with_long_wait(&[], "60000");
    h.wait_file("prompts");
    failure_observed(&h);
    // The bridge waits for a renewal no fixture provides. A delete kills the
    // runtime and must not wait on the renewal wait.
    let started = Instant::now();
    let deleted = crate::delete_session(&h.context, ID, h.tmux.0.clone()).unwrap();
    assert!(deleted.deleted, "the delete did not remove the session");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the delete waited on the renewal wait"
    );
}

#[test]
fn quotes_and_unrelated_failures_do_not_trigger_recovery() {
    for (switch, outcome) in [
        ("quoted-answer", "completed"),
        ("unrelated-failure", "failed"),
    ] {
        let h = start(&[switch], Some("2099-01-01T00:00:00Z"));
        assert_eq!(prompt_frames_after_turn(&h).len(), 1);
        assert_eq!(h.turn_state(ID)["last_turn"]["outcome"], outcome);
        assert_ne!(
            h.turn_state(ID)["last_turn"]["provider_failure_kind"],
            EXPIRED
        );
        assert!(!methods(&h).iter().any(|method| method == "session/close"));
    }
}

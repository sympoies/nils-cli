use super::*;
use crate::agy::send::{Readiness, readiness};
use crate::agy::turn::Outcome;
use crate::agy::{send_tests, wake, wake_tests};
use crate::load_session_record;
use pretty_assertions::assert_eq;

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
late_call() {
  update '"sessionUpdate":"tool_call_update","toolCallId":"late-1","kind":"execute","status":"in_progress"'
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

prompt=0
failed=no
worker=
while IFS= read -r line; do
  method=$(printf '%s' "$line" | sed -n 's/.*"method":"\([^"]*\)".*/\1/p')
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  printf '%s\n' "$method" >> methods.log
  case "$method" in
    initialize)
      response '"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"close":{}}}' ;;
    session/new) response '"sessionId":"'"$sid"'",'"$modes" ;;
    session/set_mode)
      response ''
      update '"sessionUpdate":"current_mode_update","currentModeId":"default"' ;;
    session/close)
      case "$line" in *"\"sessionId\":\"$sid\""*) ;; *) exit 12 ;; esac
      if [ -e hold-reload ]; then gate reload; fi
      if [ -e late-on-close ]; then late_call; fi
      if [ -n "$worker" ] && [ ! -e worker-lingers ]; then kill -9 "$worker"; worker=; fi
      response '' ;;
    session/load)
      case "$line" in *"\"sessionId\":\"$sid\""*) ;; *) exit 12 ;; esac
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
        if [ -e open-tool ]; then tool open; fi
        if [ -e newer-login ]; then mv newer-login "$login"; fi
        if [ -e quoted-answer ]; then
          answer "The logged failure was $expiry"
        elif [ -e unrelated-failure ]; then
          answer 'Reached the token limit'
          response '"stopReason":"max_tokens"'
          continue
        else
          answer "$expiry"
          failed=yes
          if [ -e late-update ]; then
            response '"stopReason":"end_turn"'
            tool open
            continue
          fi
        fi
      fi
      if [ "$prompt" -eq 1 ] && [ -e half-update ]; then
        # The next frame of the old worker arrives in two parts.
        printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n{"jsonrpc":"2.0",' "$id"
        (
          while [ ! -e half-release ]; do sleep 0.025; done
          printf '"method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"tool_call_update","toolCallId":"command-1","status":"completed"}}}\n' "$sid"
        ) &
        continue
      fi
      response '"stopReason":"end_turn"' ;;
  esac
done
"#;

fn login(path: &std::path::Path, expiry: &str) {
    let fixture = json!({"token":{"access_token":"synthetic","expiry":expiry}});
    crate::write_private_file(path, &serde_json::to_vec(&fixture).unwrap()).unwrap();
}

fn start(switches: &[&str], newer_expiry: Option<&str>) -> Harness {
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
    h.start_with(ID, switches);
    h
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
    }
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
    wait_projected(&h, 2);
    let deadline = Instant::now() + Duration::from_secs(10);
    while readiness(&h.context, &record(&h)) == Readiness::Busy {
        assert!(Instant::now() < deadline, "the recovery never ended");
        std::thread::sleep(Duration::from_millis(25));
    }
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
    wait_projected(&h, 2);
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
    wait_projected(&h, 2);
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
        wait_projected(&h, 2);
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

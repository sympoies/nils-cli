//! Guarded standalone send against a scripted stdio provider.

use std::fs;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use clap::Parser;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::send::{Confirmation, SendRefusal};
use super::tests::executable;
use super::turn_tests::{Harness, harness_with};
use crate::{CliError, cli};

/// Every prompt is recorded in `prompts`. A turn emits provider work, then
/// ends when `finish` appears. `silent` leaves the prompt without any
/// provider evidence at all.
pub(crate) const PROVIDER: &str = r#"#!/bin/sh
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
while IFS= read -r line; do
  case "$line" in
    *'"method":"session/prompt"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '%s\n' "$line" >> prompts
      [ -f silent ] && continue
      if [ -f executor-error ]; then
        printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"agent_message_chunk","messageId":"fixture","content":{"type":"text","text":"\n\n⚠ agent executor error: generating and executing: request failed: synthetic request: oauth2: token expired and refresh token is not set"}}}}'
        printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
        continue
      fi
      [ -f silent-until-finish ] || printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"working"}}}}'
      owner=$$
      (
        while [ ! -f finish ]; do kill -0 $owner 2>/dev/null || exit; sleep 0.05; done
        printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
      ) &
      ;;
  esac
done
"#;

fn harness() -> Harness {
    harness_with(PROVIDER)
}

fn prompts(h: &Harness) -> usize {
    fs::read_to_string(h.root.join("prompts")).map_or(0, |text| text.lines().count())
}

pub(crate) fn send(h: &Harness, id: &str, text: &str, extra: &[&str]) -> Result<Value, CliError> {
    let record = crate::load_session_record(&h.context, id).unwrap();
    let launch = record.runtime.as_ref().unwrap().launch_id.clone();
    let mut argv = vec![
        "agent-session",
        "send",
        id,
        "--text",
        text,
        "--key",
        "enter",
        "--require-idle",
        "--require-empty-composer",
        "--tmux-bin",
        h.tmux.0.to_str().unwrap(),
    ];
    if !extra.contains(&"--expect-runtime") {
        argv.extend(["--expect-runtime", &launch]);
    }
    argv.extend_from_slice(extra);
    let cli::Command::Send(args) = cli::Cli::try_parse_from(argv).unwrap().command else {
        panic!("send command")
    };
    crate::send::send_to_session(&h.context, args)
        .map(|result| serde_json::to_value(result).unwrap())
}

pub(crate) fn refused(result: Result<Value, CliError>) -> (String, Value) {
    let error = result.expect_err("the send must be refused");
    (
        error.code().to_string(),
        error.details().cloned().unwrap_or(Value::Null),
    )
}

/// The turn state is published before its journal row: wait for the row. The
/// journal is replaced atomically, so every line that is read is complete.
pub(super) fn wait_journal_row(h: &Harness, id: &str, kind: &str) -> Value {
    let path = crate::session_dir(&h.context, id).join("activity.journal.jsonl");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let journal = match fs::read_to_string(&path) {
            Ok(journal) => journal,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => panic!("failed to read {}: {err}", path.display()),
        };
        let row = journal
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|row| row["event"]["kind"] == kind);
        if let Some(row) = row {
            return row;
        }
        assert!(Instant::now() < deadline, "no {kind} row in the journal");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn expired_executor_message_after_launch_does_not_confirm_submission() {
    let h = harness();
    let id = "agy-send";
    h.start_with(id, &["finish"]);
    h.wait_file("prompts");
    let launch = h.wait_phase(id, "waiting");
    h.touch("executor-error");
    let key = ["--idempotency-key", "expired-turn"];
    let (code, details) = refused(send(&h, id, "follow-up", &key));
    assert_eq!(code, "agy-no-provider-work");
    assert_eq!(details["dispatched"], true);
    assert_eq!(details["submitted"], Value::Null);
    let finished = h.wait_next_result(id, &launch);
    assert_eq!(finished["last_turn"]["outcome"], "failed");
    let failure = wait_journal_row(&h, id, "turn_failed");
    assert_eq!(failure["event"]["failure_reason"], "agy_login_expired");
    assert_eq!(finished["last_turn"]["stop_reason"], "end_turn");
    assert_eq!(
        finished["last_turn"]["provider_failure_kind"],
        "agy_login_expired"
    );
    assert!(send(&h, id, "follow-up", &key).is_err());
    assert_eq!(prompts(&h), 2);
}

#[test]
fn eligible_text_reaches_an_idle_session_as_one_prompt() {
    let h = harness();
    h.start_idle("agy-send");
    let sent = send(
        &h,
        "agy-send",
        "synthetic send body",
        &["--idempotency-key", "k1"],
    )
    .unwrap();
    assert_eq!(sent["native"]["transport"], "agy_acp");
    assert_eq!(sent["submission"]["outcome"], "submitted");
    assert_eq!(prompts(&h), 1);
    let line = fs::read_to_string(h.root.join("prompts")).unwrap();
    assert!(line.contains("synthetic send body"));
    h.wait_phase("agy-send", "working");
    // The same key never dispatches twice.
    let (code, _) = refused(send(
        &h,
        "agy-send",
        "synthetic send body",
        &["--idempotency-key", "k1"],
    ));
    assert_ne!(code, "");
    assert_eq!(prompts(&h), 1);
}

#[test]
fn enabling_credits_after_launch_refuses_the_next_prompt() {
    use std::os::unix::fs::PermissionsExt;

    let h = harness();
    h.start_idle("agy-send");
    assert_eq!(prompts(&h), 0);
    // agy rewrites its own settings while the held bridge runs.
    let settings = h.home().join(".gemini/antigravity-cli/settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(&settings, br#"{"useG1Credits":true}"#).unwrap();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    let result = send(&h, "agy-send", "synthetic send body", &[]);
    assert!(
        result.is_err(),
        "a prompt must not reach credits-enabled agy"
    );
    assert_eq!(prompts(&h), 0);
}

#[test]
fn busy_session_refuses_before_any_write_and_keeps_the_key_usable() {
    let h = harness();
    h.start_with("agy-send", &[]);
    h.wait_file("prompts");
    h.wait_phase("agy-send", "working");
    let (code, details) = refused(send(
        &h,
        "agy-send",
        "second body",
        &["--idempotency-key", "k2"],
    ));
    assert_eq!(code, "send-session-not-idle");
    assert_eq!(details["submitted"], json!(false));
    assert_eq!(prompts(&h), 1);

    h.touch("finish");
    h.wait_phase("agy-send", "waiting");
    let result = send(&h, "agy-send", "second body", &["--idempotency-key", "k2"]).unwrap();
    assert_eq!(result["submission"]["enter_presses"], 0);
    let frames = fs::read_to_string(h.root.join("prompts")).unwrap();
    let frames: Vec<Value> = frames
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames.len(), 2);
    assert_ne!(frames[0]["id"], frames[1]["id"]);
    assert_eq!(
        frames[0]["params"]["sessionId"],
        frames[1]["params"]["sessionId"]
    );
}

#[test]
fn identity_drift_refuses_before_any_write() {
    let h = harness();
    h.start_idle("agy-send");
    for drift in [
        [
            "--expect-provider-session",
            "00000000-0000-4000-8000-000000000000",
        ],
        ["--expect-runtime", "stale-launch"],
    ] {
        let (code, details) = refused(send(&h, "agy-send", "drift body", &drift));
        assert_eq!(code, "send-identity-mismatch");
        assert_eq!(details["submitted"], json!(false));
    }
    assert_eq!(prompts(&h), 0);
}

#[test]
fn a_write_without_provider_evidence_keeps_the_claim_and_the_guard() {
    let h = harness();
    h.start_idle("agy-send");
    h.touch("silent");
    let _budget = crate::send::test_budget::Scope::enter(Duration::from_millis(900));
    let (code, details) = refused(send(
        &h,
        "agy-send",
        "silent body",
        &["--idempotency-key", "k3"],
    ));
    assert_eq!(code, "send-native-unconfirmed");
    assert_eq!(details["dispatched"], json!(true));
    assert_eq!(details["submitted"], Value::Null);
    assert_eq!(prompts(&h), 1);
    // The consumed claim blocks a replay under the same key, and the turn
    // that may be running blocks a different key.
    let (_, replay) = refused(send(
        &h,
        "agy-send",
        "silent body",
        &["--idempotency-key", "k3"],
    ));
    assert_ne!(replay["dispatched"], json!(true));
    h.wait_phase("agy-send", "working");
    let (code, _) = refused(send(
        &h,
        "agy-send",
        "other body",
        &["--idempotency-key", "k4"],
    ));
    assert_eq!(code, "send-session-not-idle");
    assert_eq!(prompts(&h), 1);
}

/// A slow guard observation — a hosted runner whose tmux `has-session` probe
/// costs more than the test budget — must still reach the provider-evidence
/// wait and the intended unconfirmed outcome, never an observation timeout.
/// The test budget shortens only the evidence wait, never the guard phase.
#[test]
fn a_slow_guard_observation_still_reaches_the_unconfirmed_outcome() {
    let h = harness();
    h.start_idle("agy-send");
    h.touch("silent");
    // Simulate a slow hosted runner: the `has-session` probe that the guard
    // observation runs before the evidence wait costs more than the budget.
    let script = fs::read_to_string(h.tmux.0.to_str().unwrap()).unwrap();
    executable(
        &h.tmux.0,
        &script.replace(
            "#!/bin/sh\n",
            "#!/bin/sh\nif [ \"$1\" = has-session ]; then sleep 0.3; fi\n",
        ),
    );
    let _budget = crate::send::test_budget::Scope::enter(Duration::from_millis(100));
    let (code, details) = refused(send(
        &h,
        "agy-send",
        "slow body",
        &["--idempotency-key", "k-slow"],
    ));
    assert_eq!(code, "send-native-unconfirmed");
    assert_eq!(details["dispatched"], json!(true));
    assert_eq!(prompts(&h), 1);
}

#[test]
fn only_one_concurrent_writer_reaches_the_provider() {
    let h = harness();
    h.start_idle("agy-send");
    let record = crate::load_session_record(&h.context, "agy-send").unwrap();
    let barrier = Arc::new(Barrier::new(4));
    let results: Vec<_> = (0..4)
        .map(|n| {
            let (context, record, barrier) = (h.context.clone(), record.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                super::send::dispatch(
                    &context,
                    &record,
                    &format!("writer {n}"),
                    Duration::from_secs(3),
                    None,
                )
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    let accepted = results
        .iter()
        .filter(|result| **result == Ok(Confirmation::ProviderWork))
        .count();
    assert_eq!(accepted, 1, "{results:?}");
    assert!(
        results
            .iter()
            .all(|result| matches!(result, Ok(_) | Err(SendRefusal::Busy))),
        "{results:?}"
    );
    assert_eq!(prompts(&h), 1);
}

#[test]
fn incomplete_text_send_names_only_the_missing_requirements() {
    let h = harness();
    h.start_idle("agy-send");
    let record = crate::load_session_record(&h.context, "agy-send").unwrap();
    let enter = [crate::SpecialKey::Enter];
    for (keys, idle, empty, missing) in [
        (
            &[][..],
            true,
            false,
            "--key enter, --require-empty-composer",
        ),
        (&enter[..], false, true, "--require-idle"),
        (&[][..], true, true, "--key enter"),
    ] {
        let guards = crate::send_guard::GuardArgs {
            require_idle: idle,
            require_empty_composer: empty,
            ..Default::default()
        };
        let error = super::refuse_send(&record, Some("body"), keys, &guards, false).unwrap_err();
        assert_eq!(error.message(), format!("agy text send requires {missing}"));
    }
}

#[test]
fn unguarded_slash_and_oversized_input_stay_withheld() {
    let h = harness();
    h.start_idle("agy-send");
    let plain = |text: &str| {
        let cli::Command::Send(args) = cli::Cli::try_parse_from([
            "agent-session",
            "send",
            "agy-send",
            "--text",
            text,
            "--key",
            "enter",
        ])
        .unwrap()
        .command
        else {
            panic!("send command")
        };
        crate::send::send_to_session(&h.context, args).map(|_| ())
    };
    assert_eq!(
        plain("unguarded body").unwrap_err().code(),
        "agy-send-unsupported"
    );
    let (code, _) = refused(send(&h, "agy-send", "/compact", &[]));
    assert_eq!(code, "send-native-command-unsupported");
    let (code, _) = refused(send(&h, "agy-send", &"x".repeat(40 * 1024), &[]));
    assert_eq!(code, "agy-send-input-too-large");
    assert_eq!(prompts(&h), 0);
}

#[test]
fn escape_heavy_text_is_bounded_by_its_encoded_size_before_the_claim() {
    let h = harness();
    h.start_idle("agy-send");
    // Small raw size, but each control character encodes to six bytes.
    let heavy = "\u{1}".repeat(11_000);
    assert!(heavy.len() < 32 * 1024);
    let (code, details) = refused(send(&h, "agy-send", &heavy, &["--idempotency-key", "k5"]));
    assert_eq!(code, "agy-send-input-too-large");
    assert_eq!(details, Value::Null);
    assert_eq!(prompts(&h), 0);
    // The refusal consumed no claim: the same key still dispatches.
    send(&h, "agy-send", "short body", &["--idempotency-key", "k5"]).unwrap();
    assert_eq!(prompts(&h), 1);
}

#[test]
fn every_other_withheld_form_is_refused_by_eligibility() {
    let h = harness();
    h.start_idle("agy-send");
    let record = crate::load_session_record(&h.context, "agy-send").unwrap();
    let guarded = || crate::send_guard::GuardArgs {
        require_idle: true,
        require_empty_composer: true,
        ..Default::default()
    };
    let enter = [crate::SpecialKey::Enter];
    let check = |guards: &crate::send_guard::GuardArgs, withheld: bool| {
        super::refuse_send(&record, Some("body"), &enter, guards, withheld)
            .map_err(|error| error.code().to_string())
    };
    assert_eq!(check(&guarded(), false), Ok(()));
    // A mailbox wake or notice, or an owner terminal command.
    assert_eq!(check(&guarded(), true), Err("agy-send-unsupported".into()));
    let mut envelope = guarded();
    envelope.notice_envelope = true;
    assert_eq!(check(&envelope, false), Err("agy-send-unsupported".into()));
    let mut queued = guarded();
    queued.expected_idle_ready_boundary = Some("00000000-0000-4000-8000-000000000000".into());
    assert_eq!(check(&queued, false), Err("agy-send-unsupported".into()));
}

#[test]
fn list_from_another_tmux_server_preserves_the_next_turn() {
    use super::tests::Tmux;
    use std::process::Command;

    let h = harness();
    let id = "agy-private";
    h.start_idle(id);

    // The harness pins the provider to its own socket. Give the inventory
    // client a different, populated default server under a private directory.
    let other = Tmux(h.home().join("other-tmux"));
    let tmux = nils_common::process::find_in_path("tmux").unwrap();
    executable(
        &other.0,
        &format!(
            "#!/bin/sh\nexport TMUX_TMPDIR={}\nexec {} -f /dev/null \"$@\"\n",
            shell_words::quote(h.home().to_str().unwrap()),
            shell_words::quote(tmux.to_str().unwrap()),
        ),
    );
    assert!(
        Command::new(&other.0)
            .args(["new-session", "-d", "-s", "unrelated", "/bin/sleep", "60"])
            .status()
            .unwrap()
            .success()
    );
    let views = crate::session_views::list_sessions(&h.context, Some(&other.0)).unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].id, id);

    send(&h, id, "synthetic body", &[]).unwrap();
    h.wait_file(
        crate::session_dir(&h.context, id)
            .join("activity.journal.jsonl")
            .to_str()
            .unwrap(),
    );
    wait_journal_row(&h, id, "turn_started");
    let state = h.turn_state(id);
    assert_eq!(state["phase"], "working", "{state}");
    assert!(state["current_turn"].is_object());
    assert_eq!(views[0].status, "unknown");
    assert!(views[0].runtime_exit.is_none());
    let journal = crate::lifecycle::read(&h.context, id, 1000).unwrap();
    assert!(
        journal["records"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["operation"] != "exit-observed")
    );
    assert!(
        !h.context
            .state_dir
            .join("lifecycle")
            .join(id)
            .join("exit-observed.json")
            .exists()
    );
}

/// A provider that stays silent after each prompt until the test releases
/// frames for it.
pub(crate) mod late {
    use super::*;

    pub(crate) const CONVERSATION: &str = "f9bff36a-8b35-4a34-8be3-706623580c78";
    pub(crate) const BANNER: &str =
        "\n⚠ RESOURCE_EXHAUSTED (code 429): Synthetic quota reached. Resets in 2h24m56s.\n";
    /// Stands for the request id of the prompt that is waiting.
    const REQUEST: &str = "\"request-id\"";

    pub(crate) fn harness() -> Harness {
        let (setup, _) = PROVIDER.split_once("while IFS=").unwrap();
        harness_with(&format!(
            "{setup}{}",
            r#"owner=$$
(
  while kill -0 $owner 2>/dev/null; do
    if [ -f release ]; then
      read -r id < request
      sed "s/\"request-id\"/$id/" release
      rm release
    fi
    sleep 0.02
  done
) &
while IFS= read -r line; do
  case "$line" in
    *'"method":"session/prompt"'*)
      id=${line#*\"id\":}
      printf '%s\n' "${id%%[!0-9]*}" > request
      printf '%s\n' "$line" >> prompts
      ;;
  esac
done
"#
        ))
    }

    pub(crate) fn update(update: Value) -> String {
        json!({"jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": CONVERSATION, "update": update}})
        .to_string()
    }

    pub(crate) fn text(text: &str) -> String {
        update(json!({"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": text}}))
    }

    pub(crate) fn end() -> String {
        format!(r#"{{"jsonrpc":"2.0","id":{REQUEST},"result":{{"stopReason":"end_turn"}}}}"#)
    }

    /// Let the provider write `frames` for the prompt it received last.
    pub(crate) fn release(h: &Harness, frames: &[String]) {
        let pending = h.root.join("release");
        let deadline = Instant::now() + Duration::from_secs(5);
        while pending.exists() {
            assert!(Instant::now() < deadline, "the provider read no frames");
            std::thread::sleep(Duration::from_millis(10));
        }
        let staged = h.root.join("release.staged");
        fs::write(&staged, frames.join("\n") + "\n").unwrap();
        fs::rename(staged, pending).unwrap();
    }

    pub(crate) fn prompts(h: &Harness) -> usize {
        super::prompts(h)
    }
}

//! The configured model is admitted against the launch host's `agy models`
//! listing, not the ACP session option list (#4757): agy 1.5.30 offers only
//! model families through the session surface while the listing carries the
//! concrete ids. A set of a concrete id is therefore confirmed by the family
//! the session echoes back, never by the id itself.

use nils_test_support::EnvGuard;
use pretty_assertions::assert_eq;

use super::turn_tests::harness_with;

/// The concrete id the host listing carries and the session surface does not.
/// The scripted session below advertises the family `fixture-neon`, a
/// `-`-boundary prefix of this id, and echoes it back for a concrete set.
const MODEL: &str = "fixture-neon-medium";

/// A verified 1.5.30 whose `agy models` listing carries MODEL and whose
/// session offers only families. A set of the concrete id is answered without
/// error while the reply echoes the family as currentValue, exactly like
/// agy 1.5.30. Switch files in the harness root reconfigure the scripted
/// host: `set-rejected` makes the session answer an error for the set;
/// `echo-wrong-family` makes it echo another advertised family;
/// `listing-prefix-only` drops the concrete id from the listing;
/// `listing-second-column` carries the concrete id in a name column only;
/// `listing-longer-id` carries only an id with the concrete id as its strict
/// prefix; `models-exit-fail` prints the full listing but exits non-zero;
/// `echo-no-boundary` advertises and echoes a non-boundary prefix;
/// `echo-unadvertised-family` echoes a boundary prefix the session never
/// advertises; `echo-missing` answers the set without a model option.
pub(super) const PROVIDER: &str = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.5.32'; exit 0; fi
if [ "$*" = "acp --help" ]; then printf '  --stdio  Run over stdio\n  --process-per-session  Separate workers\n'; exit 0; fi
if [ "$*" = "usage --json" ]; then
  cat "$HOME/usage.json"
  exit $?
fi
if [ -f require-file-storage ] && { [ "$1" = models ] || [ "$2" = --stdio ]; }; then
  [ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = 1 ] && [ -z "${AGY_UNIFIED_LOGIN+x}" ] || exit 1
fi
if [ "$*" = "models" ]; then
  touch "$HOME/listed"
  if [ -f models-signed-out ]; then
    echo 'Error: Please sign in to view available models. Launch the CLI without arguments to sign in.' >&2
    echo 'private diagnostic' >&2
    exit 1
  fi
  if [ -f listing-prefix-only ]; then
    printf 'fixture-neon\tFixture Neon\n'
    printf 'fixture-carbon\tFixture Carbon\n'
    exit 0
  fi
  if [ -f listing-second-column ]; then
    printf 'fixture-carbon\tfixture-neon-medium\n'
    printf 'fixture-neon\tFixture Neon\n'
    exit 0
  fi
  if [ -f listing-longer-id ]; then
    printf 'fixture-neon-medium-extra\tFixture Neon (Medium Extra)\n'
    printf 'fixture-carbon\tFixture Carbon\n'
    exit 0
  fi
  if [ -f models-exit-fail ]; then
    printf 'fixture-neon-medium\tFixture Neon (Medium)\n'
    printf 'fixture-carbon\tFixture Carbon\n'
    exit 1
  fi
  printf 'fixture-neon-medium\tFixture Neon (Medium)\n'
  printf 'fixture-carbon\tFixture Carbon\n'
  exit 0
fi
if [ -f "$HOME/usage.json" ]; then
  [ "$*" = "acp --stdio --process-per-session" ] || exit 10
else
  [ "$*" = "acp --stdio" ] || exit 10
fi
touch "$HOME/acp-started"
# Distinct simultaneous sessions must never share a conversation writer lock.
SID=f9bff36a-8b35-4a34-8be3-706623580c78
if [ -f "$HOME/conversation" ]; then SID=$(cat "$HOME/conversation"); fi
IFS= read -r line || exit 11
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r line || exit 12
if [ -f echo-no-boundary ]; then
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]},"configOptions":[{"id":"model","type":"select","currentValue":"fixture-neon","options":[{"value":"fixture-neon"},{"value":"fixture-carbon"},{"value":"fixture-neon-me"}]}]}}'
else
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]},"configOptions":[{"id":"model","type":"select","currentValue":"fixture-neon","options":[{"value":"fixture-neon"},{"value":"fixture-carbon"}]}]}}'
fi
IFS= read -r line || exit 13
case "$line" in
  *'"method":"session/set_config_option"'*'"configId":"model"'*'"value":"fixture-neon-medium"'*) ;;
  *'"method":"session/set_config_option"'*'"configId":"model"'*'"value":"fixture-carbon"'*) carbon=1 ;;
  *) exit 14 ;;
esac
touch model-set
printf '%s' "$line" > "$HOME/model-request"
watch_prompts() {
  while IFS= read -r line; do
    case "$line" in *'"method":"session/prompt"'*) touch prompt-seen ;; esac
  done
}
if [ -f set-rejected ]; then
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"error":{"code":-32602,"message":"Unknown model ID: fixture-neon-medium"}}'
  watch_prompts
  exit 0
fi
if [ "$carbon" = 1 ]; then
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"id":"model","type":"select","currentValue":"fixture-carbon"}]}}'
elif [ -f echo-missing ]; then
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{}}'
elif [ -f echo-no-boundary ]; then
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"id":"model","type":"select","currentValue":"fixture-neon-me"}]}}'
elif [ -f echo-unadvertised-family ]; then
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"id":"model","type":"select","currentValue":"fixture"}]}}'
elif [ -f echo-wrong-family ]; then
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"id":"model","type":"select","currentValue":"fixture-carbon"}]}}'
else
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"id":"model","type":"select","currentValue":"fixture-neon"}]}}'
fi
IFS= read -r line || exit 15
case "$line" in
  *'"method":"session/set_mode"'*'"modeId":"default"'*) ;;
  *'"method":"session/prompt"'*) touch prompt-seen; exit 16 ;;
  *) exit 16 ;;
esac
printf '%s\n' '{"jsonrpc":"2.0","id":5,"result":{}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"current_mode_update","currentModeId":"default"}}}'
watch_prompts
"#;

#[test]
fn launch_admits_a_model_listed_by_agy_models() {
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    let view = h.start_idle("agy-model-listed");
    assert_eq!(view["model"], MODEL);
    assert_eq!(view["startup"]["state"], "ready");
    assert!(
        h.root.join("model-set").is_file(),
        "the concrete id must reach session/set_config_option"
    );
}

#[test]
fn launch_refuses_a_model_set_the_session_rejects() {
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    h.touch("set-rejected");
    let error = match h.start_idle_outcome("agy-model-rejected") {
        Ok(_) => panic!("a rejected model set must refuse readiness"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "agy-model-unverified");
    // #4757: the pre-fix membership gate refuses before any set, so this
    // marker is the observation that session/set_config_option ran at all.
    assert!(h.root.join("model-set").is_file());
}

#[test]
fn launch_refuses_an_echo_that_is_not_the_models_family() {
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    h.touch("echo-wrong-family");
    let error = match h.start_idle_outcome("agy-model-wrong-family") {
        Ok(_) => panic!("a wrong-family echo must refuse readiness"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "agy-model-unverified");
    // #4757: the set must reach session/set_config_option before the
    // wrong-family echo can fence it, so the marker proves the attempt.
    assert!(h.root.join("model-set").is_file());
}

// Review repair for #4757 (reviewer 06b26a28, generation 1): the listing
// exact-match, first-column, exit-status and echo dash-boundary,
// advertised-family and missing-echo conditions were untested and each
// survived its mutation. Each test below is the red anchor for one of those
// mutants: it fails with a plain assertion when the mutant admits the case.

#[test]
fn launch_refuses_a_listing_that_carries_only_the_family_prefix() {
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    h.touch("listing-prefix-only");
    let refusal = match h.start_idle_outcome("agy-model-prefix-only") {
        Ok(_) => String::from("ready"),
        Err(error) => error.code().to_string(),
    };
    assert_eq!(refusal, "agy-model-unverified");
    // The listing gate refuses before any set, so the set marker stays absent.
    assert!(!h.root.join("model-set").is_file());
}

#[test]
fn launch_refuses_a_model_the_listing_carries_only_in_the_second_column() {
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    h.touch("listing-second-column");
    let refusal = match h.start_idle_outcome("agy-model-second-column") {
        Ok(_) => String::from("ready"),
        Err(error) => error.code().to_string(),
    };
    assert_eq!(refusal, "agy-model-unverified");
    // Only the first tab column is the model id; a name-column match is not
    // a listing match, and the set must never run.
    assert!(!h.root.join("model-set").is_file());
}

#[test]
fn launch_refuses_a_listing_that_carries_only_a_longer_id() {
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    h.touch("listing-longer-id");
    let refusal = match h.start_idle_outcome("agy-model-listing-longer-id") {
        Ok(_) => String::from("ready"),
        Err(error) => error.code().to_string(),
    };
    assert_eq!(refusal, "agy-model-unverified");
    // The configured model is a strict prefix of a listed id, not a listing
    // member itself: only an exact first-column match admits, so the set must
    // never run. This is the red anchor for the `id.starts_with(model)`
    // mutant of the listing gate (reviewer 06b26a28, generation 2).
    assert!(!h.root.join("model-set").is_file());
}

#[test]
#[cfg(target_os = "linux")]
fn managed_model_and_session_children_force_file_storage() {
    let h = harness_with(PROVIDER);
    h.touch("require-file-storage");
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    let _override = EnvGuard::set(&h.lock, "AGY_UNIFIED_LOGIN", "false");
    let result = h.start_idle_outcome("agy-model-managed");
    assert_eq!(result.as_ref().err().map(|e| e.code()), None);
}

#[test]
fn signed_out_models_probe_returns_only_the_login_refusal() {
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    h.touch("models-signed-out");
    let error = match h.start_idle_outcome("agy-models-signed-out") {
        Ok(_) => panic!("signed-out model probe admitted a launch"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "agy-not-logged-in");
    assert!(!error.message().contains("private diagnostic"));
    assert!(
        !error
            .message()
            .contains("Please sign in to view available models")
    );
}

#[test]
fn launch_refuses_a_models_listing_that_exits_non_zero() {
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    h.touch("models-exit-fail");
    let refusal = match h.start_idle_outcome("agy-models-exit-fail") {
        Ok(_) => String::from("ready"),
        Err(error) => error.code().to_string(),
    };
    assert_eq!(refusal, "agy-model-unverified");
    // A non-zero listing exit refuses even when the stdout carries the id.
    assert!(!h.root.join("model-set").is_file());
}

#[test]
fn launch_refuses_an_echo_that_is_not_a_dash_boundary_prefix() {
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    h.touch("echo-no-boundary");
    let refusal = match h.start_idle_outcome("agy-model-echo-no-boundary") {
        Ok(_) => String::from("ready"),
        Err(error) => error.code().to_string(),
    };
    assert_eq!(refusal, "agy-model-unverified");
    // The session accepted the set (marker present) but echoed a prefix that
    // stops mid-token, which is not a family boundary.
    assert!(h.root.join("model-set").is_file());
}

#[test]
fn launch_refuses_an_unadvertised_family_echo() {
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    h.touch("echo-unadvertised-family");
    let refusal = match h.start_idle_outcome("agy-model-unadvertised") {
        Ok(_) => String::from("ready"),
        Err(error) => error.code().to_string(),
    };
    assert_eq!(refusal, "agy-model-unverified");
    // The echo is a boundary prefix of the model but a family the session
    // never advertised in its model option, so it does not confirm.
    assert!(h.root.join("model-set").is_file());
}

#[test]
fn launch_refuses_a_set_reply_without_an_echo() {
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    h.touch("echo-missing");
    let refusal = match h.start_idle_outcome("agy-model-echo-missing") {
        Ok(_) => String::from("ready"),
        Err(error) => error.code().to_string(),
    };
    assert_eq!(refusal, "agy-model-unverified");
    // The session answered the set without a model option; nothing echoes a
    // family, so nothing confirms.
    assert!(h.root.join("model-set").is_file());
}

#[test]
fn agy_acp_model_tracks_the_selected_id_and_refreshes_from_the_bound_transcript() {
    let provider = super::turn_tests::PROVIDER.replace(
        r#""modes":"#,
        r#""models":{"currentModelId":"fixture-neon-high"},"configOptions":[{"id":"model","type":"select","currentValue":"fixture-neon"}],"modes":"#,
    );
    let h = harness_with(&provider);
    let id = "agy-selected";
    h.start_idle(id);
    let views = crate::session_views::list_sessions(&h.context, Some(&h.tmux.0)).unwrap();
    assert_eq!(
        serde_json::to_value(&views[0]).unwrap()["model"],
        "fixture-neon-high"
    );
    let logs = h.home().join(
        ".gemini/antigravity-cli/brain/f9bff36a-8b35-4a34-8be3-706623580c78/.system_generated/logs",
    );
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join("transcript_full.jsonl"), concat!(
        r#"{"step_index":1,"type":"PLANNER_RESPONSE","source":"MODEL","status":"DONE","model":"fixture-carbon","content":"Answer"}"#, "\n",
        r#"{"step_index":2,"type":"GENERIC","source":"MODEL","status":"DONE","model":"ignored"}"#, "\n",
    )).unwrap();
    let result = crate::session_model::refresh::refresh(&h.context, id).unwrap();
    assert_eq!(result["session"]["model"], "fixture-carbon");
}

#[test]
fn direct_start_selects_the_explicit_model_in_the_default_home() {
    let h = harness_with(PROVIDER);
    let id = "explicit-model";
    h.sessions.lock().unwrap().push(id.to_owned());
    let output = std::process::Command::new(nils_test_support::bin::resolve("agent-session"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", h.home())
        .env("AGENT_HOME", h.home().join("agent-home"))
        .env("XDG_RUNTIME_DIR", h.home())
        .env(super::MODEL_ENV, "fixture-carbon")
        .arg("--state-dir")
        .arg(&h.context.state_dir)
        .args([
            "start", "--agent", "agy", "--id", id, "--model", MODEL, "--format", "json",
        ])
        .arg("--cwd")
        .arg(&h.root)
        .arg("--tmux-bin")
        .arg(&h.tmux.0)
        .arg("--agent-bin")
        .arg(h.home().join("fake-agy"))
        .output()
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{body}");
    assert_eq!(body["data"]["startup"]["state"], "ready");
    assert_eq!(body["data"]["model"], MODEL);
    let request: serde_json::Value =
        serde_json::from_slice(&std::fs::read(h.home().join("model-request")).unwrap()).unwrap();
    assert_eq!(request["params"]["value"], MODEL);
}

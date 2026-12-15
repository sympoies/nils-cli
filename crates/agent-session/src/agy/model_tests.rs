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
/// agy 1.5.30. The `set-rejected` switch makes the session answer an error for
/// the set; `echo-wrong-family` makes it echo another advertised family.
const PROVIDER: &str = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.5.30'; exit 0; fi
if [ "$*" = "models" ]; then
  printf 'fixture-neon-medium\tFixture Neon (Medium)\n'
  printf 'fixture-carbon\tFixture Carbon\n'
  exit 0
fi
[ "$*" = "acp --sandbox" ] || exit 10
SID=f9bff36a-8b35-4a34-8be3-706623580c78
IFS= read -r line || exit 11
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r line || exit 12
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]},"configOptions":[{"id":"model","type":"select","currentValue":"fixture-neon","options":[{"value":"fixture-neon"},{"value":"fixture-carbon"}]}]}}'
IFS= read -r line || exit 13
case "$line" in
  *'"method":"session/set_config_option"'*'"configId":"model"'*'"value":"fixture-neon-medium"'*) ;;
  *) exit 14 ;;
esac
touch model-set
if [ -f set-rejected ]; then
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"error":{"code":-32602,"message":"Unknown model ID: fixture-neon-medium"}}'
  exec cat
fi
if [ -f echo-wrong-family ]; then
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"id":"model","type":"select","currentValue":"fixture-carbon"}]}}'
else
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"id":"model","type":"select","currentValue":"fixture-neon"}]}}'
fi
IFS= read -r line || exit 15
case "$line" in
  *'"method":"session/set_mode"'*'"modeId":"plan"'*) ;;
  *) exit 16 ;;
esac
printf '%s\n' '{"jsonrpc":"2.0","id":4,"result":{}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"current_mode_update","currentModeId":"plan"}}}'
exec cat
"#;

#[test]
fn launch_admits_a_model_listed_by_agy_models() {
    let h = harness_with(PROVIDER);
    let _model = EnvGuard::set(&h.lock, "AGENT_SESSION_AGY_MODEL", MODEL);
    let view = h.start_idle("agy-model-listed");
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

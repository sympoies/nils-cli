//! The start deadline of the first `session/new`: a slow provider answer is
//! not a failed start, and only the deadline that actually elapsed is named.

use pretty_assertions::{assert_eq, assert_ne};

use super::turn_tests::{PROVIDER, harness_with};

/// Long enough to outlast the deadline a slow answer must survive, short
/// enough for the start ratchet.
const SLOW_NEW_SECONDS: u64 = 6;

const ID: &str = "agy-slow-session-new";

/// The shared provider with a delayed `session/new` answer: the second frame
/// read is the `session/new` request.
fn delayed_provider(seconds: u64) -> String {
    let provider = PROVIDER.replace(
        "IFS= read -r line || exit 12\nprintf",
        &format!("IFS= read -r line || exit 12\nsleep {seconds}\nprintf"),
    );
    assert_ne!(provider, PROVIDER, "the delay must reach session/new");
    provider
}

#[test]
fn a_slow_session_new_answer_still_starts_the_session() {
    let harness = harness_with(&delayed_provider(SLOW_NEW_SECONDS));
    let started = harness.start_idle_outcome(ID);
    assert_eq!(
        started.as_ref().err().map(crate::CliError::code),
        None,
        "a slow but successful session/new must not fail the start: {:?}",
        started.as_ref().err().map(crate::CliError::message),
    );
    assert_eq!(started.unwrap()["startup"]["state"], "ready");
}

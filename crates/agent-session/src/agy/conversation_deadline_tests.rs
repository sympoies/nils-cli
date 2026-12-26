//! The start deadline of the first `session/new`: a slow provider answer is
//! not a failed start, and only the deadline that actually elapsed is named.

use std::time::Duration;

use pretty_assertions::{assert_eq, assert_ne};
use tokio::io::{AsyncWriteExt, BufReader};

use super::approval::Policy;
use super::turn_tests::{PROVIDER, harness_with};
use super::usage::Capture;
use crate::CliError;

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
        started.as_ref().err().map(CliError::code),
        None,
        "a slow but successful session/new must not fail the start: {:?}",
        started.as_ref().err().map(CliError::message),
    );
    assert_eq!(started.unwrap()["startup"]["state"], "ready");
}

/// `initialize` succeeds and nothing else ever arrives. The reply carries the
/// request id, because a frame without one is not an answer to request 1.
const INITIALIZED: &str = concat!(
    r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#,
    "\n"
);

/// The same, for a resume: the exchange reaches `session/load` only when the
/// provider advertises that it can load a session.
const LOADABLE: &str = concat!(
    r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}"#,
    "\n",
);

/// The exchange against a provider that answers `initialize` and then goes
/// quiet, together with everything the client asked for.
///
/// A silent provider blocks the reader, so only the deadline ends it. A
/// provider that ends the exchange is a different case and is tested apart.
async fn against_a_silent_provider(
    deadline: Duration,
    resumed: Option<&str>,
) -> (CliError, String) {
    let (mut peer, client_output) = tokio::io::duplex(4096);
    peer.write_all(
        if resumed.is_none() {
            INITIALIZED
        } else {
            LOADABLE
        }
        .as_bytes(),
    )
    .await
    .unwrap();
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let capture = Capture::new(&context, "fixture");
    let mut asked = vec![];
    let error = super::open_conversation(
        deadline,
        resumed,
        &mut asked,
        &mut BufReader::new(client_output),
        &Policy::deny_all(),
        "/example/workspace",
        None,
        &capture,
    )
    .await
    .err()
    .expect("a provider that never answers must reach the deadline");
    (error, String::from_utf8(asked).unwrap())
}

#[tokio::test]
async fn a_create_that_outlasts_its_deadline_is_named() {
    let (error, asked) = against_a_silent_provider(Duration::from_secs(2), None).await;
    assert_eq!(error.code(), "agy-conversation-timeout");
    assert_eq!(
        error.message(),
        "timed out after 2 seconds while creating the conversation",
    );
    // A late answer is waited for and never retried: a retry could leave a
    // second conversation behind when the first answer finally lands.
    assert_eq!(asked.matches("\"session/new\"").count(), 1, "{asked}");
}

#[tokio::test]
async fn a_resume_that_outlasts_its_deadline_names_resuming() {
    let (error, asked) = against_a_silent_provider(Duration::from_secs(2), Some("recorded")).await;
    assert_eq!(error.code(), "agy-conversation-timeout");
    assert_eq!(
        error.message(),
        "timed out after 2 seconds while resuming the conversation",
    );
    assert_eq!(asked.matches("\"session/load\"").count(), 1, "{asked}");
    assert_eq!(asked.matches("\"session/new\"").count(), 0, "{asked}");
}

/// A provider that ends the exchange is still an exited provider. Only the
/// deadline that elapsed is named differently now.
#[tokio::test]
async fn a_provider_that_ends_the_exchange_is_still_reported_exited() {
    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let capture = Capture::new(&context, "fixture");
    let mut asked = vec![];
    // The reader ends after `initialize`, which a provider that exits does too.
    let error = super::open_conversation(
        Duration::from_secs(30),
        None,
        &mut asked,
        &mut BufReader::new(INITIALIZED.as_bytes()),
        &Policy::deny_all(),
        "/example/workspace",
        None,
        &capture,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(error.code(), "agy-acp-provider-unavailable");
}

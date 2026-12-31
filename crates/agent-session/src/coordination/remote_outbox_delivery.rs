//! Outbox delivery primitives for the federation drain: the bounded relay
//! POST and the first-attempt stale-incarnation repair.

use serde_json::Value;

use super::{
    Config, Envelope, Origin, Outbox, Responder, client, lock_journal, peers_from, response_json,
    unavailable,
};
use crate::{CliContext, CliError};

/// One bounded federation relay POST. No guard may span this call.
pub(super) fn relay_post(config: &Config, envelope: &Envelope<Origin>) -> Result<Value, CliError> {
    let request = client()?.post(format!("{}/api/coordination/relay/v1", config.url));
    // The subprocess fixture names only its first source daemon this way.
    #[cfg(debug_assertions)]
    let request = if std::env::args_os().next().as_deref()
        == Some(std::ffi::OsStr::new("agent-session-test-short-relay"))
    {
        request.timeout(std::time::Duration::from_secs(2))
    } else {
        request
    };
    request
        .bearer_auth(&config.token)
        .json(envelope)
        .send()
        .map_err(|_| unavailable())
        .and_then(|response| response_json(response, Responder::Relay))
}

/// Repair a first-attempt incarnation conflict on an ordinary session send.
/// Service sends and forwards keep their queued recipient incarnation.
/// For ordinary sends the conflict indicates a resolution gap. The
/// destination fences before persisting, so the refused envelope was never
/// admitted. Re-resolve through federation and retry once under the same
/// message id and idempotency key. Returns `None` when no repair applies,
/// the queued entry is gone, or federation shows no fresher incarnation, so
/// the caller keeps the conservative refusal; `Some(retry)` carries the
/// retried delivery result. Session-id fencing stays strict: only the exact
/// session id on the same machine is considered, replies keep their
/// historical origin address, and a conflict after any prior unconfirmed
/// attempt keeps the conservative classification: nondelivery is not
/// provable there.
pub(super) fn repair_first_conflict(
    config: &Config,
    context: &CliContext,
    entry: &mut Outbox,
    relay_attempted: bool,
    result: &Result<Value, CliError>,
) -> Result<Option<Result<Value, CliError>>, CliError> {
    if !relay_attempted
        || entry.attempts != 0
        || !matches!(entry.envelope.from, Origin::Session(_))
        || entry.envelope.reply_to.is_some()
        || entry.envelope.forwarding.is_some()
        || !matches!(
            result,
            Err(error) if error.code() == "session-incarnation-conflict"
        )
    {
        return Ok(None);
    }
    // A discovery failure must not abort the drain: without a confirmed
    // fresher incarnation the conflict refusal stands as the terminal
    // classification, exactly as before the repair existed.
    let Ok(Some(incarnation)) = rerouted_recipient_incarnation(config, &entry.envelope) else {
        return Ok(None);
    };
    if !persist_rerouted_recipient(context, &entry.envelope.message_id, &incarnation)? {
        return Ok(None);
    }
    entry.envelope.to.session_incarnation = incarnation;
    Ok(Some(relay_post(config, &entry.envelope)))
}

/// Re-resolve the recipient's current incarnation after the destination fenced
/// a stale one. Only the exact session id on the same machine is considered,
/// so session-id fencing stays strict; `None` means federation shows no
/// fresher incarnation and the refusal must stand.
fn rerouted_recipient_incarnation(
    config: &Config,
    envelope: &Envelope<Origin>,
) -> Result<Option<String>, CliError> {
    let discovered = peers_from(config, &envelope.from)?;
    let incarnation = discovered["peers"]
        .as_array()
        .expect("validated peers")
        .iter()
        .filter(|peer| {
            peer["machine"] == envelope.to.machine && peer["session_id"] == envelope.to.session_id
        })
        .find(|peer| peer["messaging_supported"] == true)
        .and_then(|peer| peer["session_incarnation"].as_str())
        .filter(|found| *found != envelope.to.session_incarnation);
    Ok(incarnation.map(str::to_string))
}

/// Persist a re-resolved destination before its retry POST, so every crash
/// window replays the envelope that was last posted and the fenced incarnation
/// is never posted again. Returns whether the queued entry still exists.
fn persist_rerouted_recipient(
    context: &CliContext,
    message_id: &str,
    incarnation: &str,
) -> Result<bool, CliError> {
    let mut locked = lock_journal(context)?;
    let Some(item) = locked
        .registry
        .remote_outbox
        .iter_mut()
        .find(|item| item.envelope.message_id == message_id && item.state == "queued")
    else {
        return Ok(false);
    };
    item.envelope.to.session_incarnation = incarnation.to_string();
    locked.save()?;
    Ok(true)
}

//! What a retitle v3 commit finds once it holds the session lock.
//!
//! A manual request and the startup recovery pass can evaluate the same
//! operation. The later one replays the recorded result; it never commits
//! again and never reports its own operation as a conflict.

use super::*;

/// Returns this operation's recorded response, success or failure, when it
/// already ended in the session incarnation the caller observed.
pub(super) fn recorded_response(
    record: &SessionRecord,
    memory: &SemanticMemory,
    operation_hash: &str,
    observed_incarnation: Option<&str>,
) -> Option<RetitleV3Response> {
    let current = incarnation(record);
    let receipt = memory.receipts.iter().find(|receipt| {
        receipt.operation_hash == operation_hash
            && is_terminal_receipt(receipt)
            && receipt.result_incarnation == current
    })?;
    (current.as_deref() == observed_incarnation)
        .then(|| response_from_receipt(record, memory, receipt))
}

/// Returns the recorded response when this operation already ended, `None` when
/// the commit may proceed, and a conflict when anything else changed the state
/// this inference was read from. An initial automatic title tolerates memory
/// progress on its objective.
pub(super) fn check(
    record: &SessionRecord,
    memory: &SemanticMemory,
    inference: &InferenceContext,
    initial_automatic: bool,
    stage: &str,
) -> Result<Option<RetitleV3Response>, CliError> {
    let observed = inference.incarnation.as_deref();
    let recorded = recorded_response(record, memory, &inference.operation_hash, observed);
    if recorded.is_some() {
        return Ok(recorded);
    }
    let memory_unchanged = memory.revision == inference.memory_revision
        && memory.cursor == inference.cursor
        && memory.last_turn_id == inference.last_turn_id
        && memory.last_delta_hash == inference.last_delta_hash;
    let unchanged = (initial_automatic || memory_unchanged)
        && record.title_revision == inference.title_revision
        && incarnation(record) == inference.incarnation
        && memory.receipts.iter().any(|receipt| {
            receipt.operation_hash == inference.operation_hash
                && receipt.state == "ready"
                && receipt.attempt_generation == inference.attempt_generation
                && receipt
                    .execution_claim
                    .as_ref()
                    .map(|claim| claim.token_hash.as_str())
                    == inference.execution_claim_hash.as_deref()
        });
    if unchanged {
        return Ok(None);
    }
    Err(v3_error(
        "retitle-v3-state-conflict",
        &format!("session state changed before retitle v3 {stage} commit"),
    ))
}

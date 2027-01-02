//! Preserve the identity of an acknowledged handoff write if read-back fails.
use crate::error::ForgeError;
use crate::ops::review_state::{ReviewStatePayload, ReviewStateRecord};

pub(super) fn verification_error(
    record: &ReviewStateRecord,
    assignment: Option<&str>,
    acknowledged: bool,
    cause: ForgeError,
) -> ForgeError {
    if !acknowledged {
        return cause;
    }
    let (handoff_digest, status) = match record.payload {
        ReviewStatePayload::ReviewHandoff { .. } => (
            Some(record.record_digest.as_str()),
            "the review handoff was persisted",
        ),
        ReviewStatePayload::ReviewCoordinatorTransfer { .. } => (
            assignment,
            "the provider acknowledged the coordinator transfer",
        ),
        _ => return cause,
    };
    ForgeError::validation_with_details(
        "cli.forge-cli.pr.review-handoff.v1",
        "review_handoff_persisted_verification_failed",
        format!(
            "{status} at resulting tip {}. Post-write verification failed ({}). Inspect the handoff before retrying",
            record.record_digest,
            cause.kind(),
        ),
        serde_json::json!({
            "persisted": true,
            "state_tip_digest": record.record_digest,
            "handoff_digest": handoff_digest,
            "retryable": false,
            "next_action": "inspect_review_handoff",
            "cause": { "code": cause.kind() },
        }),
    )
}

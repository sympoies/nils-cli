//! Preserve the identity of an acknowledged handoff write if read-back fails.
use crate::error::ForgeError;
use crate::ops::review_state::{ReviewStatePayload, ReviewStateRecord};

pub(super) fn verification_error(
    record: &ReviewStateRecord,
    acknowledged: bool,
    cause: ForgeError,
) -> ForgeError {
    if !matches!(record.payload, ReviewStatePayload::ReviewHandoff { .. }) {
        return cause;
    }
    if !acknowledged {
        // Preserve typed provider refusals. Only an ambiguous transport failure
        // needs a redacted candidate and an explicit readback instruction.
        if !matches!(cause, ForgeError::BackendError { .. }) {
            return cause;
        }
        return ForgeError::unavailable_with_details(
            "cli.forge-cli.pr.review-handoff.v1",
            "review_handoff_unconfirmed",
            "the handoff could not be confirmed. Inspect the ledger before taking further action",
            serde_json::json!({
                "persisted": null,
                "reason": "unconfirmed",
                "candidate_digest": record.record_digest,
                "retryable": false,
                "next_action": "inspect_review_handoff",
            }),
        );
    }
    ForgeError::validation_with_details(
        "cli.forge-cli.pr.review-handoff.v1",
        "review_handoff_persisted_verification_failed",
        format!(
            "the review handoff was persisted at resulting tip {}; post-write verification failed ({}); inspect the handoff before retrying",
            record.record_digest,
            cause.kind(),
        ),
        serde_json::json!({
            "persisted": true,
            "state_tip_digest": record.record_digest,
            "handoff_digest": record.record_digest,
            "retryable": false,
            "next_action": "inspect_review_handoff",
            "cause": { "code": cause.kind() },
        }),
    )
}

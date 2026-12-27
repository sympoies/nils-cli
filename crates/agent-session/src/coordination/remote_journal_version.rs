//! Sticky schema fences for strict retained-journal readers.
use super::*;

/// A reader without the stopped-source guard must not deliver a transfer.
const TRANSFER_JOURNAL_VERSION: &str = "agent-session.federation-journal.v8";

/// Every journal schema a current writer can produce; the single reader list.
pub(in crate::coordination) fn supported(version: &str) -> bool {
    matches!(
        version,
        JOURNAL_VERSION
            | EXTENDED_JOURNAL_VERSION
            | AUDIT_JOURNAL_VERSION
            | REFUSAL_JOURNAL_VERSION
            | SUPPRESSION_JOURNAL_VERSION
            | LABEL_JOURNAL_VERSION
            | TRANSFER_JOURNAL_VERSION
    )
}

pub(super) fn select(journal: &Journal) -> &'static str {
    if journal.schema_version == TRANSFER_JOURNAL_VERSION
        || journal
            .remote_outbox
            .iter()
            .any(|entry| entry.envelope.schema_version == transfer::ENVELOPE)
    {
        return TRANSFER_JOURNAL_VERSION;
    }
    let refusal = journal.schema_version == REFUSAL_JOURNAL_VERSION
        || journal
            .remote_outbox
            .iter()
            .any(|entry| entry.refusal_details.is_some())
        || journal
            .retained
            .iter()
            .any(|entry| entry.refusal_details.is_some());
    let audit = journal.schema_version == AUDIT_JOURNAL_VERSION
        || journal.remote_outbox.iter().any(|entry| {
            entry.last_attempt_at_epoch.is_some() || entry.state_changed_at_epoch.is_some()
        })
        || journal.retained.iter().any(|entry| {
            entry.created_at_epoch.is_some()
                || entry.last_attempt_at_epoch.is_some()
                || entry.state_changed_at_epoch.is_some()
        });
    let extended = journal.schema_version == EXTENDED_JOURNAL_VERSION
        || journal
            .remote_outbox
            .iter()
            .any(|entry| entry.envelope.category.is_some() || entry.envelope.forwarding.is_some())
        || journal
            .retained
            .iter()
            .any(|entry| entry.category.is_some() || entry.forwarding.is_some());
    if journal.schema_version == LABEL_JOURNAL_VERSION
        || journal
            .remote_outbox
            .iter()
            .any(|entry| entry.envelope.expect_label.is_some())
    {
        LABEL_JOURNAL_VERSION
    } else if journal.schema_version == SUPPRESSION_JOURNAL_VERSION
        || journal
            .retained
            .iter()
            .any(|entry| entry.notification_suppressed.is_some())
        || journal.remote_outbox.iter().any(|entry| {
            entry
                .receipt
                .as_ref()
                .and_then(|receipt| receipt["notification_suppressed"].as_bool())
                .is_some()
        })
    {
        SUPPRESSION_JOURNAL_VERSION
    } else if refusal {
        REFUSAL_JOURNAL_VERSION
    } else if audit {
        AUDIT_JOURNAL_VERSION
    } else if extended {
        EXTENDED_JOURNAL_VERSION
    } else {
        JOURNAL_VERSION
    }
}

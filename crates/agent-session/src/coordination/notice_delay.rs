//! Content-free diagnostics for a wake that has remained queued.
use super::{Registry, notification};
use serde::Serialize;

const DELAY_BOUND_SECONDS: i64 = 300;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct NoticeDelay {
    state: &'static str,
    reason: String,
    age_seconds: i64,
    next_step: &'static str,
}

pub(super) fn project(
    receipt: &notification::NotificationReceipt,
    since: i64,
    now: i64,
) -> Option<NoticeDelay> {
    let since = if receipt.notified_generation > 0 {
        since.max(receipt.attempted_at_epoch)
    } else {
        since
    };
    let age_seconds = now.saturating_sub(since);
    if receipt.state != "queued" || since <= 0 || age_seconds < DELAY_BOUND_SECONDS {
        return None;
    }
    Some(NoticeDelay {
        state: "delivery-delayed",
        reason: receipt
            .last_reason
            .as_deref()
            .map(notification::safe_reason)
            .unwrap_or_else(|| "unknown".to_owned()),
        age_seconds,
        next_step: "Inspect message audit and the recipient session; read the inbox or restore notice delivery.",
    })
}

pub(super) fn for_session(registry: &Registry, session_id: &str, now: i64) -> Option<NoticeDelay> {
    let incarnation = &registry.brokers.get(session_id)?.incarnation;
    let oldest = registry
        .messages
        .iter()
        .filter(|message| {
            message.recipient_session_id == session_id
                && message.recipient_incarnation == *incarnation
                && message.state == "unread"
                && message.expires_at_epoch > now
        })
        .map(|message| message.created_at_epoch)
        .min()?;
    let receipt = registry
        .notifications
        .values()
        .filter(|receipt| {
            receipt.target_session_id == session_id && receipt.target_incarnation == *incarnation
        })
        .max_by_key(|receipt| (receipt.generation, receipt.updated_at_epoch))?;
    project(receipt, oldest, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn delayed_queue_has_bounded_actionable_diagnostic() {
        let receipt = notification::NotificationReceipt {
            state: "queued".into(),
            last_reason: Some("provider-not-ready".into()),
            ..Default::default()
        };
        assert!(project(&receipt, 100, 399).is_none());
        let result = serde_json::to_value(project(&receipt, 100, 400).unwrap()).unwrap();
        assert_eq!(result["state"], "delivery-delayed");
        assert_eq!(result["reason"], "provider-not-ready");
        assert_eq!(result["age_seconds"], 300);
        assert!(
            result["next_step"]
                .as_str()
                .unwrap()
                .contains("message audit")
        );
        let previously_notified = notification::NotificationReceipt {
            notified_generation: 1,
            attempted_at_epoch: 250,
            ..receipt.clone()
        };
        assert!(project(&previously_notified, 100, 400).is_none());
        let submitted = notification::NotificationReceipt {
            state: "prompt_submitted".into(),
            ..receipt
        };
        assert!(project(&submitted, 100, 400).is_none());
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct CoordinationSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_context_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim_expires_at: Option<String>,
    pub unread_message_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mailbox_quota_warning: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice_delay: Option<NoticeDelay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordination_conflict_severity: Option<String>,
    pub coordination_available: bool,
}

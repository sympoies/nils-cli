//! Mailbox notices use the guarded current-envelope route.
use super::*;

mod attested;
mod mailbox_dispatch;
mod native_notice;
pub(super) use mailbox_dispatch::dispatch_coordination_notification;
pub(crate) use native_notice::begin_mailbox_notice;

/// Settle unresolved attempts from durable evidence. It sends nothing and
/// keeps no state between scans, so a restart changes nothing. Blocking.
pub(crate) fn reconcile(context: &CliContext) {
    use crate::coordination::{self, NotificationOutcome};
    let _ = crate::send::claude_notice::store::reconcile(context);
    let Ok(attempts) = coordination::unresolved_notification_attempts(context) else {
        return;
    };
    for (candidate, attempting) in attempts {
        let _ = match coordination::notification_outcome(context, &candidate, attempting) {
            Some(NotificationOutcome::Observed) => {
                coordination::reconcile_notification_submitted(context, &candidate)
            }
            Some(NotificationOutcome::WithoutWork { reason, detail }) => {
                coordination::reconcile_notification_without_work(
                    context,
                    &candidate,
                    reason,
                    detail.as_deref(),
                )
            }
            Some(NotificationOutcome::Expired) => {
                coordination::expire_notification_attempt(context, &candidate)
            }
            None => continue,
        };
    }
}
#[cfg(test)]
pub(in crate::serve) async fn dispatch_native_notice_for_test(
    state: Arc<ServeState>,
    record: SessionRecord,
    candidate: crate::coordination::NotificationCandidate,
) {
    native_notice::dispatch(state, record, candidate, false).await;
}

use std::collections::BTreeMap;
#[path = "notification_coalescing.rs"]
pub(super) mod coalescing;

#[path = "notification_notice.rs"]
mod notice;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[path = "notification_recovery.rs"]
mod recovery;
pub(crate) use recovery::resolve_drained_generation;

#[path = "notification_observation.rs"]
mod observation;
#[cfg(all(test, target_os = "linux"))]
pub(super) use observation::observe_attempt;
pub(crate) use observation::{NotificationOutcome, notification_outcome};
pub(super) use recovery::resolve_unavailable_attempts;

use super::{Registry, now_epoch};
use crate::{CliContext, CliError};

const NOTIFICATION_VERSION: &str = "agent-session.notification-generation.v1";
const REASON_PENDING: &str = "notification-pending";
const REASON_ATTEMPTING: &str = "notification-attempting";
const REASON_MIGRATED_UNKNOWN: &str = "migrated-attempt-outcome-unknown";
const REASON_INVALID_STATE: &str = "notification-state-invalid";
const MAX_ATTEMPT_HISTORY: usize = 8;
/// serve has no prompt route to the recipient; its policy hook claims the
/// reminder at the runtime's own safe boundary instead.
pub(crate) const REASON_HOOK_DELIVERED: &str = "hook-delivered";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct NotificationReceipt {
    pub schema_version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message_id: String,
    pub target_session_id: String,
    pub target_incarnation: String,
    pub state: String,
    pub generation: u64,
    pub notified_generation: u64,
    pub attempted_generation: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attempted_message_ids: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notified_message_ids: Vec<String>,
    pub queued_at_epoch: i64,
    /// The queue time the attempted generation's prompt carried; zero for an
    /// attempt made before prompts were dated.
    pub attempted_queued_at_epoch: i64,
    pub attempted_at_epoch: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempted_at: Option<String>,
    /// Only the current notice format admits exact positive observation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempted_prompt_format: Option<String>,
    pub updated_at_epoch: i64,
    pub next_attempt_at_epoch: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
    /// The deferral branch or the configuration cause selecting a text wake.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reason_detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attempt_history: Vec<NotificationAttempt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) quota: Option<super::mailbox_quota::State>,
    pub routine_interval_seconds: i64,
    pub routine_last_submitted_at_epoch: i64,
    pub urgent_generation: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempted_prompt: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct NotificationAttempt {
    pub generation: u64,
    pub recorded_at_epoch: i64,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_detail: Option<String>,
}

impl NotificationReceipt {
    fn record_attempt(&mut self, generation: u64, reason: &str, now: i64) {
        self.record_attempt_with_detail(generation, reason, None, now);
    }

    fn record_attempt_with_detail(
        &mut self,
        generation: u64,
        reason: &str,
        reason_detail: Option<String>,
        now: i64,
    ) {
        self.attempt_history.push(NotificationAttempt {
            generation,
            recorded_at_epoch: now,
            reason: safe_reason(reason),
            reason_detail,
        });
        if self.attempt_history.len() > MAX_ATTEMPT_HISTORY {
            let excess = self.attempt_history.len() - MAX_ATTEMPT_HISTORY;
            self.attempt_history.drain(..excess);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NotificationProjection {
    pub state: String,
    pub generation: u64,
    pub notified_generation: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
    pub controller_available: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NotificationCandidate {
    pub prompt: Option<String>,
    pub target_session_id: String,
    pub target_incarnation: String,
    pub generation: u64,
    /// The whole second in which the newest coalesced message was queued.
    /// Every unread message the generation covers was created before the end
    /// of this second.
    pub queued_at_epoch: i64,
    pub attempted_at_epoch: i64,
    pub attempted_at: Option<String>,
}

/// Body-free, provider-neutral wake in the current notice envelope.
/// Generations and queue times remain in the receipt; reconciliation compares
/// these exact bytes only after the matching attempt's timestamp.
pub(crate) fn fixed_prompt(session: &str) -> String {
    prompt_template(session).unwrap_or_default()
}

/// Only current mailbox envelopes identify an injected reminder.
pub(crate) fn is_mailbox_reminder_prompt(prompt: &str) -> bool {
    crate::notice::parse_notice(prompt).is_some_and(|notice| match notice.metadata.kind() {
        "mailbox.alert" => true,
        "mailbox.wake" => {
            let mut lines = notice.body.lines();
            lines.next().is_some()
                && lines.next().is_some_and(|line| line.starts_with("Read: "))
                && lines.next().is_some_and(|line| line.starts_with("Show: "))
        }
        _ => false,
    })
}

/// Whether the exact recipient incarnation has live unread mail or an
/// unannounced, unexpired quota signal. Read-only full mailboxes still need
/// their body-free quota notice.
pub(crate) fn has_pending_content(
    registry: &Registry,
    target_session_id: &str,
    target_incarnation: &str,
    now: i64,
) -> bool {
    super::mailbox_quota::has_pending(registry, target_session_id, target_incarnation, now)
        || registry.messages.iter().any(|message| {
            message.recipient_session_id == target_session_id
                && message.recipient_incarnation == target_incarnation
                && !message.notification_suppressed
                && message.state == "unread"
                && message.expires_at_epoch > now
        })
}

/// Claim the exact recipient incarnation's pending generation for delivery by
/// its policy hook, under the caller's registry lock.
///
/// Only a live unread generation that serve has not started submitting is
/// claimable: `queued`, or the `undeliverable`/`hook-delivered` state serve
/// records for a hook-delivered recipient. The claim records the generation as
/// submitted in one step, so neither serve nor a repeated hook call announces
/// it again; a later send advances the generation.
pub(crate) fn claim_hook_reminder(
    context: &CliContext,
    registry: &mut Registry,
    target_session_id: &str,
    target_incarnation: &str,
    now: i64,
) -> Option<NotificationCandidate> {
    if !crate::notice::writers_enabled() {
        return None;
    }
    normalize_registry(registry, now);
    if super::wake_deferral::is_deferred(
        &registry.wake_deferrals,
        target_session_id,
        target_incarnation,
        now,
    ) || !has_pending_content(registry, target_session_id, target_incarnation, now)
    {
        return None;
    }
    let notice_prompt = notice::encode_counts(
        context,
        registry,
        target_session_id,
        target_incarnation,
        now,
    )?;
    let covered = super::notice_delay::unread_message_ids(
        registry,
        target_session_id,
        target_incarnation,
        now,
    );
    let receipt = registry
        .notifications
        .get_mut(&receipt_key(target_session_id, target_incarnation))?;
    let claimable = receipt.state == "queued"
        || (receipt.state == "undeliverable"
            && receipt.last_reason.as_deref() == Some(REASON_HOOK_DELIVERED));
    if !claimable
        || receipt.generation <= receipt.notified_generation
        || !coalescing::due(receipt, now)
    {
        return None;
    }
    let attempted_at = jiff::Timestamp::from_second(now).ok()?;
    receipt.routine_last_submitted_at_epoch = now;
    receipt.attempted_prompt = Some(notice_prompt);
    receipt.state = "prompt_submitted".to_string();
    receipt.attempted_generation = receipt.generation;
    receipt.notified_generation = receipt.generation;
    receipt.attempted_message_ids = covered.clone();
    receipt.notified_message_ids = covered;
    receipt.attempted_queued_at_epoch = receipt.queued_at_epoch;
    receipt.attempted_at_epoch = now;
    receipt.attempted_at = Some(attempted_at.to_string());
    receipt.attempted_prompt_format = Some(notice::FORMAT.to_string());
    receipt.updated_at_epoch = now;
    receipt.last_reason = Some("prompt-accepted".to_string());
    let generation = receipt.generation;
    receipt.record_attempt(generation, "prompt-accepted", now);
    Some(NotificationCandidate {
        prompt: receipt.attempted_prompt.clone(),
        target_session_id: target_session_id.to_string(),
        target_incarnation: target_incarnation.to_string(),
        generation: receipt.generation,
        queued_at_epoch: receipt.queued_at_epoch,
        attempted_at_epoch: now,
        attempted_at: receipt.attempted_at.clone(),
    })
}

pub(crate) fn prompt_template(session: &str) -> Option<String> {
    notice::encode_summary(&format!("{} message inbox", crate::executable()), session)
}

pub(crate) fn normalize_registry(registry: &mut Registry, now: i64) -> bool {
    if registry.notifications.is_empty() {
        return false;
    }

    let original = std::mem::take(&mut registry.notifications);
    let original_snapshot = serde_json::to_value(&original).ok();
    let mut grouped: BTreeMap<String, (Option<NotificationReceipt>, Vec<NotificationReceipt>)> =
        BTreeMap::new();

    for receipt in original.into_values() {
        if receipt.target_session_id.is_empty() || receipt.target_incarnation.is_empty() {
            continue;
        }
        let key = receipt_key(&receipt.target_session_id, &receipt.target_incarnation);
        let group = grouped.entry(key).or_default();
        if receipt.generation == 0 {
            group.1.push(receipt);
        } else {
            merge_current(&mut group.0, receipt);
        }
    }

    for (key, (current, mut historical)) in grouped {
        let mut receipt = current.unwrap_or_else(|| NotificationReceipt {
            schema_version: NOTIFICATION_VERSION.to_string(),
            target_session_id: historical[0].target_session_id.clone(),
            target_incarnation: historical[0].target_incarnation.clone(),
            ..NotificationReceipt::default()
        });
        normalize_current(&mut receipt, now);
        historical.sort_by(|left, right| {
            let left_generation = compatibility_generation(&left.message_id, &key);
            let right_generation = compatibility_generation(&right.message_id, &key);
            (
                left_generation.is_none(),
                left_generation.unwrap_or_default(),
                left.attempted_at_epoch,
                &left.message_id,
            )
                .cmp(&(
                    right_generation.is_none(),
                    right_generation.unwrap_or_default(),
                    right.attempted_at_epoch,
                    &right.message_id,
                ))
        });
        for historical_receipt in historical {
            let restored_generation =
                compatibility_generation(&historical_receipt.message_id, &key);
            if let Some(restored_generation) = restored_generation {
                if restored_generation < receipt.generation {
                    continue;
                }
                receipt.generation = restored_generation;
            } else {
                receipt.generation = receipt.generation.saturating_add(1);
            }
            // The prompt dates the generation by its newest covered message, so
            // a merged queue time must never precede one.
            receipt.queued_at_epoch = receipt
                .queued_at_epoch
                .max(historical_receipt.attempted_at_epoch);
            receipt.updated_at_epoch = receipt
                .updated_at_epoch
                .max(historical_receipt.attempted_at_epoch);
            match historical_receipt.state.as_str() {
                "notification_attempting" | "attempting" | "attempt_unknown" => {
                    receipt.state = "attempt_unknown".to_string();
                    receipt.attempted_generation = receipt.generation;
                    receipt.attempted_at_epoch = historical_receipt.attempted_at_epoch;
                    receipt.attempted_prompt_format =
                        historical_receipt.attempted_prompt_format.clone();
                    receipt.last_reason = Some(REASON_MIGRATED_UNKNOWN.to_string());
                }
                "prompt_submitted" => {
                    receipt.state = "prompt_submitted".to_string();
                    receipt.attempted_generation = receipt.generation;
                    receipt.notified_generation = receipt.generation;
                    receipt.attempted_at_epoch = historical_receipt.attempted_at_epoch;
                    receipt.attempted_prompt_format =
                        historical_receipt.attempted_prompt_format.clone();
                    receipt.last_reason = Some("prompt-accepted".to_string());
                }
                "queued" => {
                    receipt.state = "queued".to_string();
                    receipt.last_reason = Some(REASON_PENDING.to_string());
                }
                "undeliverable" => {
                    receipt.state = "undeliverable".to_string();
                    receipt.last_reason = Some(
                        historical_receipt
                            .last_reason
                            .as_deref()
                            .map(safe_reason)
                            .unwrap_or_else(|| REASON_INVALID_STATE.to_string()),
                    );
                }
                _ => {
                    receipt.state = "undeliverable".to_string();
                    receipt.last_reason = Some(REASON_INVALID_STATE.to_string());
                }
            }
        }
        receipt.message_id = compatibility_message_id(&key, receipt.generation);
        receipt.schema_version = NOTIFICATION_VERSION.to_string();
        registry.notifications.insert(key, receipt);
    }

    recovery::refresh(registry, now);
    original_snapshot != serde_json::to_value(&registry.notifications).ok()
}

pub(crate) fn schedule(
    registry: &mut Registry,
    target_session_id: &str,
    target_incarnation: &str,
    now: i64,
) -> NotificationProjection {
    normalize_registry(registry, now);
    let key = receipt_key(target_session_id, target_incarnation);
    let receipt = registry
        .notifications
        .entry(key.clone())
        .or_insert_with(|| NotificationReceipt {
            schema_version: NOTIFICATION_VERSION.to_string(),
            target_session_id: target_session_id.to_string(),
            target_incarnation: target_incarnation.to_string(),
            ..NotificationReceipt::default()
        });
    receipt.generation = receipt.generation.saturating_add(1);
    receipt.message_id = compatibility_message_id(&key, receipt.generation);
    receipt.queued_at_epoch = now;
    receipt.updated_at_epoch = now;
    recovery::resume_new_generation(receipt, now);
    if !matches!(receipt.state.as_str(), "attempting" | "attempt_unknown") {
        receipt.state = "queued".to_string();
        receipt.last_reason = Some(REASON_PENDING.to_string());
    }
    projection(receipt, false)
}

pub(crate) fn projection_for(
    registry: &mut Registry,
    target_session_id: &str,
    target_incarnation: &str,
    controller_available: bool,
) -> Option<NotificationProjection> {
    normalize_registry(registry, now_epoch());
    registry
        .notifications
        .get(&receipt_key(target_session_id, target_incarnation))
        .map(|receipt| projection(receipt, controller_available))
}

pub(super) fn submission_fences_session(
    registry: &Registry,
    target_session_id: &str,
    target_incarnation: &str,
) -> bool {
    registry
        .notifications
        .get(&receipt_key(target_session_id, target_incarnation))
        .is_some_and(|receipt| {
            receipt.state == "attempting"
                && receipt.attempted_generation > receipt.notified_generation
        })
}

pub(crate) fn pending_candidates(registry: &mut Registry, now: i64) -> Vec<NotificationCandidate> {
    normalize_registry(registry, now);
    let deferrals = &registry.wake_deferrals;
    registry
        .notifications
        .values()
        .filter(|receipt| {
            receipt.state == "queued"
                && !super::wake_deferral::is_deferred(
                    deferrals,
                    &receipt.target_session_id,
                    &receipt.target_incarnation,
                    now,
                )
                && receipt.last_reason.as_deref() != Some("mailbox-drained")
                && receipt.generation > receipt.notified_generation
                && receipt.next_attempt_at_epoch <= now
                && coalescing::due(receipt, now)
        })
        .map(|receipt| NotificationCandidate {
            prompt: receipt.prompt.clone(),
            target_session_id: receipt.target_session_id.clone(),
            target_incarnation: receipt.target_incarnation.clone(),
            generation: receipt.generation,
            queued_at_epoch: receipt.queued_at_epoch,
            attempted_at_epoch: receipt.attempted_at_epoch,
            attempted_at: receipt.attempted_at.clone(),
        })
        .collect()
}

/// Pending generations whose recipient still has live unread mail. A
/// generation the recipient already drained is resolved through the existing
/// reason; a later send advances the generation and makes it deliverable again.
pub(crate) fn deliverable_candidates(
    registry: &mut Registry,
    now: i64,
) -> Vec<NotificationCandidate> {
    normalize_registry(registry, now);
    recovery::resolve_drained_generations(registry, now);
    let mut candidates = pending_candidates(registry, now);
    candidates.retain(|candidate| {
        has_pending_content(
            registry,
            &candidate.target_session_id,
            &candidate.target_incarnation,
            now,
        )
    });
    candidates
}

fn unresolved_receipts(registry: &Registry) -> impl Iterator<Item = &NotificationReceipt> {
    registry.notifications.values().filter(|receipt| {
        matches!(receipt.state.as_str(), "attempting" | "attempt_unknown")
            && receipt.last_reason.as_deref() != Some("mailbox-drained")
            && receipt.attempted_generation > receipt.notified_generation
            && !ended_without_work(receipt)
    })
}

/// The bridge proved that the attempt ended without provider work. This is
/// final: a later scan or a stale timeout has nothing to add.
fn ended_without_work(receipt: &NotificationReceipt) -> bool {
    receipt.state == "attempt_unknown"
        && matches!(
            receipt.last_reason.as_deref(),
            Some("agy-no-provider-work" | crate::agy::QUOTA_EXHAUSTED)
        )
}

fn attempted_candidate(receipt: &NotificationReceipt) -> NotificationCandidate {
    NotificationCandidate {
        prompt: receipt.attempted_prompt.clone(),
        target_session_id: receipt.target_session_id.clone(),
        target_incarnation: receipt.target_incarnation.clone(),
        generation: receipt.attempted_generation,
        queued_at_epoch: receipt.attempted_queued_at_epoch,
        attempted_at_epoch: receipt.attempted_at_epoch,
        attempted_at: receipt.attempted_at.clone(),
    }
}

#[cfg(test)]
fn unresolved_candidates(registry: &mut Registry, now: i64) -> Vec<NotificationCandidate> {
    normalize_registry(registry, now);
    unresolved_receipts(registry)
        .map(attempted_candidate)
        .collect()
}

/// Discovery polls every second from serve. Parsing a large registry and
/// probing recipient runtimes under the exclusive lock is the dominant lock hold
/// on a busy host, so compute from an atomic snapshot and return the result when
/// nothing needs to be written. A change, or an unreadable snapshot, takes the
/// locked read-modify-write path instead.
fn discover_unlocked<T>(
    context: &CliContext,
    discover: impl FnOnce(&mut Registry) -> (bool, T),
) -> Option<T> {
    let mut snapshot = super::read_registry_snapshot(context).ok()?;
    super::wake_deferral::overlay(&super::coordination_root(context).ok()?, &mut snapshot);
    let (changed, found) = discover(&mut snapshot);
    (!changed).then_some(found)
}

fn pending_discovery(registry: &mut Registry, now: i64) -> (bool, Vec<NotificationCandidate>) {
    let changed =
        normalize_registry(registry, now) | recovery::resolve_drained_generations(registry, now);
    (changed, deliverable_candidates(registry, now))
}

fn unresolved_discovery(
    context: &CliContext,
    registry: &mut Registry,
    now: i64,
) -> (bool, Vec<(NotificationCandidate, bool)>) {
    let changed = normalize_registry(registry, now)
        | resolve_unavailable_attempts(context, registry, now)
        | recovery::resolve_drained_generations(registry, now);
    let attempts = unresolved_receipts(registry)
        .map(|receipt| (attempted_candidate(receipt), receipt.state == "attempting"))
        .collect();
    (changed, attempts)
}

pub(crate) fn pending(context: &CliContext) -> Result<Vec<NotificationCandidate>, CliError> {
    let now = now_epoch();
    if let Some(candidates) =
        discover_unlocked(context, |registry| pending_discovery(registry, now))
    {
        return Ok(candidates);
    }
    // Discovery needs only notification normalization, not claim and lease
    // maintenance (sympoies/nils-cli#1860).
    let mut locked = super::lock_registry_observational(context)?;
    let (changed, candidates) = pending_discovery(&mut locked.registry, now);
    if changed {
        locked.save()?;
    }
    Ok(candidates)
}

pub(crate) fn unresolved_attempts(
    context: &CliContext,
) -> Result<Vec<(NotificationCandidate, bool)>, CliError> {
    let now = now_epoch();
    if let Some(attempts) = discover_unlocked(context, |registry| {
        unresolved_discovery(context, registry, now)
    }) {
        return Ok(attempts);
    }
    let mut locked = super::lock_registry_observational(context)?;
    let (changed, attempts) = unresolved_discovery(context, &mut locked.registry, now);
    if changed {
        locked.save()?;
    }
    Ok(attempts)
}

#[cfg(test)]
pub(crate) fn unresolved(context: &CliContext) -> Result<Vec<NotificationCandidate>, CliError> {
    Ok(unresolved_attempts(context)?
        .into_iter()
        .map(|(candidate, _)| candidate)
        .collect())
}

#[cfg(test)]
pub(crate) fn begin_attempt(
    context: &CliContext,
    candidate: &NotificationCandidate,
) -> Result<bool, CliError> {
    let mut locked = super::lock_registry(context)?;
    let attempted_at = jiff::Timestamp::now();
    let Some(_) = transition_attempt_at(
        &mut locked.registry,
        candidate,
        attempted_at.as_second(),
        attempted_at,
    ) else {
        return Ok(false);
    };
    locked.save()?;
    Ok(true)
}

#[cfg(test)]
fn transition_attempt(
    registry: &mut Registry,
    candidate: &NotificationCandidate,
    now: i64,
) -> Option<NotificationCandidate> {
    let attempted_at = jiff::Timestamp::from_second(now).ok()?;
    transition_attempt_at(registry, candidate, now, attempted_at)
}

pub(super) fn transition_attempt_at(
    registry: &mut Registry,
    candidate: &NotificationCandidate,
    now: i64,
    attempted_at: jiff::Timestamp,
) -> Option<NotificationCandidate> {
    normalize_registry(registry, now);
    let covered = super::notice_delay::unread_message_ids(
        registry,
        &candidate.target_session_id,
        &candidate.target_incarnation,
        now,
    );
    let receipt = registry.notifications.get_mut(&receipt_key(
        &candidate.target_session_id,
        &candidate.target_incarnation,
    ))?;
    if receipt.state != "queued"
        || receipt.generation != candidate.generation
        || receipt.generation <= receipt.notified_generation
        || receipt.next_attempt_at_epoch > now
        || !coalescing::due(receipt, now)
    {
        return None;
    }
    receipt.attempted_prompt = Some(
        candidate
            .prompt
            .clone()
            .unwrap_or_else(|| fixed_prompt(&candidate.target_session_id)),
    );
    receipt.state = "attempting".to_string();
    receipt.attempted_generation = receipt.generation;
    receipt.attempted_message_ids = covered;
    receipt.attempted_queued_at_epoch = receipt.queued_at_epoch;
    receipt.attempted_at_epoch = now;
    receipt.attempted_at = Some(attempted_at.to_string());
    receipt.attempted_prompt_format =
        Some(if candidate.is_text_wake() || candidate.is_agy_wake() {
            "mailbox-text-wake.v1".to_string()
        } else {
            notice::FORMAT.to_string()
        });
    receipt.updated_at_epoch = now;
    receipt.last_reason = Some(REASON_ATTEMPTING.to_string());
    receipt.last_reason_detail = None;
    Some(NotificationCandidate {
        prompt: receipt.attempted_prompt.clone(),
        target_session_id: candidate.target_session_id.clone(),
        target_incarnation: candidate.target_incarnation.clone(),
        generation: receipt.attempted_generation,
        queued_at_epoch: receipt.attempted_queued_at_epoch,
        attempted_at_epoch: receipt.attempted_at_epoch,
        attempted_at: receipt.attempted_at.clone(),
    })
}

fn transition_submitted(
    registry: &mut Registry,
    candidate: &NotificationCandidate,
    now: i64,
) -> bool {
    let Some(receipt) = matching_attempt_mut(registry, candidate) else {
        return false;
    };
    receipt.routine_last_submitted_at_epoch = now;
    receipt.notified_generation = receipt.notified_generation.max(candidate.generation);
    receipt.notified_message_ids = receipt.attempted_message_ids.clone();
    receipt.state = if receipt.generation > candidate.generation {
        "queued".to_string()
    } else {
        "prompt_submitted".to_string()
    };
    receipt.updated_at_epoch = now;
    receipt.last_reason = Some(
        if receipt.state == "queued" {
            REASON_PENDING
        } else {
            "prompt-accepted"
        }
        .to_string(),
    );
    receipt.record_attempt(candidate.generation, "prompt-accepted", now);
    true
}

fn transition_known_failure(
    registry: &mut Registry,
    candidate: &NotificationCandidate,
    reason: &str,
    detail: Option<&str>,
    retry_at_epoch: i64,
    now: i64,
) -> bool {
    let Some(receipt) = matching_attempt_mut(registry, candidate) else {
        return false;
    };
    if receipt.state != "attempting" {
        return false;
    }
    receipt.state = "queued".to_string();
    receipt.next_attempt_at_epoch = retry_at_epoch.max(now);
    receipt.updated_at_epoch = now;
    receipt.last_reason = Some(safe_reason(reason));
    let detail = detail.and_then(|value| safe_reason_detail(reason, value));
    receipt.last_reason_detail = detail.clone();
    receipt.record_attempt_with_detail(candidate.generation, reason, detail, now);
    true
}

fn transition_unknown(
    registry: &mut Registry,
    candidate: &NotificationCandidate,
    reason: &str,
    now: i64,
) -> bool {
    let Some(receipt) = matching_attempt_mut(registry, candidate) else {
        return false;
    };
    if ended_without_work(receipt) {
        return false;
    }
    record_unknown(receipt, reason, now);
    true
}

fn record_unknown(receipt: &mut NotificationReceipt, reason: &str, now: i64) {
    receipt.state = "attempt_unknown".to_string();
    receipt.updated_at_epoch = now;
    receipt.last_reason = Some(safe_reason(reason));
    receipt.record_attempt(receipt.attempted_generation, reason, now);
}

fn transition_undeliverable(
    registry: &mut Registry,
    target_session_id: &str,
    target_incarnation: &str,
    reason: &str,
    now: i64,
) -> bool {
    normalize_registry(registry, now);
    let Some(receipt) = registry
        .notifications
        .get_mut(&receipt_key(target_session_id, target_incarnation))
    else {
        return false;
    };
    receipt.state = "undeliverable".to_string();
    receipt.updated_at_epoch = now;
    receipt.last_reason = Some(safe_reason(reason));
    let generation = receipt.generation;
    receipt.record_attempt(generation, reason, now);
    true
}

fn matching_attempt_mut<'a>(
    registry: &'a mut Registry,
    candidate: &NotificationCandidate,
) -> Option<&'a mut NotificationReceipt> {
    let receipt = registry.notifications.get_mut(&receipt_key(
        &candidate.target_session_id,
        &candidate.target_incarnation,
    ))?;
    (matches!(receipt.state.as_str(), "attempting" | "attempt_unknown")
        && receipt.attempted_generation == candidate.generation)
        .then_some(receipt)
}

pub(crate) fn mark_submitted(
    context: &CliContext,
    candidate: &NotificationCandidate,
) -> Result<bool, CliError> {
    update_attempt(context, |registry, now| {
        transition_submitted(registry, candidate, now)
    })
}

pub(crate) fn mark_known_failure(
    context: &CliContext,
    candidate: &NotificationCandidate,
    reason: &str,
    detail: Option<&str>,
    retry_after_seconds: i64,
) -> Result<bool, CliError> {
    update_attempt(context, |registry, now| {
        transition_known_failure(
            registry,
            candidate,
            reason,
            detail,
            now.saturating_add(retry_after_seconds.max(0)),
            now,
        )
    })
}

pub(crate) fn mark_unknown(
    context: &CliContext,
    candidate: &NotificationCandidate,
    reason: &str,
) -> Result<bool, CliError> {
    mark_unknown_with_detail(context, candidate, reason, None)
}

pub(crate) fn mark_unknown_with_detail(
    context: &CliContext,
    candidate: &NotificationCandidate,
    reason: &str,
    detail: Option<&str>,
) -> Result<bool, CliError> {
    update_attempt(context, |registry, now| {
        transition_unknown_with_detail(registry, candidate, reason, detail, now)
    })
}

fn transition_unknown_with_detail(
    registry: &mut Registry,
    candidate: &NotificationCandidate,
    reason: &str,
    detail: Option<&str>,
    now: i64,
) -> bool {
    let detail = detail.and_then(|detail| safe_reason_detail(reason, detail));
    let marked = transition_unknown(registry, candidate, reason, now);
    if marked
        && detail.is_some()
        && let Some(receipt) = matching_attempt_mut(registry, candidate)
    {
        if let Some(attempt) = receipt.attempt_history.last_mut() {
            attempt.reason_detail = detail.clone();
        }
        receipt.last_reason_detail = detail;
    }
    marked
}

pub(crate) fn mark_undeliverable(
    context: &CliContext,
    candidate: &NotificationCandidate,
    reason: &str,
) -> Result<bool, CliError> {
    update_attempt(context, |registry, now| {
        normalize_registry(registry, now);
        let Some(receipt) = registry.notifications.get(&receipt_key(
            &candidate.target_session_id,
            &candidate.target_incarnation,
        )) else {
            return false;
        };
        if receipt.generation != candidate.generation || receipt.state != "queued" {
            return false;
        }
        transition_undeliverable(
            registry,
            &candidate.target_session_id,
            &candidate.target_incarnation,
            reason,
            now,
        )
    })
}

pub(crate) fn defer(
    context: &CliContext,
    candidate: &NotificationCandidate,
    reason: &str,
    retry_after_seconds: i64,
) -> Result<bool, CliError> {
    defer_with_detail(context, candidate, reason, None, retry_after_seconds)
}

pub(crate) fn defer_with_detail(
    context: &CliContext,
    candidate: &NotificationCandidate,
    reason: &str,
    detail: Option<&str>,
    retry_after_seconds: i64,
) -> Result<bool, CliError> {
    update_attempt(context, |registry, now| {
        normalize_registry(registry, now);
        let Some(receipt) = registry.notifications.get_mut(&receipt_key(
            &candidate.target_session_id,
            &candidate.target_incarnation,
        )) else {
            return false;
        };
        if receipt.generation != candidate.generation || receipt.state != "queued" {
            return false;
        }
        let detail = detail.and_then(|detail| safe_reason_detail(reason, detail));
        if !crate::notice::writers_enabled()
            && reason == "provider-not-ready"
            && receipt.last_reason.as_deref() == Some(reason)
            && receipt.last_reason_detail == detail
        {
            return false;
        }
        receipt.updated_at_epoch = now;
        receipt.next_attempt_at_epoch = now.saturating_add(retry_after_seconds.max(0));
        receipt.last_reason = Some(safe_reason(reason));
        receipt.last_reason_detail = detail.clone();
        receipt.record_attempt_with_detail(candidate.generation, reason, detail, now);
        true
    })
}

/// Pre-claim refusals for an unobservable composer that a record without a
/// provider binding may accumulate before its wake settles as undeliverable.
const UNOBSERVABLE_COMPOSER_BOUND: usize = 5;

/// Defers a wake whose composer could not be observed, for a record without a
/// provider binding. Its composer may never become observable, so the
/// `UNOBSERVABLE_COMPOSER_BOUND`th consecutive refusal of the generation
/// settles it as `undeliverable` instead of retrying until the message expires.
pub(crate) fn defer_unbound_unobservable_composer(
    context: &CliContext,
    candidate: &NotificationCandidate,
    retry_after_seconds: i64,
) -> Result<bool, CliError> {
    update_attempt(context, |registry, now| {
        transition_unbound_unobservable_composer(registry, candidate, retry_after_seconds, now)
    })
}

fn transition_unbound_unobservable_composer(
    registry: &mut Registry,
    candidate: &NotificationCandidate,
    retry_after_seconds: i64,
    now: i64,
) -> bool {
    const REASON: &str = "recipient-composer-unobservable";
    normalize_registry(registry, now);
    let Some(receipt) = registry.notifications.get_mut(&receipt_key(
        &candidate.target_session_id,
        &candidate.target_incarnation,
    )) else {
        return false;
    };
    if receipt.generation != candidate.generation || receipt.state != "queued" {
        return false;
    }
    let refusals = 1 + receipt
        .attempt_history
        .iter()
        .rev()
        .take_while(|attempt| {
            attempt.generation == candidate.generation && attempt.reason == REASON
        })
        .count();
    receipt.updated_at_epoch = now;
    receipt.last_reason = Some(REASON.to_string());
    receipt.last_reason_detail = None;
    receipt.record_attempt(candidate.generation, REASON, now);
    if refusals >= UNOBSERVABLE_COMPOSER_BOUND {
        receipt.state = "undeliverable".to_string();
    } else {
        receipt.next_attempt_at_epoch = now.saturating_add(retry_after_seconds.max(0));
    }
    true
}

fn matches_observed_attempt(
    receipt: &NotificationReceipt,
    candidate: &NotificationCandidate,
) -> bool {
    receipt.attempted_generation == candidate.generation
        && receipt.attempted_at == candidate.attempted_at
        && receipt.attempted_at_epoch == candidate.attempted_at_epoch
        && receipt.attempted_queued_at_epoch == candidate.queued_at_epoch
}

pub(crate) fn reconcile_submitted(
    context: &CliContext,
    candidate: &NotificationCandidate,
) -> Result<bool, CliError> {
    update_attempt(context, |registry, now| {
        matching_attempt_mut(registry, candidate)
            .is_some_and(|receipt| matches_observed_attempt(receipt, candidate))
            && transition_submitted(registry, candidate, now)
    })
}

/// Record why the turn of the exact observed attempt ended without work. The
/// claim stays consumed.
pub(crate) fn reconcile_without_work(
    context: &CliContext,
    candidate: &NotificationCandidate,
    reason: &str,
    detail: Option<&str>,
) -> Result<bool, CliError> {
    update_attempt(context, |registry, now| {
        matching_attempt_mut(registry, candidate)
            .is_some_and(|receipt| matches_observed_attempt(receipt, candidate))
            && transition_unknown_with_detail(registry, candidate, reason, detail, now)
    })
}

pub(crate) fn expire_attempt(
    context: &CliContext,
    candidate: &NotificationCandidate,
) -> Result<bool, CliError> {
    update_attempt(context, |registry, now| {
        let Some(receipt) = matching_attempt_mut(registry, candidate) else {
            return false;
        };
        if receipt.state != "attempting" || !matches_observed_attempt(receipt, candidate) {
            return false;
        }
        record_unknown(receipt, "notification-attempt-deadline-exceeded", now);
        true
    })
}

fn update_attempt(
    context: &CliContext,
    update: impl FnOnce(&mut Registry, i64) -> bool,
) -> Result<bool, CliError> {
    let now = now_epoch();
    let mut locked = super::lock_registry(context)?;
    if !update(&mut locked.registry, now) {
        return Ok(false);
    }
    locked.save()?;
    Ok(true)
}

fn projection(receipt: &NotificationReceipt, controller_available: bool) -> NotificationProjection {
    NotificationProjection {
        state: receipt.state.clone(),
        generation: receipt.generation,
        notified_generation: receipt.notified_generation,
        last_reason: receipt.last_reason.as_deref().map(safe_reason),
        controller_available,
    }
}

fn merge_current(current: &mut Option<NotificationReceipt>, candidate: NotificationReceipt) {
    match current {
        Some(existing) if existing.generation > candidate.generation => {}
        Some(existing) if existing.generation == candidate.generation => {
            existing.notified_generation = existing
                .notified_generation
                .max(candidate.notified_generation);
            if state_priority(&candidate.state) > state_priority(&existing.state) {
                *existing = candidate;
            }
        }
        _ => *current = Some(candidate),
    }
}

fn normalize_current(receipt: &mut NotificationReceipt, now: i64) {
    receipt.schema_version = NOTIFICATION_VERSION.to_string();
    receipt.notified_generation = receipt.notified_generation.min(receipt.generation);
    // Discard retired pending text without reading its old syntax. Delivery
    // rebuilds an envelope from current unread metadata. Retain exact attempted
    // bytes as evidence; they never authorize old-format replay.
    if receipt
        .prompt
        .as_deref()
        .is_some_and(|text| !is_mailbox_reminder_prompt(text))
    {
        receipt.prompt = None;
    }
    receipt.attempted_at = receipt
        .attempted_at
        .as_deref()
        .and_then(|value| value.parse::<jiff::Timestamp>().ok())
        .filter(|timestamp| timestamp.as_second() == receipt.attempted_at_epoch)
        .map(|timestamp| timestamp.to_string());
    if !matches!(
        receipt.state.as_str(),
        "queued" | "attempting" | "prompt_submitted" | "attempt_unknown" | "undeliverable"
    ) {
        receipt.state = "undeliverable".to_string();
        receipt.last_reason = Some(REASON_INVALID_STATE.to_string());
    }
    if receipt.state == "attempting"
        && (receipt.attempted_generation == 0 || receipt.attempted_generation > receipt.generation)
    {
        receipt.state = "attempt_unknown".to_string();
        receipt.attempted_generation = receipt.generation;
        receipt.last_reason = Some(REASON_INVALID_STATE.to_string());
    }
    if receipt.updated_at_epoch == 0 {
        receipt.updated_at_epoch = now;
    }
    receipt.last_reason = receipt.last_reason.as_deref().map(safe_reason);
    receipt.attempt_history.retain(|attempt| {
        attempt.generation > 0
            && attempt.generation <= receipt.generation
            && attempt.recorded_at_epoch > 0
            && jiff::Timestamp::from_second(attempt.recorded_at_epoch).is_ok()
    });
    if receipt.attempt_history.len() > MAX_ATTEMPT_HISTORY {
        let excess = receipt.attempt_history.len() - MAX_ATTEMPT_HISTORY;
        receipt.attempt_history.drain(..excess);
    }
    for attempt in &mut receipt.attempt_history {
        attempt.reason = safe_reason(&attempt.reason);
        attempt.reason_detail = attempt
            .reason_detail
            .as_deref()
            .and_then(|detail| safe_reason_detail(&attempt.reason, detail));
    }
}

pub(super) fn safe_reason(reason: &str) -> String {
    match reason {
        "notification-pending"
        | "notification-attempting"
        | "prompt-accepted"
        | "recipient-working"
        | "recipient-attached"
        | "recipient-composer-not-empty"
        | "recipient-composer-unobservable"
        | "submission-not-confirmed"
        | "notification-residual-changed"
        | "notification-residual-unobservable-or-changed"
        | "recipient-coordination-not-quiescent"
        | "provider-not-ready"
        | "controller-unavailable"
        | "rate-limited"
        | "recipient-incarnation-replaced"
        | "provider-unsupported"
        | "coordination-disabled"
        | "recipient-unmanaged"
        | "agy-no-provider-work"
        | crate::agy::QUOTA_EXHAUSTED
        | "submission-outcome-unknown"
        | "notification-attempt-deadline-exceeded"
        | "recipient-runtime-unavailable"
        | "provider-observation-unavailable"
        | "migrated-attempt-outcome-unknown"
        | "notification-state-invalid"
        | "mailbox-drained"
        | REASON_HOOK_DELIVERED => reason.to_string(),
        _ => REASON_INVALID_STATE.to_string(),
    }
}

/// Stable refusal codes a structured prompt submission can report. A code
/// outside this list is never stored: the detail collapses to the bare branch.
const KNOWN_REFUSAL_CODES: &[&str] = &[
    "auth-quarantined",
    "codex-account-binding-invalid",
    "codex-account-binding-missing",
    "codex-account-binding-superseded",
    "codex-account-next-pending",
    "codex-account-not-bound",
    "codex-account-unsupported",
    "coordination-notification-superseded",
    "serve-task-failed",
    "session-incarnation-conflict",
    "structured-prompt-outcome-unknown",
];

/// Details a deferral may record for its reason. They name the branch or
/// condition that deferred and carry no message or runtime content.
pub(crate) fn safe_reason_detail(reason: &str, detail: &str) -> Option<String> {
    if matches!(
        detail,
        "notice-writers-disabled"
            | "notice-provider-unsupported"
            | "notice-receiver-not-attached"
            | "notice-runtime-unavailable"
    ) {
        return Some(detail.to_owned());
    }
    match reason {
        "provider-not-ready" => provider_not_ready_detail(detail),
        // When the quota resets.
        crate::agy::QUOTA_EXHAUSTED => detail
            .parse::<jiff::Timestamp>()
            .ok()
            .map(|at| at.to_string()),
        "recipient-composer-unobservable" if detail == "region-not-single-row" => {
            Some(detail.to_string())
        }
        "recipient-coordination-not-quiescent" => matches!(
            detail,
            "active-claim"
                | "active-operation"
                | "uncertain-operation"
                | "broker-not-authoritative"
                | "auth-quarantined"
                | "restart-fenced"
                | "wake-deferred"
                | "clear-fenced"
                | "resume-fenced"
        )
        .then(|| detail.to_string()),
        _ => None,
    }
}

/// A refused structured prompt may append one code from `KNOWN_REFUSAL_CODES`
/// as `prompt-submission-refused:<code>`; any other suffix is dropped.
fn provider_not_ready_detail(detail: &str) -> Option<String> {
    let (branch, code) = detail
        .split_once(':')
        .map_or((detail, None), |(branch, code)| (branch, Some(code)));
    match (branch, code) {
        (
            "notice-writers-disabled"
            | "notice-runtime-unavailable"
            | "notice-module-binding-mismatch"
            | "notice-baseline-missing"
            | "notice-baseline-unprovable"
            | "notice-idle-unsettled"
            | "notice-recipient-attached"
            | "notice-attachment-unobservable"
            | "notice-coordination-unobservable"
            | "agy-bridge-unavailable"
            | "agy-login-expired"
            | "agy-worker-unsettled"
            | "mailbox-notice-not-ready"
            | "send-identity-mismatch"
            | "send-identity-unobservable"
            | "send-composer-not-empty"
            | "send-composer-unobservable"
            | "send-session-not-idle"
            | "send-idle-unobservable"
            | "send-provider-event-pending"
            | "send-completion-evidence-missing"
            | crate::send_guard::COMPLETION_EVIDENCE_STALLED
            | "send-guard-observation-timeout"
            | "notice-not-prepared"
            | "prompt-control-unavailable"
            | "notice-attempt-not-admitted"
            | "authorization-timeout"
            | "prompt-submission-refused",
            None,
        ) => Some(branch.to_string()),
        ("prompt-submission-refused", Some(code)) => Some(if KNOWN_REFUSAL_CODES.contains(&code) {
            detail.to_string()
        } else {
            branch.to_string()
        }),
        ("send-idle-unobservable", Some(reason)) => serde_json::from_value::<
            crate::codex_app_server::guarded::IdleReason,
        >(serde_json::json!(reason))
        .ok()
        .map(|reason| reason.notification_detail()),
        _ => None,
    }
}

/// Deferral details follow their last reason; a text wake's configuration cause
/// also remains visible after submission or an unknown outcome.
pub(crate) fn reason_detail(receipt: &NotificationReceipt) -> Option<String> {
    let reason = receipt.last_reason.as_deref()?;
    receipt
        .last_reason_detail
        .as_deref()
        .and_then(|detail| safe_reason_detail(reason, detail))
}

fn state_priority(state: &str) -> u8 {
    match state {
        "attempt_unknown" => 5,
        "attempting" => 4,
        "queued" => 3,
        "undeliverable" => 2,
        "prompt_submitted" => 1,
        _ => 0,
    }
}

fn receipt_key(target_session_id: &str, target_incarnation: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(target_session_id.as_bytes());
    hasher.update([0]);
    hasher.update(target_incarnation.as_bytes());
    format!("recipient-{}", hex_bytes(&hasher.finalize()))
}

fn compatibility_message_id(key: &str, generation: u64) -> String {
    format!("{key}-generation-{generation}")
}

fn compatibility_generation(message_id: &str, key: &str) -> Option<u64> {
    message_id
        .strip_prefix(key)?
        .strip_prefix("-generation-")?
        .parse::<u64>()
        .ok()
        .filter(|generation| *generation > 0)
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut value = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(value, "{byte:02x}");
    }
    value
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::super::mailbox::StoredMessage;
    use super::*;

    fn unread_message(
        recipient: &str,
        incarnation: &str,
        state: &str,
        expires_at: i64,
    ) -> StoredMessage {
        StoredMessage {
            schema_version: String::new(),
            message_id: format!("message-{state}-{expires_at}"),
            sender_session_id: "sender".to_string(),
            sender_incarnation: "sender-incarnation".to_string(),
            recipient_session_id: recipient.to_string(),
            recipient_incarnation: incarnation.to_string(),
            state: state.to_string(),
            revision: 1,
            reply_to: None,
            reply_by_epoch: None,
            reply_sent_at_epoch: None,
            reply_depth: 0,
            created_at: String::new(),
            created_at_epoch: 100,
            created_at_epoch_millis: 100_000,
            published_at_epoch_millis: None,
            expires_at: String::new(),
            expires_at_epoch: expires_at,
            terminal_at_epoch: None,
            remote_created_at_epoch: None,
            forwarded_from_incarnation: None,
            forwarded_at_epoch: None,
            category: None,
            notification_suppressed: false,
            forwarding: None,
            resume_carry: None,
            transfer: None,
            body_bytes: 0,
            body: String::new(),
        }
    }

    mod coverage {
        use super::*;
        include!("notification_coverage_tests.rs");
    }

    #[test]
    fn every_reminder_prompt_is_recognized_by_its_prefix() {
        assert!(is_mailbox_reminder_prompt(&fixed_prompt("target")));
        assert!(!is_mailbox_reminder_prompt(
            "Check the coordination mailbox"
        ));
    }

    #[test]
    fn notification_prompt_is_fixed_envelope_and_contains_no_mail_body() {
        let prompt = fixed_prompt("target");
        assert!(prompt.contains("message inbox --session target --format json"));
        assert!(
            prompt.contains("message show --session target --message MESSAGE_ID --format json")
        );
        assert!(!prompt.contains("--capability-file"));
    }

    #[test]
    fn drained_mailbox_generation_is_not_deliverable() {
        let mut registry = Registry::default();
        registry
            .messages
            .push(unread_message("target", "incarnation", "unread", 500));
        schedule(&mut registry, "target", "incarnation", 100);
        assert_eq!(deliverable_candidates(&mut registry, 101).len(), 1);

        // The recipient read its mail mid-turn before the reminder went out.
        registry.messages[0].state = "acknowledged".to_string();
        assert!(deliverable_candidates(&mut registry, 101).is_empty());
        assert_eq!(
            pending_candidates(&mut registry, 101).len(),
            0,
            "the resolved receipt remains inspectable without pending delivery"
        );

        // Expired unread mail, and unread mail for another incarnation, do not
        // keep a reminder alive either.
        registry.messages[0].state = "unread".to_string();
        assert!(deliverable_candidates(&mut registry, 500).is_empty());
        registry.messages[0].recipient_incarnation = "replaced".to_string();
        assert!(deliverable_candidates(&mut registry, 101).is_empty());

        // New mail advances the generation and is announced again.
        registry
            .messages
            .push(unread_message("target", "incarnation", "unread", 900));
        let scheduled = schedule(&mut registry, "target", "incarnation", 200);
        let candidates = deliverable_candidates(&mut registry, 201);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].generation, scheduled.generation);
        assert_eq!(candidates[0].queued_at_epoch, 200);
    }

    #[test]
    fn attempt_carries_the_queue_time_its_prompt_was_dated_with() {
        let mut registry = Registry::default();
        let scheduled = schedule(&mut registry, "target", "incarnation", 100);
        let queued = pending_candidates(&mut registry, 101)
            .pop()
            .expect("queued");
        let candidate = transition_attempt(&mut registry, &queued, 101).expect("attempt");
        assert_eq!(candidate.queued_at_epoch, 100);
        assert!(transition_unknown(
            &mut registry,
            &candidate,
            "submission-outcome-unknown",
            102
        ));

        assert_eq!(candidate.generation, scheduled.generation);
        // New mail owns a fresh generation without rewriting the attempted
        // prompt's timestamp or accepting its unknown older outcome.
        let latest = schedule(&mut registry, "target", "incarnation", 150);
        let receipt = registry.notifications.values().next().unwrap();
        assert_eq!(receipt.attempted_queued_at_epoch, 100);
        assert!(unresolved_candidates(&mut registry, 151).is_empty());
        let pending = pending_candidates(&mut registry, 151);
        assert_eq!(pending[0].generation, latest.generation);
        assert_eq!(pending[0].queued_at_epoch, 150);
    }

    #[test]
    fn mailbox_notification_fixture_matches_prompt_states_and_safe_projection() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/coordination/mailbox-notification-v1.json"
        ))
        .expect("notification fixture");
        crate::command_identity::with_name("agent-session", || {
            assert!(
                prompt_template("target")
                    .unwrap()
                    .contains("--session target")
            );
        });
        assert_eq!(
            fixture["states"],
            json!([
                "queued",
                "attempting",
                "prompt_submitted",
                "attempt_unknown",
                "undeliverable"
            ])
        );
        assert_eq!(
            fixture["projection"],
            serde_json::to_value(NotificationProjection {
                state: "queued".to_string(),
                generation: 2,
                notified_generation: 1,
                last_reason: Some(REASON_PENDING.to_string()),
                controller_available: false,
            })
            .expect("projection")
        );
    }

    #[test]
    fn notification_generation_coalesces_by_recipient_incarnation() {
        let mut registry = Registry::default();
        let first = schedule(&mut registry, "target", "incarnation", 100);
        let second = schedule(&mut registry, "target", "incarnation", 101);

        assert_eq!(first.generation, 1);
        assert_eq!(second.generation, 2);
        assert_eq!(registry.notifications.len(), 1);
        assert_eq!(
            pending_candidates(&mut registry, 101),
            vec![NotificationCandidate {
                prompt: None,
                target_session_id: "target".to_string(),
                target_incarnation: "incarnation".to_string(),
                generation: 2,
                queued_at_epoch: 101,
                attempted_at_epoch: 0,
                attempted_at: None,
            }]
        );
    }

    #[test]
    fn notification_state_machine_uses_generation_cas() {
        let mut registry = Registry::default();
        let scheduled = schedule(&mut registry, "target", "incarnation", 100);
        let queued = NotificationCandidate {
            prompt: None,
            target_session_id: "target".to_string(),
            target_incarnation: "incarnation".to_string(),
            generation: scheduled.generation,
            queued_at_epoch: 0,
            attempted_at_epoch: 0,
            attempted_at: None,
        };
        let candidate = transition_attempt(&mut registry, &queued, 101).expect("attempt");
        assert!(
            transition_attempt(&mut registry, &queued, 102).is_none(),
            "only one side-effect owner may hold a generation"
        );
        assert!(transition_submitted(&mut registry, &candidate, 103));
        assert!(!transition_unknown(
            &mut registry,
            &candidate,
            "submission-outcome-unknown",
            104
        ));

        let projection =
            projection_for(&mut registry, "target", "incarnation", true).expect("projection");
        assert_eq!(
            projection,
            NotificationProjection {
                state: "prompt_submitted".to_string(),
                generation: 1,
                notified_generation: 1,
                last_reason: Some("prompt-accepted".to_string()),
                controller_available: true,
            }
        );
    }

    #[test]
    fn attempting_generation_fences_only_the_exact_session_submission_window() {
        let mut registry = Registry::default();
        let scheduled = schedule(&mut registry, "target", "incarnation", 100);
        let queued = NotificationCandidate {
            prompt: None,
            target_session_id: "target".to_string(),
            target_incarnation: "incarnation".to_string(),
            generation: scheduled.generation,
            queued_at_epoch: 0,
            attempted_at_epoch: 0,
            attempted_at: None,
        };
        assert!(!submission_fences_session(
            &registry,
            "target",
            "incarnation"
        ));
        let candidate = transition_attempt(&mut registry, &queued, 101).expect("attempt");
        assert!(submission_fences_session(
            &registry,
            "target",
            "incarnation"
        ));
        assert!(!submission_fences_session(
            &registry,
            "other",
            "incarnation"
        ));
        assert!(transition_unknown(
            &mut registry,
            &candidate,
            "submission-outcome-unknown",
            102
        ));
        assert!(!submission_fences_session(
            &registry,
            "target",
            "incarnation"
        ));
    }

    fn queued_candidate(registry: &mut Registry, now: i64) -> NotificationCandidate {
        let scheduled = schedule(registry, "target", "incarnation", now);
        NotificationCandidate {
            prompt: None,
            target_session_id: "target".to_string(),
            target_incarnation: "incarnation".to_string(),
            generation: scheduled.generation,
            queued_at_epoch: 0,
            attempted_at_epoch: 0,
            attempted_at: None,
        }
    }

    fn refuse_unobservable(registry: &mut Registry, candidate: &NotificationCandidate, now: i64) {
        assert!(transition_unbound_unobservable_composer(
            registry, candidate, 1, now
        ));
    }

    fn receipt_of(registry: &Registry) -> &NotificationReceipt {
        registry
            .notifications
            .get(&receipt_key("target", "incarnation"))
            .expect("receipt")
    }

    #[test]
    fn unobservable_composer_settles_on_the_fifth_consecutive_refusal_and_retries_before() {
        let mut registry = Registry::default();
        let candidate = queued_candidate(&mut registry, 100);
        for (index, now) in (101..105).enumerate() {
            refuse_unobservable(&mut registry, &candidate, now);
            let receipt = receipt_of(&registry);
            assert_eq!(receipt.state, "queued", "refusal {}", index + 1);
            assert_eq!(receipt.next_attempt_at_epoch, now + 1);
            assert_eq!(
                receipt.last_reason.as_deref(),
                Some("recipient-composer-unobservable")
            );
        }
        assert_eq!(pending_candidates(&mut registry, 105).len(), 1);
        refuse_unobservable(&mut registry, &candidate, 105);
        assert_eq!(receipt_of(&registry).state, "undeliverable");
        assert!(pending_candidates(&mut registry, 10_000).is_empty());
        assert!(!transition_unbound_unobservable_composer(
            &mut registry,
            &candidate,
            1,
            106
        ));
    }

    #[test]
    fn another_recorded_reason_restarts_the_unobservable_composer_count() {
        let mut registry = Registry::default();
        let candidate = queued_candidate(&mut registry, 100);
        for now in 101..104 {
            refuse_unobservable(&mut registry, &candidate, now);
        }
        registry
            .notifications
            .get_mut(&receipt_key("target", "incarnation"))
            .expect("receipt")
            .record_attempt(candidate.generation, "provider-not-ready", 104);
        for now in 105..109 {
            refuse_unobservable(&mut registry, &candidate, now);
            assert_eq!(receipt_of(&registry).state, "queued", "now {now}");
        }
        refuse_unobservable(&mut registry, &candidate, 109);
        assert_eq!(receipt_of(&registry).state, "undeliverable");
    }

    #[test]
    fn a_new_generation_restarts_the_unobservable_composer_count() {
        let mut registry = Registry::default();
        let first = queued_candidate(&mut registry, 100);
        for now in 101..105 {
            refuse_unobservable(&mut registry, &first, now);
        }
        let second = queued_candidate(&mut registry, 105);
        assert_eq!(second.generation, first.generation + 1);
        assert!(!transition_unbound_unobservable_composer(
            &mut registry,
            &first,
            1,
            106
        ));
        for now in 106..110 {
            refuse_unobservable(&mut registry, &second, now);
            assert_eq!(receipt_of(&registry).state, "queued", "now {now}");
        }
        refuse_unobservable(&mut registry, &second, 110);
        assert_eq!(receipt_of(&registry).state, "undeliverable");
    }

    #[test]
    fn notification_known_and_unknown_failures_have_distinct_retry_contracts() {
        let mut registry = Registry::default();
        let scheduled = schedule(&mut registry, "target", "incarnation", 100);
        let queued = NotificationCandidate {
            prompt: None,
            target_session_id: "target".to_string(),
            target_incarnation: "incarnation".to_string(),
            generation: scheduled.generation,
            queued_at_epoch: 0,
            attempted_at_epoch: 0,
            attempted_at: None,
        };
        let candidate = transition_attempt(&mut registry, &queued, 101).expect("attempt");
        assert!(transition_known_failure(
            &mut registry,
            &candidate,
            "recipient-working",
            None,
            120,
            102
        ));
        assert!(pending_candidates(&mut registry, 119).is_empty());
        assert_eq!(pending_candidates(&mut registry, 120).len(), 1);

        let candidate = transition_attempt(&mut registry, &queued, 120).expect("retry");
        assert!(transition_unknown(
            &mut registry,
            &candidate,
            "submission-outcome-unknown",
            121
        ));
        assert!(pending_candidates(&mut registry, 10_000).is_empty());
        assert_eq!(
            unresolved_candidates(&mut registry, 121),
            vec![NotificationCandidate {
                attempted_at_epoch: 120,
                attempted_at: Some("1970-01-01T00:02:00Z".to_string()),
                ..candidate.clone()
            }]
        );
        assert!(!transition_known_failure(
            &mut registry,
            &candidate,
            "recipient-working",
            None,
            122,
            122
        ));
        assert!(pending_candidates(&mut registry, 122).is_empty());
    }

    #[test]
    fn historical_receipts_migrate_and_preserve_uncertain_attempts() {
        let mut registry: Registry = serde_json::from_value(json!({
            "notifications": {
                "message-a": {
                    "message_id": "message-a",
                    "target_session_id": "target",
                    "target_incarnation": "incarnation",
                    "state": "queued",
                    "attempted_at_epoch": 10
                },
                "message-b": {
                    "message_id": "message-b",
                    "target_session_id": "target",
                    "target_incarnation": "incarnation",
                    "state": "notification_attempting",
                    "attempted_at_epoch": 20
                }
            }
        }))
        .expect("historical registry");

        assert!(normalize_registry(&mut registry, 30));
        assert_eq!(registry.notifications.len(), 1);
        let receipt = registry.notifications.values().next().expect("generation");
        assert_eq!(receipt.generation, 2);
        assert_eq!(receipt.state, "attempt_unknown");
        assert_eq!(receipt.attempted_generation, 2);
        assert_eq!(
            receipt.last_reason.as_deref(),
            Some("migrated-attempt-outcome-unknown")
        );
        assert_eq!(
            compatibility_generation(&receipt.message_id, &receipt_key("target", "incarnation")),
            Some(2)
        );
    }

    #[test]
    fn generation_receipts_survive_a_prior_cli_read_write_cycle_without_duplicate_delivery() {
        #[derive(Clone, Deserialize, Serialize)]
        struct PriorNotificationReceipt {
            message_id: String,
            target_session_id: String,
            target_incarnation: String,
            state: String,
            attempted_at_epoch: i64,
        }

        let mut registry = Registry::default();
        schedule(&mut registry, "target", "incarnation", 100);
        let scheduled = schedule(&mut registry, "target", "incarnation", 101);
        let queued = NotificationCandidate {
            prompt: None,
            target_session_id: "target".to_string(),
            target_incarnation: "incarnation".to_string(),
            generation: scheduled.generation,
            queued_at_epoch: 0,
            attempted_at_epoch: 0,
            attempted_at: None,
        };
        let candidate = transition_attempt(&mut registry, &queued, 102).expect("attempt");
        assert!(transition_submitted(&mut registry, &candidate, 103));

        let key = registry
            .notifications
            .keys()
            .next()
            .expect("generation key")
            .clone();
        let serialized = serde_json::to_value(&registry).expect("serialize new registry");
        let prior_receipt: PriorNotificationReceipt =
            serde_json::from_value(serialized["notifications"][&key].clone())
                .expect("prior CLI reads generation receipt");
        assert!(prior_receipt.message_id.starts_with("recipient-"));
        assert_eq!(prior_receipt.state, "prompt_submitted");

        let mut prior_notifications = BTreeMap::new();
        prior_notifications.insert(key.clone(), prior_receipt.clone());
        let mut rewritten: Registry = serde_json::from_value(json!({
            "notifications": prior_notifications
        }))
        .expect("new CLI reads prior CLI rewrite");

        assert!(normalize_registry(&mut rewritten, 104));
        let receipt = rewritten
            .notifications
            .values()
            .next()
            .expect("normalized generation");
        assert_eq!(receipt.generation, 2);
        assert_eq!(receipt.attempted_generation, 2);
        assert_eq!(receipt.notified_generation, 2);
        assert_eq!(receipt.state, "prompt_submitted");
        assert!(pending_candidates(&mut rewritten, 10_000).is_empty());

        let mut prior_notifications = BTreeMap::new();
        prior_notifications.insert(key, prior_receipt);
        prior_notifications.insert(
            "new-message".to_string(),
            PriorNotificationReceipt {
                message_id: "new-message".to_string(),
                target_session_id: "target".to_string(),
                target_incarnation: "incarnation".to_string(),
                state: "queued".to_string(),
                attempted_at_epoch: 104,
            },
        );
        let mut rewritten_with_new_mail: Registry = serde_json::from_value(json!({
            "notifications": prior_notifications
        }))
        .expect("new CLI reads prior CLI rewrite plus new mail");
        assert!(normalize_registry(&mut rewritten_with_new_mail, 105));
        let receipt = rewritten_with_new_mail
            .notifications
            .values()
            .next()
            .expect("newest generation");
        assert_eq!(receipt.generation, 3);
        assert_eq!(receipt.notified_generation, 2);
        assert_eq!(receipt.state, "queued");
        assert_eq!(
            pending_candidates(&mut rewritten_with_new_mail, 105),
            vec![NotificationCandidate {
                prompt: None,
                target_session_id: "target".to_string(),
                target_incarnation: "incarnation".to_string(),
                generation: 3,
                queued_at_epoch: 104,
                attempted_at_epoch: 102,
                attempted_at: None,
            }]
        );
    }

    #[test]
    fn notification_projection_rejects_untrusted_reason_content() {
        let mut registry = Registry::default();
        schedule(&mut registry, "target", "incarnation", 100);
        let receipt = registry.notifications.values_mut().next().expect("receipt");
        receipt.last_reason = Some("mailbox-body-canary".to_string());

        let projection =
            projection_for(&mut registry, "target", "incarnation", false).expect("projection");
        let serialized = serde_json::to_string(&projection).expect("serialize");
        assert!(!serialized.contains("mailbox-body-canary"));
        assert!(serialized.contains("notification-state-invalid"));
        assert!(!serialized.contains("target"));
        assert!(!serialized.contains("incarnation"));
    }

    #[test]
    fn notification_projection_preserves_safe_checkpoint_quiescence_reason() {
        let mut registry = Registry::default();
        schedule(&mut registry, "target", "incarnation", 100);
        let receipt = registry.notifications.values_mut().next().expect("receipt");
        receipt.last_reason = Some("recipient-coordination-not-quiescent".to_string());

        let projection =
            projection_for(&mut registry, "target", "incarnation", false).expect("projection");
        assert_eq!(
            projection.last_reason.as_deref(),
            Some("recipient-coordination-not-quiescent")
        );
    }

    #[test]
    fn undeliverable_transition_is_content_free() {
        let mut registry = Registry::default();
        schedule(&mut registry, "target", "incarnation", 100);
        assert!(transition_undeliverable(
            &mut registry,
            "target",
            "incarnation",
            "recipient-incarnation-replaced",
            101
        ));
        let projection =
            projection_for(&mut registry, "target", "incarnation", false).expect("projection");
        assert_eq!(projection.state, "undeliverable");
        assert_eq!(
            projection.last_reason.as_deref(),
            Some("recipient-incarnation-replaced")
        );
    }
    include!("notification_coalescing_tests.rs");
    include!("notification_unread_text_tests.rs");
}

#[cfg(test)]
#[path = "notification_prompt_tests.rs"]
mod short_prompt_tests;

#[cfg(test)]
mod notification_idle_failure_tests;

//! Designated review ownership uses the existing trusted provider ledger.
//! Session selectors and machine addresses never enter provider-visible state.

use nils_common::cli_contract::{OutputFormat, schema_version_for};
use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::backend::{BackendCall, BackendProgram, BackendRunner};
use crate::cli::{BINARY, GlobalFlags, PrReviewHandoffArgs, PrReviewHandoffCommand};
use crate::envelope::emit_success;
use crate::error::ForgeError;
use crate::ops::review_sync_carry_over::{self, SyncCarryOver};
use crate::ops::{pr_review, pr_reviews, pr_view, review_state};
use crate::provider::{Provider, ProviderContext, detect, git_remote_url};
use crate::rate_limit::{DefaultRunner, call_budget, default_runner};

mod approval;
mod diagnostics;
mod inspect_reads;
mod inspection;
pub(crate) mod lifecycle;
pub(crate) mod no_review;
mod policy;
mod rebase_admission;
mod retirement_board;
mod surrender;
pub mod test_integrity;
use crate::cli::ApprovalPolicy;
use approval::{Admission, PublishedApproval};
pub use policy::SupervisorAttestation;
use policy::{require_supervisor, trusted_supervisor_policy};

const SCHEMA: &str = "pr.review-handoff";
const PUBLICATION_BINDING_PREFIX: &str = "<!-- forge-cli:review-handoff:v1 ";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReviewHandoff {
    /// Source-pass stays omitted to preserve current ledger digests.
    #[serde(default, skip_serializing_if = "ApprovalPolicy::is_source_pass")]
    pub approval_policy: ApprovalPolicy,
    pub coordinator_digest: String,
    pub reviewer_digest: String,
    pub review_author: String,
    pub base_sha: String,
    pub assigned_head: String,
    pub returned_reason: Option<String>,
    pub assignment_generation: u64,
    pub surrendered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_transfer: Option<CoordinatorTransfer>,
    /// Required provider base branch at assignment; carry-over never survives
    /// a retarget, and readers never infer this field from the current provider.
    pub base_ref: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CoordinatorTransfer {
    pub old_coordinator_digest: String,
    pub new_coordinator_digest: String,
    pub lifecycle_source_digest: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervisor_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervisor_attestation: Option<SupervisorAttestation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retirement_evidence: Option<CoordinatorRetirementEvidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CoordinatorRetirementEvidence {
    pub machine_digest: String,
    pub session_status: String,
    pub last_activity_at: String,
    #[serde(default)]
    pub stale_after_seconds: u64,
}

/// `session_status` of a supervisor-attested retirement whose board row aged out.
const BOARD_ROW_AGED_OUT: &str = "board-row-aged-out";

#[derive(Serialize)]
struct HandoffPayload {
    provider: &'static str,
    number: u64,
    url: String,
    head_sha: String,
    base_sha: String,
    handoff_digest: Option<String>,
    /// Original provider comment time of the same handoff event.
    #[serde(skip_serializing_if = "Option::is_none")]
    handoff_created_at: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    handoff_created_at_reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    ignored_stale_records: Vec<String>,
    state_tip_digest: Option<String>,
    handoff: Option<ReviewHandoff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publisher_provenance: Option<pr_review::PublisherProvenance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sync_carry_over: Option<SyncCarryOver>,
    status: &'static str,
    approval_policy: ApprovalPolicy,
    #[serde(skip_serializing_if = "Option::is_none")]
    approval_evaluated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    approval: Option<PublishedApproval>,
}

fn schema() -> String {
    schema_version_for(BINARY, SCHEMA, 1)
}
fn fail(kind: &'static str, message: &str) -> ForgeError {
    ForgeError::validation(
        schema(),
        kind,
        message,
        Some(surrender::recovery(kind, message).into()),
    )
}

/// Hash only the globally unique session id, never its machine suffix.
pub(crate) fn session_digest(selector: &str) -> Result<String, ForgeError> {
    let id = selector.split('@').next().unwrap_or("");
    if id.is_empty()
        || id.len() > 128
        || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        return Err(fail(
            "review_assignment_invalid",
            "a non-empty bounded reviewer session identity is required",
        ));
    }
    Ok(review_state::sha256_digest(id.as_bytes()))
}

/// Ownership selectors (`--reviewer-session`, `--coordinator-session`) must name
/// the full canonical session UUID, never a short prefix or any non-canonical
/// form. A non-canonical id digests to an identity the owning session's real
/// UUID never matches, so reject it up front instead of recording a selector
/// that can never be honored. Prefixes are deliberately not resolved.
fn require_canonical_session_uuid(selector: &str) -> Result<(), ForgeError> {
    let id = selector.split('@').next().unwrap_or("");
    let canonical = uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id);
    if !canonical {
        return Err(fail(
            "review_assignment_invalid",
            "the full session UUID is required",
        ));
    }
    Ok(())
}

fn actor_digest() -> Result<String, ForgeError> {
    session_digest(&std::env::var("AGENT_SESSION_ID").unwrap_or_default())
}

fn assignment_digest() -> Result<Option<String>, ForgeError> {
    std::env::var("AGENT_REVIEWER_SESSION")
        .ok()
        .filter(|v| !v.is_empty())
        .map(|v| session_digest(&v))
        .transpose()
}

pub(crate) fn validate_handoff(h: &ReviewHandoff) -> Result<(), ForgeError> {
    fn digest_valid(s: &str) -> bool {
        s.strip_prefix("sha256:")
            .is_some_and(|v| v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit()))
    }
    if h.assignment_generation == 0
        || (h.surrendered && h.returned_reason.is_some())
        || (h.returned_reason.as_deref() == Some("coordinator-retired"))
            != h.coordinator_transfer.is_some()
        || h.coordinator_transfer.as_ref().is_some_and(|t| {
            !digest_valid(&t.old_coordinator_digest)
                || !digest_valid(&t.lifecycle_source_digest)
                || t.old_coordinator_digest == h.coordinator_digest
                || t.new_coordinator_digest != h.coordinator_digest
                || t.reason != "coordinator-retired"
                || (t.supervisor_digest.is_some() != t.retirement_evidence.is_some())
                || t.supervisor_digest
                    .as_deref()
                    .is_some_and(|d| !digest_valid(d) || d != t.new_coordinator_digest)
                || t.supervisor_attestation
                    .as_ref()
                    .is_some_and(|a| t.supervisor_digest.is_none() || !a.valid())
                || t.retirement_evidence.as_ref().is_some_and(|e| {
                    !digest_valid(&e.machine_digest)
                        || !matches!(
                            e.session_status.as_str(),
                            "stopped" | "deleted" | BOARD_ROW_AGED_OUT
                        )
                        || e.last_activity_at.parse::<jiff::Timestamp>().is_err()
                        || e.stale_after_seconds < 60
                })
        })
        || !digest_valid(&h.coordinator_digest)
        || !digest_valid(&h.reviewer_digest)
        || h.coordinator_digest == h.reviewer_digest
        || !valid_sha(&h.base_sha)
        || !valid_sha(&h.assigned_head)
        || !valid_base_ref(&h.base_ref)
        || h.review_author.is_empty()
        || h.review_author.len() > 128
        || !h
            .review_author
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_[].".contains(&c))
        || h.returned_reason.as_deref().is_some_and(|r| {
            !matches!(
                r,
                "reviewer-unreachable"
                    | "reviewer-closed"
                    | "reviewer-declined"
                    | "reviewer-timeout"
                    | "publisher-unavailable"
                    | "coordinator-retired"
            )
        })
    {
        return Err(fail(
            "review_assignment_invalid",
            "persisted reviewer handoff is invalid",
        ));
    }
    Ok(())
}

pub(crate) fn ensure_provider(ctx: &ProviderContext) -> Result<(), ForgeError> {
    if assignment_digest()?.is_some() && ctx.provider != Provider::GitHub {
        return Err(fail(
            "designated_review_provider_unsupported",
            "designated review requires the GitHub provider ledger",
        ));
    }
    Ok(())
}

pub(crate) fn latest(chain: &review_state::ReviewStateChain) -> Option<&ReviewHandoff> {
    chain
        .records
        .iter()
        .rev()
        .find_map(|record| match &record.payload {
            review_state::ReviewStatePayload::ReviewHandoff { handoff } => Some(handoff),
            _ => None,
        })
}

fn latest_handoff_digest(chain: &review_state::ReviewStateChain) -> Option<&str> {
    chain.records.iter().rev().find_map(|record| {
        matches!(
            record.payload,
            review_state::ReviewStatePayload::ReviewHandoff { .. }
        )
        .then_some(record.record_digest.as_str())
    })
}

/// Capture the admitted interval before publication. A provider mutation may
/// race a handover, so timestamps alone cannot prove which interval wrote it.
pub(crate) fn bind_native_report(chain: &review_state::ReviewStateChain, body: &str) -> String {
    let Some(digest) = latest_handoff_digest(chain) else {
        return body.to_string();
    };
    let summary = body
        .lines()
        .filter(|line| !line.trim().starts_with(PUBLICATION_BINDING_PREFIX))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "{}\n\n{PUBLICATION_BINDING_PREFIX}{digest} -->",
        summary.trim_end()
    )
}

fn publication_matches_interval(chain: &review_state::ReviewStateChain, body: &str) -> bool {
    let markers: Vec<_> = body
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with(PUBLICATION_BINDING_PREFIX))
        .collect();
    markers.len() == 1
        && latest_handoff_digest(chain)
            .is_some_and(|digest| markers[0] == format!("{PUBLICATION_BINDING_PREFIX}{digest} -->"))
}

// A delayed report can be ignored only when its single canonical binding
// identifies a different handoff already retained in this verified chain.
fn publication_is_known_other_interval(chain: &review_state::ReviewStateChain, body: &str) -> bool {
    let mut markers = body
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with(PUBLICATION_BINDING_PREFIX));
    let Some(marker) = markers.next() else {
        return false;
    };
    if markers.next().is_some() {
        return false;
    }
    let Some(digest) = marker
        .strip_prefix(PUBLICATION_BINDING_PREFIX)
        .and_then(|value| value.strip_suffix(" -->"))
    else {
        return false;
    };
    Some(digest) != latest_handoff_digest(chain)
        && chain.records.iter().any(|record| {
            record.record_digest == digest
                && matches!(
                    record.payload,
                    review_state::ReviewStatePayload::ReviewHandoff { .. }
                )
        })
}

pub(crate) fn is_assigned(chain: &review_state::ReviewStateChain) -> bool {
    latest(chain).is_some() || std::env::var("AGENT_REVIEWER_SESSION").is_ok_and(|v| !v.is_empty())
}

fn assigned(chain: &review_state::ReviewStateChain) -> Result<Option<&ReviewHandoff>, ForgeError> {
    let requested = assignment_digest()?;
    let Some(handoff) = latest(chain) else {
        return if requested.is_some() {
            Err(fail(
                "awaiting_designated_review",
                "awaiting designated review: explicit handoff is missing",
            ))
        } else {
            Ok(None)
        };
    };
    if requested
        .as_ref()
        .is_some_and(|v| v != &handoff.reviewer_digest)
    {
        return Err(fail(
            "review_assignment_conflict",
            "reviewer assignment differs from the persisted handoff",
        ));
    }
    if handoff.returned_reason.is_some() || handoff.surrendered {
        return Err(ForgeError::unavailable(
            schema(),
            "designated_reviewer_unavailable",
            "designated reviewer unavailable; control returned to coordinator",
            None,
        ));
    }
    Ok(Some(handoff))
}

pub(crate) fn owned_state(
    chain: &review_state::ReviewStateChain,
) -> Option<&review_state::ReviewLoopState> {
    let observed = review_state::grant::last_reviewer_record(&chain.records)?;
    if let Some(handoff) = latest(chain)
        && (handoff.surrendered
            || handoff.returned_reason.is_some()
            || observed.assignment_generation != Some(handoff.assignment_generation))
    {
        return None;
    }
    review_state::latest_review_loop_state(chain)
}

pub(crate) fn ensure_observation(
    chain: &review_state::ReviewStateChain,
    head: &str,
) -> Result<(), ForgeError> {
    ensure_writer(chain)?;
    if let Some(h) = assigned(chain)?
        && owned_state(chain).is_none()
        && h.assigned_head != head
    {
        return Err(fail(
            "review_repair_unobserved",
            "a repair was pushed before the designated reviewer observed findings at the handed-off head",
        ));
    }
    Ok(())
}

pub(crate) fn ensure_writer(chain: &review_state::ReviewStateChain) -> Result<(), ForgeError> {
    let Some(handoff) = surrender::require_reviewer(chain)? else {
        return Ok(());
    };
    require_generation(handoff)
}

/// Grant writers do not establish an observation for a successor.
pub(crate) fn ensure_publication(chain: &review_state::ReviewStateChain) -> Result<(), ForgeError> {
    ensure_writer(chain)?;
    if chain.enrolled() && latest(chain).is_some() && owned_state(chain).is_none() {
        return Err(fail(
            "awaiting_designated_review",
            "the assigned reviewer must record an observation before publishing a review",
        ));
    }
    Ok(())
}

fn require_generation(handoff: &ReviewHandoff) -> Result<(), ForgeError> {
    let generation = std::env::var("AGENT_REVIEW_ASSIGNMENT_GENERATION")
        .ok()
        .and_then(|v| v.parse::<u64>().ok());
    if generation != Some(handoff.assignment_generation) {
        return Err(fail(
            "review_assignment_generation_conflict",
            "designated append/publication requires AGENT_REVIEW_ASSIGNMENT_GENERATION from `forge-cli pr review-handoff inspect`",
        ));
    }
    Ok(())
}

/// A broker-authenticated approver may write only the authorized receipt.
/// Keep the existing reviewer and its active assignment generation.
pub(crate) fn ensure_grant_writer(
    chain: &review_state::ReviewStateChain,
    grant: Option<&review_state::grant::Grant>,
    head: &str,
    outcome: bool,
) -> Result<(), ForgeError> {
    let Some(grant) = grant else {
        return ensure_writer(chain);
    };
    grant.check_reviewer(&chain.records)?;
    if !grant.session() {
        return ensure_writer(chain);
    }
    let conflict = || {
        fail(
            "review_writer_conflict",
            "a session approver may only record the approved disposition for the active assignment",
        )
    };
    if outcome {
        return Err(conflict());
    }
    let binding = nils_common::forge_identity::session::installed().map_err(|_| conflict())?;
    if session_digest(&binding.session_id)? != grant.approver_digest {
        return Err(conflict());
    }
    if let Some(owner) = assigned(chain)? {
        require_generation(owner)?;
        if owned_state(chain).is_none() {
            let stop = review_state::latest_review_loop_state(chain)
                .and_then(|s| s.hard_stop.as_ref())
                .ok_or_else(conflict)?;
            if stop.attempted_head_sha != head || owner.assigned_head != head {
                return Err(conflict());
            }
        }
    }
    Ok(())
}

/// Carry-over evidence is re-verified from git at every admission, so its
/// record needs only an active interval, never the reviewer's identity.
pub(crate) fn ensure_payload_writer(
    chain: &review_state::ReviewStateChain,
    payload: &review_state::ReviewStatePayload,
) -> Result<(), ForgeError> {
    if !matches!(
        payload,
        review_state::ReviewStatePayload::ReviewSyncCarryOver { .. }
    ) {
        return ensure_writer(chain);
    }
    assigned(chain)?.map(|_| ()).ok_or_else(|| {
        fail(
            "review_assignment_missing",
            "no designated reviewer handoff exists",
        )
    })
}

/// The carry-over recorded in the active interval for `head`, if any.
fn recorded_carry_over<'a>(
    chain: &'a review_state::ReviewStateChain,
    head: &str,
) -> Option<&'a SyncCarryOver> {
    chain
        .records
        .iter()
        .rev()
        .take_while(|r| {
            !matches!(
                r.payload,
                review_state::ReviewStatePayload::ReviewHandoff { .. }
            )
        })
        .find_map(|r| match &r.payload {
            review_state::ReviewStatePayload::ReviewSyncCarryOver { carry_over }
                if carry_over.head == head =>
            {
                Some(carry_over)
            }
            _ => None,
        })
}

pub(crate) fn ensure_handoff_append(
    chain: &review_state::ReviewStateChain,
    next: &ReviewHandoff,
    context: &ProviderContext,
    remote: &str,
) -> Result<(), ForgeError> {
    let actor = actor_digest()?;
    if let Some(old) = latest(chain) {
        if next.assignment_generation == old.assignment_generation && next.surrendered {
            return surrender::require_reviewer(chain).map(|_| ());
        }
        if valid_coordinator_transfer(old, next) {
            if actor != next.coordinator_digest {
                return Err(fail(
                    "review_writer_conflict",
                    "takeover belongs to the successor coordinator",
                ));
            }
            let transfer = next.coordinator_transfer.as_ref().expect("valid transfer");
            let Some(evidence) = transfer.retirement_evidence.as_ref() else {
                return Err(fail(
                    "review_coordinator_unproven",
                    "supervisor retirement evidence is required",
                ));
            };
            let (supervisors, configured_stale_after) = trusted_supervisor_policy(
                context.repo.as_deref().ok_or_else(|| {
                    fail(
                        "review_coordinator_unproven",
                        "provider repository is unavailable",
                    )
                })?,
                context.provider,
                &context.host,
                &next.base_sha,
                &next.assigned_head,
                &next.base_ref,
                remote,
            )?;
            let current = prove_coordinator_retired(
                old,
                Some(&evidence.machine_digest),
                configured_stale_after,
                (evidence.session_status == BOARD_ROW_AGED_OUT)
                    .then_some(evidence.last_activity_at.as_str()),
            )?;
            if current != *evidence || transfer.lifecycle_source_digest != evidence.machine_digest {
                return Err(fail(
                    "review_coordinator_unproven",
                    "retirement evidence changed before ledger append",
                ));
            }
            // Authenticate last so lifecycle reads cannot outlive the binding.
            if transfer.supervisor_digest.as_deref() != Some(actor.as_str())
                || require_supervisor(&supervisors, &actor)? != transfer.supervisor_attestation
                || evidence.stale_after_seconds != configured_stale_after.as_secs()
            {
                return Err(fail(
                    "review_writer_conflict",
                    "only a repository-configured handoff supervisor may take over",
                ));
            }
            return Ok(());
        }
        if actor != old.coordinator_digest || next.coordinator_digest != old.coordinator_digest {
            return Err(fail(
                "review_writer_conflict",
                "only the coordinator may assign or explicitly recover ownership",
            ));
        }
        if Some(next.assignment_generation) != old.assignment_generation.checked_add(1)
            || (next.returned_reason.is_none()
                && !old.surrendered
                && old.returned_reason.is_none()
                && !valid_scope_refresh(old, next))
        {
            return Err(fail(
                "review_handover_required",
                "ownership transition requires surrender or explicit recovery in the next generation",
            ));
        }
    } else if actor != next.coordinator_digest || next.assignment_generation != 1 {
        return Err(fail(
            "review_writer_conflict",
            "initial assignment belongs to its coordinator",
        ));
    }
    Ok(())
}

/// A moved base may start a fresh interval for the same reviewer and author.
/// It never transfers ownership or admits an old observation/publication.
pub(crate) fn valid_scope_refresh(old: &ReviewHandoff, next: &ReviewHandoff) -> bool {
    !old.surrendered
        && old.returned_reason.is_none()
        && !next.surrendered
        && next.returned_reason.is_none()
        && next.coordinator_transfer.is_none()
        && next.coordinator_digest == old.coordinator_digest
        && next.reviewer_digest == old.reviewer_digest
        && next.review_author == old.review_author
        && next.approval_policy == old.approval_policy
        && next.base_sha != old.base_sha
        && Some(next.assignment_generation) == old.assignment_generation.checked_add(1)
}

/// A transfer is a recovery, never an assignment or a reviewer publication.
pub(crate) fn valid_coordinator_transfer(old: &ReviewHandoff, next: &ReviewHandoff) -> bool {
    next.coordinator_transfer.as_ref().is_some_and(|t| {
        t.old_coordinator_digest == old.coordinator_digest
            && t.new_coordinator_digest == next.coordinator_digest
            && next.coordinator_digest != old.coordinator_digest
            && next.coordinator_digest != old.reviewer_digest
            && t.reason == "coordinator-retired"
            && next.returned_reason.as_deref() == Some("coordinator-retired")
            && Some(next.assignment_generation) == old.assignment_generation.checked_add(1)
            && next.reviewer_digest == old.reviewer_digest
            && next.review_author == old.review_author
            && next.approval_policy == old.approval_policy
            && !next.surrendered
    })
}

/// Read the existing session-board authority, never caller-supplied evidence.
/// Absence, stopped/unknown runtimes, cached or unavailable sources prove nothing.
fn prove_coordinator_retired(
    old: &ReviewHandoff,
    expected_source: Option<&str>,
    stale_after: Duration,
    aged_out_at: Option<&str>,
) -> Result<CoordinatorRetirementEvidence, ForgeError> {
    let retirement_board::RetirementBoard { machines, matching } =
        retirement_board::read(&old.coordinator_digest)?;
    // Historical ledger identities omit machine routing. A selector must never
    // hide a live namesake or resolve an otherwise ambiguous persisted identity.
    if matching
        .iter()
        .any(|row| row["state"] == "live" || row["runtime_status"] == "running")
    {
        return Err(fail(
            "review_coordinator_live",
            "the recorded coordinator is still live",
        ));
    }
    if matching.is_empty() {
        // The supervisor's audited attestation stands in for a board row that
        // aged out of retention; the board must still show no row for it.
        let Some(attested_at) = aged_out_at else {
            return Err(diagnostics::coordinator_not_on_board(
                &old.coordinator_digest,
            ));
        };
        // No row can also mean a still-running coordinator on an offline source,
        // so the named source machine must be listed, available and fresh.
        let source_digest =
            expected_source.ok_or_else(diagnostics::lifecycle_source_unavailable)?;
        let listed_and_fresh = machines.iter().any(|m| {
            m["machine"]
                .as_str()
                .is_some_and(|name| review_state::sha256_digest(name.as_bytes()) == source_digest)
                && m["available"] == true
                && retirement_board::fresh(&m["last_seen_at"])
        });
        if !listed_and_fresh {
            return Err(diagnostics::lifecycle_source_unavailable());
        }
        return Ok(CoordinatorRetirementEvidence {
            machine_digest: source_digest.to_owned(),
            session_status: BOARD_ROW_AGED_OUT.into(),
            last_activity_at: attested_at.to_owned(),
            stale_after_seconds: stale_after.as_secs(),
        });
    }
    let sources: std::collections::BTreeSet<_> = matching
        .iter()
        .filter_map(|row| row["machine"].as_str())
        .collect();
    if sources.len() != 1 {
        return Err(diagnostics::coordinator_source_ambiguous());
    }
    let source_digest = review_state::sha256_digest(sources.iter().next().unwrap().as_bytes());
    if expected_source.is_some_and(|source| source != source_digest) {
        return Err(diagnostics::coordinator_source_selector_mismatch());
    }
    let mut evidence = None;
    for row in matching {
        let machine = row["machine"]
            .as_str()
            .ok_or_else(diagnostics::coordinator_source_ambiguous)?;
        let sources: Vec<_> = machines
            .iter()
            .filter(|m| m["machine"].as_str() == Some(machine))
            .collect();
        if sources.len() != 1
            || sources[0]["available"] != true
            || !retirement_board::fresh(&sources[0]["last_seen_at"])
        {
            return Err(diagnostics::lifecycle_source_unavailable());
        }
        let deleted = row["state"] == "closed"
            && row["runtime_status"].is_null()
            && matches!(row["close_reason"].as_str(), Some("deleted" | "archived"));
        let stopped = row["state"] == "stopped" && row["runtime_status"] == "stopped";
        if !deleted && !stopped {
            return Err(diagnostics::coordinator_not_terminal());
        }
        let activity = row["last_terminal_activity_at"]
            .as_str()
            .and_then(|value| value.parse::<jiff::Timestamp>().ok())
            .ok_or_else(diagnostics::terminal_activity_missing)?;
        let activity_age = jiff::Timestamp::now().as_second() - activity.as_second();
        if activity_age < 0 || u64::try_from(activity_age).unwrap_or(0) < stale_after.as_secs() {
            return Err(diagnostics::coordinator_not_stale(stale_after.as_secs()));
        }
        evidence = Some(CoordinatorRetirementEvidence {
            machine_digest: source_digest.clone(),
            session_status: if deleted { "deleted" } else { "stopped" }.into(),
            last_activity_at: activity.to_string(),
            stale_after_seconds: stale_after.as_secs(),
        });
    }
    evidence.ok_or_else(|| diagnostics::coordinator_not_on_board(&old.coordinator_digest))
}

/// Run the delivery review gate and return the test-change comparison it
/// admitted, so the merge `pr deliver` drives can reuse it instead of running
/// the comparison a second time. `None` when the gate has nothing to admit (no
/// designated review, or a non-GitHub provider).
pub(crate) fn ensure_delivery_ready<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    view: &pr_view::PrViewPayload,
) -> Result<Option<test_integrity::Comparison>, ForgeError> {
    if ctx.provider != Provider::GitHub {
        return Ok(None);
    }
    let repository = super::pr_comments::github_repo_slug_from_url(&view.url)
        .ok_or_else(|| fail("repo_required", "delivery review requires a repository"))?;
    let state = pr_review::read_review_loop_state_view(runner, ctx, &repository, view.number)?;
    no_review::check_retained(runner, ctx, &repository, &state.chain)?;
    if !is_assigned(&state.chain) {
        return Ok(None);
    }
    let head = view
        .head_sha
        .as_deref()
        .ok_or_else(|| fail("awaiting_designated_review", "provider head is missing"))?;
    let mut admitted = None;
    ensure_published(
        runner,
        ctx,
        view.number,
        &view.url,
        head,
        &state.chain,
        state.handoff_created_at.as_deref(),
        &mut admitted,
    )?;
    Ok(admitted)
}

/// Merge gates admit a carried PASS only after `check` recorded it, so every
/// carried merge leaves its audit evidence in the ledger.
///
/// `admitted` carries the test-change comparison between a merge gate and its
/// pre-merge recheck: a comparison in it is reused once its subject is
/// confirmed unchanged, and it holds the comparison this admission used.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ensure_published<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    url: &str,
    head: &str,
    chain: &review_state::ReviewStateChain,
    handoff_created_at: Option<&str>,
    admitted: &mut Option<test_integrity::Comparison>,
) -> Result<Option<SyncCarryOver>, ForgeError> {
    let validated = admitted.take();
    // A coordinator release restores ordinary merge policy without inventing
    // a designated PASS. Check/publication still refuse revoked ownership.
    if latest(chain).is_some_and(|h| h.returned_reason.as_deref() == Some("publisher-unavailable"))
    {
        return Ok(None);
    }
    let admission = published_admission(
        runner,
        ctx,
        number,
        url,
        head,
        chain,
        (handoff_created_at, validated),
    )?;
    *admitted = admission.comparison;
    Ok(admission.sync_carry_over)
}

/// Submission time of the designated PASS that `ensure_published` admits for
/// `head`; `None` only when no reviewer is assigned.
pub(crate) fn ensure_published_pass_time<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    url: &str,
    head: &str,
    chain: &review_state::ReviewStateChain,
    handoff_created_at: Option<&str>,
) -> Result<Option<String>, ForgeError> {
    published_admission(
        runner,
        ctx,
        number,
        url,
        head,
        chain,
        (handoff_created_at, None),
    )
    .map(|admission| admission.approval.map(|approval| approval.submitted_at))
}

fn published_admission<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    url: &str,
    head: &str,
    chain: &review_state::ReviewStateChain,
    reads: (Option<&str>, Option<test_integrity::Comparison>),
) -> Result<Admission, ForgeError> {
    let (handoff_created_at, validated) = reads;
    let admission = admit_published(
        runner,
        ctx,
        number,
        url,
        head,
        chain,
        (handoff_created_at, None, validated),
    )?;
    admission.require_policy(latest(chain).map(|h| h.approval_policy).unwrap_or_default())?;
    if let Some(c) = &admission.sync_carry_over
        && recorded_carry_over(chain, head) != Some(c)
    {
        return Err(ForgeError::validation(
            schema(),
            "awaiting_designated_review",
            "awaiting designated review: the base-sync carry-over is not recorded",
            Some(format!(
                "recovery=run `forge-cli pr review-handoff check {number} --expected-head {head}` to verify and record it"
            )),
        ));
    }
    Ok(admission)
}

/// Admit the designated PASS for `head`. A PASS at the reviewed head carries
/// over only to a verified clean base-sync merge of it; the evidence returns.
fn admit_published<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    url: &str,
    head: &str,
    chain: &review_state::ReviewStateChain,
    reads: (
        Option<&str>,
        Option<&inspect_reads::Prefetch<'_>>,
        Option<test_integrity::Comparison>,
    ),
) -> Result<Admission, ForgeError> {
    let (handoff_created_at, prefetch, validated) = reads;
    let Some(handoff) = assigned(chain)? else {
        return Ok(Admission::default());
    };
    let state = owned_state(chain).ok_or_else(|| {
        fail(
            "awaiting_designated_review",
            "awaiting designated review: reviewed-head ledger observation is missing",
        )
    })?;
    if state.hard_stop.is_some()
        || state
            .findings
            .values()
            .any(|f| f.blocking && f.status == review_state::ReviewFindingStatus::Open)
    {
        return Err(fail(
            "awaiting_designated_review",
            "awaiting designated review: ledger is stale or has unresolved findings",
        ));
    }
    let refused = |reason: &str| {
        ForgeError::validation(
            schema(),
            "awaiting_designated_review",
            "awaiting designated review: ledger is stale or has unresolved findings",
            Some(format!(
                "sync_carry_over={reason}; recovery=return control to the coordinator; do not self-review"
            )),
        )
    };
    // A rebased reviewed head is admitted only after every rebase link is
    // re-verified from git objects; the same read then scopes the sync check.
    let rebased = rebase_admission::admit(runner, ctx, number, chain, handoff, &state.head_sha)?;
    let sync = if state.head_sha == head {
        None
    } else {
        let objects = review_sync_carry_over::Objects::open().map_err(refused)?;
        let merge = objects
            .verify_merge(&state.head_sha, head)
            .map_err(refused)?;
        Some((objects, merge))
    };
    if let Some((objects, merge)) = &sync {
        // A sync merge keeps the assigned base branch and moves its tip only
        // forward on the assigned lineage; its base parent is target history.
        let (base, base_ref) = match rebased {
            Some(scope) => scope,
            None => provider_base_scope(runner, ctx, number)?,
        };
        if handoff.base_ref != base_ref {
            return Err(refused("base-ref-changed"));
        }
        objects
            .verify_on_target(&handoff.base_sha, &base)
            .map_err(|reason| {
                refused(match reason {
                    "base-not-on-target" => "assigned-base-not-on-target",
                    other => other,
                })
            })?;
        objects
            .verify_on_target(&merge.base_commit, &base)
            .map_err(refused)?;
    } else if rebased.is_none() && provider_base(runner, ctx, number)? != handoff.base_sha {
        return Err(fail(
            "review_scope_changed",
            "provider base changed since designated review assignment",
        ));
    }
    let reviewed_head = state.head_sha.as_str();

    let reviews = pr_reviews::compute_for_pr(runner, ctx, number, url)?;
    if reviews.head_sha != head {
        return Err(fail(
            "review_convergence_head_changed",
            "provider head changed during designated review admission",
        ));
    }
    let assigned_at = handoff_created_at
        .and_then(|s| s.parse::<jiff::Timestamp>().ok())
        .ok_or_else(|| {
            fail(
                "review_snapshot_incomplete",
                "handoff publication timestamp is missing or invalid",
            )
        })?;
    // A carried PASS competes with every later report on the synced head.
    let mut candidates = reviews
        .current_head_reviews
        .iter()
        .chain(&reviews.stale_reviews)
        .filter(|r| {
            matches_designated_author(r, &handoff.review_author)
                && (r.commit_sha == head || (sync.is_some() && r.commit_sha == reviewed_head))
        })
        .collect::<Vec<_>>();
    candidates.sort_unstable_by(|a, b| {
        (&b.submitted_at, b.database_id).cmp(&(&a.submitted_at, a.database_id))
    });
    let mut passing = None;
    let mut passing_body = String::new();
    let mut prefetched = std::collections::VecDeque::new();
    for (index, r) in candidates.iter().copied().enumerate() {
        let (body, only_replies) = if let Some(fetch) = prefetch {
            if prefetched.is_empty() {
                let end = (index + inspect_reads::WINDOW).min(candidates.len());
                prefetched = fetch(&candidates[index..end]).into();
            }
            prefetched.pop_front().expect("one result per candidate")?
        } else {
            inspect_reads::read_candidate(runner, ctx, number, r, &handoff.review_author)?
        };
        if only_replies {
            continue;
        }
        if publication_is_known_other_interval(chain, &body) {
            continue;
        }
        if let Err(error) =
            pr_review::validate_reviewable(&body, ctx, number, url, Some(&r.commit_sha))
        {
            return Err(ForgeError::validation(
                schema(),
                "awaiting_designated_review",
                format!(
                    "awaiting designated review: published review {} has an invalid Reviewable field",
                    r.id
                ),
                Some(format!(
                    "review_id={}; field=Reviewable; cause={}",
                    r.id,
                    error.kind()
                )),
            ));
        }
        if !publication_matches_interval(chain, &body) {
            return Err(fail(
                "awaiting_designated_review",
                "published review requires exactly one current handoff binding; the designated reviewer must republish through the current forge-cli",
            ));
        }
        let report_validation = pr_review::validate_specialist_review_report(&body);
        if let Err(error) = &report_validation
            && r.commit_sha == head
        {
            return Err(ForgeError::validation(
                schema(),
                "awaiting_designated_review",
                format!(
                    "awaiting designated review: published review {} has an invalid specialist report: {error}",
                    r.id
                ),
                Some(format!("review_id={}; cause={}", r.id, error.kind())),
            ));
        }
        let pass = report_validation.is_ok()
            && matches!(r.state.as_str(), "APPROVED" | "COMMENTED")
            && r.submitted_at.parse::<jiff::Timestamp>().is_ok_and(|t| {
                // Provider timestamps can tie within a second. The verified
                // handoff binding identifies the current approval's generation.
                t > assigned_at
                    || (t == assigned_at && r.state == "APPROVED" && r.commit_sha == head)
            })
            && body.lines().any(|l| {
                matches!(
                    l.trim(),
                    "- Lens verdict: pass" | "- Lens verdict: follow-up-pass"
                )
            });
        passing = pass.then_some(r);
        passing_body = body;
        // The newest report not proven to belong to an older interval owns
        // the verdict, including blocked, malformed or unbound reports.
        break;
    }
    let Some(selected) = passing else {
        return Err(fail(
            "awaiting_designated_review",
            "awaiting designated review: published passing review for the current head is missing",
        ));
    };
    let comparison = test_integrity::ensure(
        runner,
        ctx,
        number,
        head,
        &selected.author,
        &passing_body,
        validated,
    )?;
    Ok(Admission {
        approval: Some(PublishedApproval::from_review(selected, head)),
        sync_carry_over: sync.map(|(_, merge)| SyncCarryOver {
            review_url: selected.url.clone(),
            reviewed_head: reviewed_head.to_string(),
            head: head.to_string(),
            base_commit: merge.base_commit,
            merge_tree: merge.merge_tree,
        }),
        comparison: Some(comparison),
    })
}

/// A bare login names a user; the REST `[bot]` suffix names an App account.
/// App accounts require a typed Bot with a stable node id for either login form.
/// The exact REST review read-back must bind that node to the expected login.
pub(crate) fn matches_designated_author(
    review: &pr_reviews::NativeReviewSummary,
    expected: &str,
) -> bool {
    let expected_bot = expected.to_ascii_lowercase().ends_with("[bot]");
    if review
        .author_type
        .as_deref()
        .is_some_and(|kind| (kind == "Bot") != expected_bot)
    {
        return false;
    }
    if expected_bot {
        return review.author_type.as_deref() == Some("Bot")
            && review.author_node_id.is_some()
            && (review.author.eq_ignore_ascii_case(expected)
                || review
                    .author
                    .eq_ignore_ascii_case(&expected[..expected.len() - 5]));
    }
    review.author.eq_ignore_ascii_case(expected)
}

fn native_review_contains_only_replies<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    selected: &pr_reviews::NativeReviewSummary,
) -> Result<bool, ForgeError> {
    let id = selected
        .database_id
        .ok_or_else(|| fail("review_snapshot_incomplete", "native review id is missing"))?;
    let repo = ctx
        .repo
        .as_deref()
        .ok_or_else(|| fail("repo_required", "designated review requires a repository"))?;
    let mut argv = vec!["api".into()];
    ctx.push_github_api_hostname(&mut argv);
    argv.push(
        format!("repos/{repo}/pulls/{number}/reviews/{id}/comments?per_page=100&page=1").into(),
    );
    let output = runner.run(&BackendCall::new(BackendProgram::Gh, argv))?;
    if output.stdout.len() > 8 * 1024 * 1024 {
        return Err(fail(
            "review_snapshot_incomplete",
            "native review comments exceed their bound",
        ));
    }
    let value: serde_json::Value = serde_json::from_str(&output.stdout).map_err(|_| {
        fail(
            "review_snapshot_incomplete",
            "native review comments are invalid",
        )
    })?;
    let comments = value
        .as_array()
        .filter(|comments| comments.len() < 100)
        .ok_or_else(|| {
            fail(
                "review_snapshot_incomplete",
                "native review comments are incomplete",
            )
        })?;
    for comment in comments {
        if comment["pull_request_review_id"].as_u64() != Some(id) {
            return Err(fail(
                "review_snapshot_incomplete",
                "native review comment provenance is missing or changed",
            ));
        }
        if comment["in_reply_to_id"].as_u64().is_none_or(|id| id == 0) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn read_complete_report<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    selected: &pr_reviews::NativeReviewSummary,
    expected_author: &str,
) -> Result<String, ForgeError> {
    super::pr_review_get::read_complete_report(
        runner,
        ctx,
        number,
        selected,
        expected_author,
        |message| fail("review_snapshot_incomplete", message),
    )
}

pub(crate) fn provider_pull_field<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    jq: &str,
) -> Result<String, ForgeError> {
    let repo = ctx
        .repo
        .as_deref()
        .ok_or_else(|| fail("repo_required", "designated review requires a repository"))?;
    let mut argv = vec!["api".into()];
    ctx.push_github_api_hostname(&mut argv);
    argv.extend([
        format!("repos/{repo}/pulls/{number}").into(),
        "--jq".into(),
        jq.into(),
    ]);
    Ok(runner
        .run(&BackendCall::new(BackendProgram::Gh, argv))?
        .stdout
        .trim()
        .to_string())
}

pub(crate) fn provider_base<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
) -> Result<String, ForgeError> {
    let base = provider_pull_field(runner, ctx, number, ".base.sha")?;
    if !valid_sha(&base) {
        return Err(fail(
            "review_snapshot_incomplete",
            "provider base SHA is missing or invalid",
        ));
    }
    Ok(base)
}

/// The base tip and branch name from one provider read, so a retarget cannot
/// slip between them.
pub(crate) fn provider_base_scope<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
) -> Result<(String, String), ForgeError> {
    let scope = provider_pull_field(runner, ctx, number, r#".base.sha + " " + .base.ref"#)?;
    match scope.split_once(' ') {
        Some((base, base_ref)) if valid_sha(base) && valid_base_ref(base_ref) => {
            Ok((base.to_string(), base_ref.to_string()))
        }
        _ => Err(fail(
            "review_snapshot_incomplete",
            "provider base SHA or branch is missing or invalid",
        )),
    }
}

pub fn run(
    global: &GlobalFlags,
    args: PrReviewHandoffArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let runner = default_runner();
    // The gates that read a whole pull request carry the provider call
    // ceiling and core floor (sympoies/nils-cli#4568).
    let runner = match &args.command {
        PrReviewHandoffCommand::Check(_) => runner.with_call_budget(),
        PrReviewHandoffCommand::Inspect(_) => runner.with_call_budget().without_read_fallback(),
        _ => runner,
    };
    let outcome = execute(&runner, global, args, format);
    call_budget::settle(&runner, outcome)
}

fn execute(
    runner: &DefaultRunner,
    global: &GlobalFlags,
    args: PrReviewHandoffArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let ctx = detect(
        global.provider_hint(),
        &global.remote,
        global.repo.as_deref(),
        git_remote_url,
    )?;
    if ctx.provider != Provider::GitHub {
        return Err(fail(
            "designated_review_provider_unsupported",
            "designated review requires the GitHub provider ledger",
        ));
    }
    if let PrReviewHandoffCommand::TestChanges(a) = &args.command {
        return test_integrity::preview(
            runner,
            &ctx,
            a.id,
            &a.expected_head,
            format,
            a.emit_declaration,
        );
    }
    let id = match &args.command {
        PrReviewHandoffCommand::TestChanges(_) => unreachable!("preview returned above"),
        PrReviewHandoffCommand::Assign(a) => a.id,
        PrReviewHandoffCommand::Inspect(a) => a.id,
        PrReviewHandoffCommand::Check(a) => a.id,
        PrReviewHandoffCommand::Surrender(a) => a.id,
        PrReviewHandoffCommand::Recover(a) => a.id,
    };
    let view = pr_view::compute(runner, &ctx, id)?;
    let repository = super::pr_comments::github_repo_slug_from_url(&view.url).ok_or_else(|| {
        fail(
            "review_assignment_invalid",
            "reviewable repository is missing",
        )
    })?;
    let head = view
        .head_sha
        .as_deref()
        .ok_or_else(|| fail("review_assignment_invalid", "provider head is missing"))?;
    let writing = matches!(
        args.command,
        PrReviewHandoffCommand::Assign(_)
            | PrReviewHandoffCommand::Surrender(_)
            | PrReviewHandoffCommand::Recover(_)
    );
    if writing {
        lifecycle::target(&ctx, &view, &repository, id)?;
    }
    let mut validated = None;
    if let PrReviewHandoffCommand::Check(a) = &args.command {
        require_head(head, &a.expected_head)?;
        validated = test_integrity::validate_for_check(
            runner,
            &ctx,
            id,
            head,
            view.body.as_deref().unwrap_or_default(),
        )?;
    }
    let inspecting = matches!(args.command, PrReviewHandoffCommand::Inspect(_));
    let state = if inspecting {
        pr_review::read_handoff_state_view(runner, &ctx, &repository, id)?
    } else {
        pr_review::read_review_loop_state_view(runner, &ctx, &repository, id)?
    };
    let mut chain = state.chain;
    let replay = if writing && !global.dry_run {
        lifecycle::replay(&mut chain, &args.command)
    } else {
        None
    };
    let mut status = match latest(&chain) {
        Some(h) if h.returned_reason.is_some() => "returned-to-coordinator",
        Some(_) => "awaiting-designated-review",
        None => "unassigned",
    };
    let (base, base_ref) = match &args.command {
        PrReviewHandoffCommand::Assign(_) => {
            let (sha, name) = provider_base_scope(runner, &ctx, id)?;
            (sha, Some(name))
        }
        _ => (provider_base(runner, &ctx, id)?, None),
    };
    let mut proposed = None;
    let mut sync_carry_over = None;
    let mut approval = None;
    let mut approval_evaluated = None;
    let mut approval_policy = latest(&chain)
        .map(|h| h.approval_policy)
        .unwrap_or_default();
    match &args.command {
        PrReviewHandoffCommand::TestChanges(_) => unreachable!("preview returned above"),
        PrReviewHandoffCommand::Inspect(a) => {
            if let Some(expected) = &a.expected_head {
                require_head(head, expected)?;
            }
            if let Some(h) = latest(&chain) {
                if (!a.ownership_only
                    && assignment_digest()?
                        .as_ref()
                        .is_some_and(|digest| digest != &h.reviewer_digest))
                    || a.review_author
                        .as_ref()
                        .is_some_and(|v| !v.eq_ignore_ascii_case(&h.review_author))
                {
                    return Err(fail(
                        "review_assignment_conflict",
                        "configured reviewer or author differs from the persisted handoff",
                    ));
                }
                // A surrendered assignment is released even when the provider
                // base drifted; the drift stays visible through the payload's
                // base_sha instead of the status (sympoies/nils-cli#4872).
                status = if h.surrendered {
                    "surrendered"
                } else if h.base_sha != base {
                    "review-scope-changed"
                } else if h.returned_reason.is_some() {
                    "returned-to-coordinator"
                } else {
                    "awaiting-designated-review"
                };
            }
            if a.ownership_only {
                approval_evaluated = Some(false);
                if status == "awaiting-designated-review" {
                    status = "assigned";
                }
            } else {
                sync_carry_over = recorded_carry_over(&chain, head).cloned();
                if status == "awaiting-designated-review" {
                    approval = inspection::published(
                        runner,
                        &ctx,
                        id,
                        &view.url,
                        head,
                        &chain,
                        state.handoff_created_at.as_deref(),
                    )?;
                    if approval.is_some() {
                        status = "reviewed";
                    }
                }
            }
        }
        PrReviewHandoffCommand::Check(a) => {
            require_head(head, &a.expected_head)?;
            if latest(&chain).is_none() && assignment_digest()?.is_none() {
                return Err(fail(
                    "review_assignment_missing",
                    "no designated reviewer handoff exists",
                ));
            }
            let admission = admit_published(
                runner,
                &ctx,
                id,
                &view.url,
                head,
                &chain,
                (state.handoff_created_at.as_deref(), None, validated),
            )?;
            approval_policy = approval_policy.requiring(a.approval_policy);
            admission.require_policy(approval_policy)?;
            approval = admission.approval;
            let carry = admission.sync_carry_over;
            if let Some(c) = &carry
                && recorded_carry_over(&chain, head) != Some(c)
                && !global.dry_run
            {
                chain = pr_review::append_review_state_payload(
                    runner,
                    &ctx,
                    pr_review::ReviewStateAppend {
                        repository: &repository,
                        number: id,
                        expected_head: head,
                        expected_tip: chain.tip_digest.as_deref(),
                        payload: review_state::ReviewStatePayload::ReviewSyncCarryOver {
                            carry_over: c.clone(),
                        },
                        visible_outcome: None,
                        handoff_guard: None,
                    },
                )?
                .chain;
            }
            sync_carry_over = carry;
            status = "reviewed";
        }
        PrReviewHandoffCommand::Assign(a) => {
            require_head(head, &a.expected_head)?;
            require_tip(chain.tip_digest.as_deref(), &a.expected_state)?;
            let coordinator = actor_digest()?;
            if latest(&chain).is_some_and(|h| h.coordinator_digest != coordinator) {
                return Err(fail(
                    "review_writer_conflict",
                    "only the handoff coordinator may reassign review ownership",
                ));
            }
            if a.base_sha != base {
                return Err(fail(
                    "review_scope_changed",
                    "handoff base differs from the provider base",
                ));
            }
            if !valid_sha(&a.base_sha)
                || a.review_author.is_empty()
                || a.review_author.len() > 128
                || !a
                    .review_author
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_[].".contains(&c))
            {
                return Err(fail(
                    "review_assignment_invalid",
                    "base SHA or public review author is invalid",
                ));
            }
            let generation = latest(&chain)
                .map(|h| h.assignment_generation)
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| {
                    fail(
                        "review_assignment_invalid",
                        "assignment generation overflow",
                    )
                })?;
            require_canonical_session_uuid(&a.reviewer_session)?;
            let reviewer = session_digest(&a.reviewer_session)?;
            if reviewer == coordinator {
                return Err(fail(
                    "review_assignment_invalid",
                    "designated reviewer must be a different session from the worker",
                ));
            }
            let next = ReviewHandoff {
                approval_policy: a.approval_policy.unwrap_or(approval_policy),
                coordinator_digest: coordinator,
                reviewer_digest: reviewer,
                review_author: a.review_author.clone(),
                base_sha: a.base_sha.clone(),
                assigned_head: head.to_string(),
                returned_reason: None,
                assignment_generation: generation,
                surrendered: false,
                coordinator_transfer: None,
                base_ref: base_ref.clone().ok_or_else(|| {
                    fail(
                        "review_assignment_invalid",
                        "assignment must record the provider base_ref",
                    )
                })?,
            };
            if latest(&chain).is_some_and(|h| {
                !h.surrendered && h.returned_reason.is_none() && !valid_scope_refresh(h, &next)
            }) {
                return Err(fail(
                    "review_handover_required",
                    "ordinary reassignment requires reviewer-owned surrender",
                ));
            }
            proposed = Some(next);
        }
        PrReviewHandoffCommand::Surrender(a) => {
            let handoff = latest(&chain)
                .ok_or_else(|| fail("review_assignment_missing", "no handoff to surrender"))?;
            let unobserved_head_advance = head != a.expected_head
                && handoff.assigned_head == a.expected_head
                && owned_state(&chain).is_none();
            if !unobserved_head_advance {
                require_head(head, &a.expected_head)?;
            }
            require_tip(chain.tip_digest.as_deref(), &a.expected_state)?;
            surrender::require_reviewer(&chain)?;
            let mut h = handoff.clone();
            if unobserved_head_advance {
                h.assigned_head = head.to_string();
            }
            h.surrendered = true;
            proposed = Some(h);
        }
        PrReviewHandoffCommand::Recover(a) => {
            require_head(head, &a.expected_head)?;
            require_tip(chain.tip_digest.as_deref(), &a.expected_state)?;
            let mut h = latest(&chain)
                .cloned()
                .ok_or_else(|| fail("review_assignment_missing", "no handoff to recover"))?;
            let actor = actor_digest()?;
            h.coordinator_transfer = None;
            if a.reason == "coordinator-retired" {
                if a.base_sha.as_deref() != Some(base.as_str()) {
                    return Err(fail(
                        "review_scope_changed",
                        "takeover base differs from the provider base",
                    ));
                }
                let (supervisors, stale_after) = trusted_supervisor_policy(
                    &repository,
                    ctx.provider,
                    &ctx.host,
                    &base,
                    head,
                    &view.base,
                    &global.remote,
                )?;
                let supervisor_attestation = require_supervisor(&supervisors, &actor)?;
                if let Some(coordinator_selector) = a.coordinator_session.as_deref() {
                    require_canonical_session_uuid(coordinator_selector)?;
                    if session_digest(coordinator_selector)? != h.coordinator_digest {
                        return Err(fail(
                            "review_assignment_conflict",
                            "coordinator selector differs from the recorded coordinator",
                        ));
                    }
                }
                if actor == h.coordinator_digest || actor == h.reviewer_digest {
                    return Err(fail(
                        "review_writer_conflict",
                        "takeover requires a distinct successor coordinator",
                    ));
                }
                let source = a
                    .coordinator_session
                    .as_deref()
                    .and_then(|s| s.split_once('@'))
                    .map(|(_, machine)| {
                        if machine.is_empty() || machine.len() > 128 || machine.contains('@') {
                            return Err(fail(
                                "review_assignment_invalid",
                                "coordinator lifecycle source is invalid",
                            ));
                        }
                        Ok(review_state::sha256_digest(machine.as_bytes()))
                    })
                    .transpose()?;
                if a.board_row_aged_out && source.is_none() {
                    return Err(fail(
                        "review_assignment_invalid",
                        "--board-row-aged-out requires --coordinator-session <id>@<machine>",
                    ));
                }
                let attested_at = a.board_row_aged_out.then(|| {
                    lifecycle::attested_at(replay.as_ref())
                        .unwrap_or_else(|| jiff::Timestamp::now().to_string())
                });
                let retirement_evidence = prove_coordinator_retired(
                    &h,
                    source.as_deref(),
                    stale_after,
                    attested_at.as_deref(),
                )?;
                h.coordinator_transfer = Some(CoordinatorTransfer {
                    old_coordinator_digest: h.coordinator_digest.clone(),
                    new_coordinator_digest: actor.clone(),
                    lifecycle_source_digest: retirement_evidence.machine_digest.clone(),
                    reason: a.reason.clone(),
                    supervisor_digest: Some(actor.clone()),
                    supervisor_attestation,
                    retirement_evidence: Some(retirement_evidence),
                });
                h.coordinator_digest = actor;
                h.base_sha = base.clone();
                h.assigned_head = head.to_string();
                h.base_ref = view.base.clone();
            } else {
                if a.coordinator_session.is_some() || a.base_sha.is_some() || a.board_row_aged_out {
                    return Err(fail(
                        "review_assignment_invalid",
                        "takeover selectors require coordinator-retired",
                    ));
                }
                if actor != h.coordinator_digest {
                    return Err(fail(
                        "review_writer_conflict",
                        "only the handoff coordinator may explicitly revoke review ownership",
                    ));
                }
            }
            h.assignment_generation = h.assignment_generation.checked_add(1).ok_or_else(|| {
                fail(
                    "review_assignment_invalid",
                    "assignment generation overflow",
                )
            })?;
            h.returned_reason = Some(a.reason.clone());
            h.surrendered = false;
            h.base_sha = base.clone();
            h.assigned_head = head.to_string();
            proposed = Some(h);
        }
    }
    let mut handoff_created_at = state.handoff_created_at;
    let mut handoff_digest = latest_handoff_digest(&chain).map(str::to_owned);
    if let Some(handoff) = &proposed {
        validate_handoff(handoff)?;
        status = if handoff.returned_reason.is_some() {
            "returned-to-coordinator"
        } else if handoff.surrendered {
            "surrendered"
        } else {
            "awaiting-designated-review"
        };
        let record = review_state::ReviewStateRecord::new(
            &repository,
            id,
            head,
            chain.records.len() as u64,
            chain.tip_digest.clone(),
            review_state::ReviewStatePayload::ReviewHandoff {
                handoff: handoff.clone(),
            },
        )?;
        let guard = lifecycle::Guard::prepare(
            &chain,
            &record,
            &state.viewer_login,
            base_ref.as_deref().unwrap_or(&view.base),
            &global.remote,
        )?;
        approval_policy = handoff.approval_policy;
        handoff_digest = Some(record.record_digest.clone());
        if let Some(replay) = replay {
            ensure_handoff_append(&chain, handoff, &ctx, &global.remote)?;
            guard.confirm(&chain, &replay.event)?;
            handoff_created_at = state.created_at.get(&record.record_digest).cloned();
            chain.tip_digest = replay.tip;
        } else if global.dry_run {
            handoff_created_at = None;
        } else {
            let result = pr_review::append_review_state_payload(
                runner,
                &ctx,
                pr_review::ReviewStateAppend {
                    repository: &repository,
                    number: id,
                    expected_head: head,
                    expected_tip: chain.tip_digest.as_deref(),
                    payload: record.payload,
                    visible_outcome: None,
                    handoff_guard: Some(&guard),
                },
            )?;
            handoff_created_at = result.handoff_created_at;
            chain = result.chain;
        }
    }
    let handoff_created_at = if writing {
        handoff_created_at
            .and_then(|at| at.parse::<jiff::Timestamp>().ok())
            .map(|at| at.to_string())
    } else {
        handoff_created_at.filter(|at| !at.is_empty())
    };
    let payload = HandoffPayload {
        provider: ctx.provider.as_str(),
        number: id,
        url: view.url,
        head_sha: head.to_string(),
        base_sha: base,
        handoff_digest,
        handoff_created_at_reason: (writing && handoff_created_at.is_none()).then_some(
            if global.dry_run {
                "dry_run"
            } else {
                "unavailable"
            },
        ),
        handoff_created_at: (writing || inspecting).then_some(handoff_created_at),
        ignored_stale_records: chain.ignored_stale_records.clone(),
        state_tip_digest: chain.tip_digest.clone(),
        handoff: proposed.or_else(|| latest(&chain).cloned()),
        publisher_provenance: inspecting.then_some(state.publisher_provenance).flatten(),
        sync_carry_over,
        status,
        approval_policy,
        approval_evaluated,
        approval,
    };
    let payload = call_budget::settle(runner, Ok(payload))?;
    Ok(emit_success(schema(), payload, format, |p| {
        if let Some(approval) = &p.approval {
            println!("{} ({}): {}", p.status, approval.state.as_str(), p.url);
        } else {
            println!("{}: {}", p.status, p.url);
        }
    }))
}

fn valid_base_ref(s: &str) -> bool {
    !s.is_empty() && s.len() <= 255 && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}
fn valid_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|c| c.is_ascii_hexdigit())
}
fn require_head(actual: &str, expected: &str) -> Result<(), ForgeError> {
    if !valid_sha(expected) || actual != expected {
        return Err(fail(
            "review_state_conflict",
            "provider head differs from the handoff head",
        ));
    }
    Ok(())
}
fn require_tip(actual: Option<&str>, expected: &str) -> Result<(), ForgeError> {
    if actual
        != if expected == "none" {
            None
        } else {
            Some(expected)
        }
    {
        return Err(fail(
            "review_state_conflict",
            "ledger tip differs from the explicit handoff tip",
        ));
    }
    Ok(())
}

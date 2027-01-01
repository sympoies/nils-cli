use super::*;
use sha2::{Digest, Sha256};

pub(crate) const SCHEMA_VERSION: &str = "agent-session.session-maintenance.v1";
pub(crate) const SCHEMA_VERSION_V2: &str = "agent-session.session-maintenance.v2";
const MAINTENANCE_LOCK_TIMEOUT: Duration = Duration::from_millis(500);
const MAINTENANCE_TMUX_STATUS_TIMEOUT: Duration = Duration::from_secs(1);

/// Maintenance contract version negotiated with the client.
///
/// v1 must never gain an action ID. Its clients reject unknown actions outright
/// rather than degrading, so adding one to a v1 payload would break them
/// instead of being ignored. New recovery actions are therefore advertised only
/// on v2, and a v1 client keeps receiving a valid v1 preview. Unknown version
/// strings fail deserialization, so version skew fails closed.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) enum MaintenanceContract {
    #[default]
    #[serde(rename = "agent-session.session-maintenance.v1")]
    V1,
    #[serde(rename = "agent-session.session-maintenance.v2")]
    V2,
}

impl MaintenanceContract {
    fn as_str(self) -> &'static str {
        match self {
            Self::V1 => SCHEMA_VERSION,
            Self::V2 => SCHEMA_VERSION_V2,
        }
    }

    /// Whether this contract may advertise and accept record-only removal.
    fn supports_record_only_removal(self) -> bool {
        matches!(self, Self::V2)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MaintenanceOperation {
    Resume,
    Delete,
    Attach,
    Inspect,
}

impl MaintenanceOperation {
    fn as_str(self) -> &'static str {
        match self {
            Self::Resume => "resume",
            Self::Delete => "delete",
            Self::Attach => "attach",
            Self::Inspect => "inspect",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MaintenanceActionId {
    RetryResume,
    RetryDelete,
    RetryAttach,
    Inspect,
    TerminateRuntimeThenResume,
    TerminateRuntimeThenDelete,
    /// Last-resort record-only removal. Advertised on v2 only.
    RemoveConsoleRecord,
}

impl MaintenanceActionId {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::RetryResume => "retry_resume",
            Self::RetryDelete => "retry_delete",
            Self::RetryAttach => "retry_attach",
            Self::Inspect => "inspect",
            Self::TerminateRuntimeThenResume => "terminate_runtime_then_resume",
            Self::TerminateRuntimeThenDelete => "terminate_runtime_then_delete",
            Self::RemoveConsoleRecord => "remove_console_record",
        }
    }

    fn destructive(self) -> bool {
        matches!(
            self,
            Self::RetryDelete
                | Self::TerminateRuntimeThenResume
                | Self::TerminateRuntimeThenDelete
                | Self::RemoveConsoleRecord
        )
    }

    pub(crate) fn mutates_session_state(self) -> bool {
        !matches!(self, Self::RetryAttach | Self::Inspect)
    }

    /// Whether this action signals a process or tmux runtime.
    ///
    /// Record-only removal deliberately signals nothing, so it must never claim
    /// a runtime was stopped.
    fn terminates_runtime(self) -> bool {
        matches!(
            self,
            Self::RetryDelete | Self::TerminateRuntimeThenResume | Self::TerminateRuntimeThenDelete
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MaintenanceIssue {
    kind: &'static str,
    operation: &'static str,
    retryable: bool,
    preserves_session_metadata: bool,
    message: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MaintenanceBoundary {
    kind: &'static str,
    safe_process_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MaintenancePreservation {
    session_metadata_retained_until_success: bool,
    provider_conversation_retained: bool,
    destructive_scope: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MaintenanceActionView {
    id: MaintenanceActionId,
    label: &'static str,
    destructive: bool,
    requires_confirmation: bool,
    preserves_session_metadata: bool,
    /// Whether the action signals the recorded runtime.
    ///
    /// Absent means the v1 default: the action treats the recorded runtime the
    /// way it always has. `Some(false)` is an explicit promise that nothing is
    /// signaled, so the UI must not imply termination. Keeping this optional is
    /// what leaves every v1 action payload byte-identical.
    #[serde(skip_serializing_if = "Option::is_none")]
    terminates_runtime: Option<bool>,
    /// Set when the action may leave an unverified process alive. The
    /// confirmation copy has to say so before the record is removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    may_leave_runtime_running: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct SessionMaintenancePreview {
    schema_version: &'static str,
    session_id: String,
    operation: MaintenanceOperation,
    state: &'static str,
    pub(crate) session_incarnation: Option<String>,
    pub(crate) session_generation: Option<u64>,
    issue: Option<MaintenanceIssue>,
    boundary: MaintenanceBoundary,
    preservation: MaintenancePreservation,
    actions: Vec<MaintenanceActionView>,
    pub(crate) preview_digest: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MaintenanceActionRequest {
    pub(crate) request_id: Option<String>,
    /// Contract the client is speaking. Absent means v1, so existing clients
    /// keep working unchanged; an unrecognized version fails deserialization.
    #[serde(default)]
    pub(crate) schema_version: MaintenanceContract,
    pub(crate) operation: MaintenanceOperation,
    pub(crate) action: MaintenanceActionId,
    pub(crate) expected_session_incarnation: Option<String>,
    pub(crate) expected_session_generation: Option<u64>,
    pub(crate) expected_preview_digest: String,
    #[serde(default)]
    pub(crate) confirmed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MaintenanceActionResult {
    schema_version: &'static str,
    session_id: String,
    operation: MaintenanceOperation,
    action: MaintenanceActionId,
    outcome: &'static str,
    session_incarnation: Option<String>,
    session_generation: Option<u64>,
    status: &'static str,
    cleanup_pending: bool,
    /// The conversation that the previous runtime showed and a resume did not
    /// open.
    #[serde(skip_serializing_if = "Option::is_none")]
    conversation_not_opened: Option<crate::conversation::unfollowed::NotOpened>,
    #[serde(skip)]
    deleted_registry_fence: Option<SessionRegistryFence>,
}

impl MaintenanceActionResult {
    pub(crate) fn deleted_registry_fence(&self) -> Option<&SessionRegistryFence> {
        self.deleted_registry_fence.as_ref()
    }
}

struct PreviewAssessment {
    state: &'static str,
    runtime_status: &'static str,
    issue_kind: Option<&'static str>,
    issue_message: Option<&'static str>,
    retryable: bool,
    boundary_kind: &'static str,
    safe_process_count: usize,
    repairable_identity: Option<TmuxRuntimeIdentity>,
    digest_identities: Vec<TmuxRuntimeIdentity>,
    /// The evidence class permits record-only removal if the exact managed tmux
    /// target is also proven absent. Confirmed separately in `preview_locked`.
    record_only_candidate: bool,
}

struct PreparedPreview {
    view: SessionMaintenancePreview,
    assessment: PreviewAssessment,
    record_only_removable: bool,
}

pub(crate) fn preview(
    context: &CliContext,
    id: &str,
    tmux_bin: &Path,
    operation: MaintenanceOperation,
    contract: MaintenanceContract,
) -> Result<SessionMaintenancePreview, CliError> {
    preview_inner(context, id, tmux_bin, operation, contract)
        .map_err(|error| sanitize_maintenance_error(id, operation, error))
}

fn preview_inner(
    context: &CliContext,
    id: &str,
    tmux_bin: &Path,
    operation: MaintenanceOperation,
    contract: MaintenanceContract,
) -> Result<SessionMaintenancePreview, CliError> {
    let observed = load_session_record(context, id)?;
    let canonical_id = observed.id.clone();
    let _record_lock = acquire_maintenance_lock(context, &canonical_id, operation)?;
    let record = load_session_record(context, &canonical_id)?;
    ensure_same_session_identity(&observed, &record)?;
    preview_locked(context, &record, tmux_bin, operation, contract).map(|prepared| prepared.view)
}

/// Prove the exact managed tmux target is absent.
///
/// Record-only removal may only be offered when nothing is left to signal, so
/// absence must be established from the daemon's own exact-target probe rather
/// than inferred from a status string. Any probe error keeps the answer `false`.
fn exact_tmux_target_is_absent(
    context: &CliContext,
    record: &SessionRecord,
    tmux_bin: &Path,
) -> bool {
    matches!(
        capture_tmux_runtime_identity(context, record, tmux_bin, DELETE_TERMINATION_PROBE_TIMEOUT),
        Ok(TmuxRuntimeProbe::Stopped)
    )
}

fn preview_locked(
    context: &CliContext,
    record: &SessionRecord,
    tmux_bin: &Path,
    operation: MaintenanceOperation,
    contract: MaintenanceContract,
) -> Result<PreparedPreview, CliError> {
    let assessment = assess(record, tmux_bin, operation)?;
    // Record-only removal is a last resort: it needs both an evidence class
    // with no safe signal boundary and proof that the exact managed tmux target
    // is gone, so nothing is left that a signal could legitimately reach.
    let record_only_removable = contract.supports_record_only_removal()
        && operation == MaintenanceOperation::Delete
        && assessment.record_only_candidate
        && exact_tmux_target_is_absent(context, record, tmux_bin);
    let mut actions = actions_for(
        operation,
        assessment.state == "repairable",
        record_only_removable,
    );
    if is_retired_external_runtime(record) {
        actions.retain(|action| !action.destructive);
    }
    let session_incarnation = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.clone())
        .filter(|launch_id| !launch_id.is_empty());
    let session_generation = record.runtime.as_ref().map(|runtime| runtime.generation);
    let issue = assessment.issue_kind.map(|kind| MaintenanceIssue {
        kind,
        operation: operation.as_str(),
        retryable: assessment.retryable,
        preserves_session_metadata: true,
        message: assessment
            .issue_message
            .unwrap_or("maintenance is required"),
    });
    let preview_digest = preview_digest(
        record,
        operation,
        assessment.state,
        assessment.issue_kind,
        assessment.boundary_kind,
        assessment.safe_process_count,
        &assessment.digest_identities,
        contract,
        record_only_removable,
    )?;
    let view = SessionMaintenancePreview {
        schema_version: contract.as_str(),
        session_id: record.id.clone(),
        operation,
        state: assessment.state,
        session_incarnation,
        session_generation,
        issue,
        boundary: MaintenanceBoundary {
            kind: assessment.boundary_kind,
            safe_process_count: assessment.safe_process_count,
        },
        preservation: MaintenancePreservation {
            session_metadata_retained_until_success: true,
            provider_conversation_retained: true,
            // Still the ceiling for anything this preview can signal. The
            // record-only caveat is per-action, because the same preview also
            // offers retry_delete, which does terminate.
            destructive_scope: "verified_recorded_runtime_only",
        },
        actions,
        preview_digest,
    };
    Ok(PreparedPreview {
        view,
        assessment,
        record_only_removable,
    })
}

fn assess(
    record: &SessionRecord,
    tmux_bin: &Path,
    operation: MaintenanceOperation,
) -> Result<PreviewAssessment, CliError> {
    if is_retired_external_runtime(record) {
        let mut assessment = blocked_assessment(
            "runtime_identity_unavailable",
            "the recorded runtime cannot be safely managed by this release",
            "unknown",
            "unknown",
            0,
            Vec::new(),
        );
        assessment.record_only_candidate = false;
        return Ok(assessment);
    }
    let status = if recorded_runtime_is_from_prior_boot(record) {
        "stopped".to_string()
    } else {
        live_status_with_timeout(
            tmux_bin,
            &record.tmux_session,
            MAINTENANCE_TMUX_STATUS_TIMEOUT,
        )
    };
    match status.as_str() {
        "running" => {
            return Ok(PreviewAssessment {
                state: "healthy",
                runtime_status: "running",
                issue_kind: None,
                issue_message: None,
                retryable: true,
                boundary_kind: "tmux_session",
                safe_process_count: 0,
                repairable_identity: None,
                digest_identities: Vec::new(),
                // A live tmux session is exactly what ordinary deletion can
                // terminate, so there is nothing to fall back from.
                record_only_candidate: false,
            });
        }
        "unknown" => {
            return Ok(blocked_assessment(
                "unknown",
                "session status could not be verified",
                "unknown",
                "unknown",
                0,
                Vec::new(),
            ));
        }
        _ => {}
    }

    let identity = persisted_tmux_runtime_identity(record)
        .map_err(|reason| maintenance_failure_error(record, reason, operation))?;
    let prior_identities = persisted_prior_tmux_runtime_identities(record)
        .map_err(|reason| maintenance_failure_error(record, reason, operation))?;
    if identity.is_none() && runtime_is_proven_never_launched(record) && prior_identities.is_empty()
    {
        if startup_projection(record).is_some_and(|startup| startup.state == "failed") {
            return Ok(startup_failed_assessment(Vec::new()));
        }
        return Ok(PreviewAssessment {
            state: "healthy",
            runtime_status: "stopped",
            issue_kind: None,
            issue_message: None,
            retryable: true,
            boundary_kind: "none",
            safe_process_count: 0,
            repairable_identity: None,
            digest_identities: Vec::new(),
            // Proven never launched: ordinary deletion already succeeds.
            record_only_candidate: false,
        });
    }
    let Some(identity) = identity else {
        return Ok(blocked_assessment(
            "runtime_identity_unavailable",
            "the recorded runtime identity is unavailable",
            "stopped",
            "unknown",
            0,
            prior_identities,
        ));
    };
    if prior_identities
        .iter()
        .any(|prior| !prior.same_runtime_target(&identity))
    {
        let mut identities = vec![identity];
        identities.extend(prior_identities);
        return Ok(blocked_assessment(
            "runtime_identity_changed",
            "the recorded runtime identity changed",
            "stopped",
            "unknown",
            0,
            identities,
        ));
    }

    let mut identities = vec![identity.clone()];
    identities.extend(prior_identities.iter().cloned());
    let statuses = identities
        .iter()
        .map(process_runtime_status)
        .collect::<Vec<_>>();
    let mut running = identities
        .iter()
        .zip(&statuses)
        .filter(|(_, status)| **status == ProcessGroupStatus::Running)
        .map(|(identity, _)| identity.clone())
        .collect::<Vec<_>>();
    if statuses.contains(&ProcessGroupStatus::Unknown) {
        return Ok(blocked_assessment(
            "runtime_identity_unavailable",
            "the recorded process boundary liveness probe was unavailable",
            "stopped",
            "unknown",
            0,
            identities,
        ));
    }
    if running.is_empty() {
        // A restarted tmux server can reuse an older numeric selector for an
        // unrelated session. All prior identities share this tmux target and
        // their process boundaries were checked above. Match ordinary retry's
        // stopped verifier before claiming healthy: the exact managed name
        // must be absent as well as every recorded process boundary stopped.
        if let Err(reason) =
            verify_stopped_tmux_runtime(tmux_bin, &record.tmux_session, &identity, Duration::ZERO)
        {
            return Ok(blocked_assessment(
                "runtime_identity_unavailable",
                reason.message(),
                "stopped",
                "none",
                0,
                identities,
            ));
        }
        if startup_projection(record).is_some_and(|startup| startup.state == "failed") {
            return Ok(startup_failed_assessment(identities));
        }
        return Ok(PreviewAssessment {
            state: "healthy",
            runtime_status: "stopped",
            issue_kind: None,
            issue_message: None,
            retryable: true,
            boundary_kind: "none",
            safe_process_count: 0,
            repairable_identity: None,
            digest_identities: identities,
            // Every recorded boundary verified stopped: nothing is stranded.
            record_only_candidate: false,
        });
    }
    if running.len() != 1 || running[0] != identity {
        return Ok(blocked_assessment(
            "runtime_identity_changed",
            "more than one recorded runtime boundary remains live",
            "stopped",
            "unknown",
            running.len(),
            identities,
        ));
    }

    let live_identity = running.pop().expect("one live identity");
    let (boundary_kind, safe_process_count, repairable_identity) =
        assess_repairable_boundary(&live_identity);
    if let Some(repairable) = repairable_identity.as_ref() {
        identities[0] = repairable.clone();
    }
    let repairable = repairable_identity.is_some()
        && matches!(
            operation,
            MaintenanceOperation::Resume | MaintenanceOperation::Delete
        );
    // Without a repairable identity the boundary is live but not safely
    // terminable, and retrying deletion just repeats the same fail-closed
    // check. That is the retry-only dead end record-only removal exists for.
    let record_only_candidate = repairable_identity.is_none();
    Ok(PreviewAssessment {
        state: if repairable { "repairable" } else { "blocked" },
        runtime_status: "stopped",
        issue_kind: Some("process_boundary_live"),
        issue_message: Some("the recorded runtime process boundary is still live"),
        retryable: true,
        boundary_kind,
        safe_process_count,
        repairable_identity,
        digest_identities: identities,
        record_only_candidate,
    })
}

fn startup_failed_assessment(digest_identities: Vec<TmuxRuntimeIdentity>) -> PreviewAssessment {
    PreviewAssessment {
        state: "blocked",
        runtime_status: "stopped",
        issue_kind: Some("startup_failed"),
        issue_message: Some("the last runtime startup failed"),
        retryable: true,
        boundary_kind: "none",
        safe_process_count: 0,
        repairable_identity: None,
        digest_identities,
        // No boundary was ever established, so ordinary deletion applies.
        record_only_candidate: false,
    }
}

fn assess_repairable_boundary(
    _identity: &TmuxRuntimeIdentity,
) -> (&'static str, usize, Option<TmuxRuntimeIdentity>) {
    #[cfg(target_os = "linux")]
    if _identity.control_group.is_some()
        && let Ok(pinned_runtime) =
            runtime_teardown::split_scope::prepare_process_runtime(_identity, false)
    {
        let current_members = process_runtime_identities(&pinned_runtime);
        let count = current_members.len().max(1);
        let mut repairable = _identity.clone();
        repairable.control_group_members = current_members;
        release_process_runtime(Some(pinned_runtime));
        return ("managed_scope", count, Some(repairable));
    }
    ("process_group", 1, None)
}

fn blocked_assessment(
    issue_kind: &'static str,
    issue_message: &'static str,
    runtime_status: &'static str,
    boundary_kind: &'static str,
    safe_process_count: usize,
    digest_identities: Vec<TmuxRuntimeIdentity>,
) -> PreviewAssessment {
    PreviewAssessment {
        state: "blocked",
        runtime_status,
        issue_kind: Some(issue_kind),
        issue_message: Some(issue_message),
        retryable: matches!(
            issue_kind,
            "process_boundary_live" | "session_still_running"
        ),
        boundary_kind,
        safe_process_count,
        repairable_identity: None,
        digest_identities,
        // Only evidence classes that genuinely have no reachable signal
        // boundary qualify. A changed runtime identity must keep blocking every
        // destructive action, and an unverifiable status cannot prove absence,
        // so neither is a candidate.
        record_only_candidate: matches!(
            issue_kind,
            "runtime_identity_unavailable" | "process_boundary_live"
        ),
    }
}

fn actions_for(
    operation: MaintenanceOperation,
    repairable: bool,
    record_only_removable: bool,
) -> Vec<MaintenanceActionView> {
    let retry = match operation {
        MaintenanceOperation::Resume => MaintenanceActionId::RetryResume,
        MaintenanceOperation::Delete => MaintenanceActionId::RetryDelete,
        MaintenanceOperation::Attach => MaintenanceActionId::RetryAttach,
        MaintenanceOperation::Inspect => MaintenanceActionId::Inspect,
    };
    let mut actions = vec![action_view(retry)];
    if repairable {
        actions.push(action_view(match operation {
            MaintenanceOperation::Resume => MaintenanceActionId::TerminateRuntimeThenResume,
            MaintenanceOperation::Delete => MaintenanceActionId::TerminateRuntimeThenDelete,
            MaintenanceOperation::Attach | MaintenanceOperation::Inspect => unreachable!(),
        }));
    }
    // Listed last: it is the fallback offered when no signal boundary can be
    // established, never a peer of the actions that do terminate.
    if record_only_removable {
        actions.push(action_view(MaintenanceActionId::RemoveConsoleRecord));
    }
    actions
}

fn action_view(id: MaintenanceActionId) -> MaintenanceActionView {
    let (label, preserves_session_metadata) = match id {
        MaintenanceActionId::RetryResume => ("Retry resume", true),
        MaintenanceActionId::RetryDelete => ("Retry delete", false),
        MaintenanceActionId::RetryAttach => ("Retry attach", true),
        MaintenanceActionId::Inspect => ("Inspect", true),
        MaintenanceActionId::TerminateRuntimeThenResume => {
            ("Terminate recorded runtime, then resume", true)
        }
        MaintenanceActionId::TerminateRuntimeThenDelete => {
            ("Terminate recorded runtime, then delete", false)
        }
        // Deliberately never says "force kill" or "force delete": it stops
        // nothing, and naming it that way would misrepresent the guarantee.
        MaintenanceActionId::RemoveConsoleRecord => ("Remove from Console only", false),
    };
    let record_only = id == MaintenanceActionId::RemoveConsoleRecord;
    MaintenanceActionView {
        id,
        label,
        destructive: id.destructive(),
        requires_confirmation: id.destructive(),
        preserves_session_metadata,
        terminates_runtime: record_only.then_some(id.terminates_runtime()),
        may_leave_runtime_running: record_only.then_some(true),
    }
}

#[allow(clippy::too_many_arguments)]
fn preview_digest(
    record: &SessionRecord,
    operation: MaintenanceOperation,
    state: &str,
    issue_kind: Option<&str>,
    boundary_kind: &str,
    safe_process_count: usize,
    identities: &[TmuxRuntimeIdentity],
    contract: MaintenanceContract,
    record_only_removable: bool,
) -> Result<String, CliError> {
    // The domain is the negotiated contract, so a v1 digest can never authorize
    // a v2-only action and vice versa.
    let mut digest_subject = json!({
        "domain": contract.as_str(),
        "session_id": record.id,
        "session_created_at": record.created_at,
        "session_incarnation": record.runtime.as_ref().map(|runtime| runtime.launch_id.as_str()),
        "session_generation": record.runtime.as_ref().map(|runtime| runtime.generation),
        "operation": operation.as_str(),
        "state": state,
        "issue_kind": issue_kind,
        "boundary_kind": boundary_kind,
        "safe_process_count": safe_process_count,
        "identities": identities,
    });
    // Bound only into v2 digests. v1 can never advertise record-only removal, so
    // omitting it there keeps already-published v1 digests byte-identical.
    if contract.supports_record_only_removal()
        && let Some(subject) = digest_subject.as_object_mut()
    {
        subject.insert(
            "record_only_removable".to_string(),
            Value::Bool(record_only_removable),
        );
    }
    let encoded = serde_json::to_vec(&digest_subject).map_err(|_| {
        CliError::runtime(
            "maintenance-preview-failed",
            "maintenance preview could not be encoded",
            Some(json!({ "id": record.id })),
        )
    })?;
    let mut digest = Sha256::new();
    digest.update(encoded);
    Ok(format!("sha256:{}", hex_digest(digest.finalize())))
}

fn hex_digest(bytes: impl AsRef<[u8]>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = bytes.as_ref();
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

pub(crate) fn execute_with_resume_guard(
    context: &CliContext,
    id: &str,
    tmux_bin: &Path,
    request: MaintenanceActionRequest,
    resume_guard: impl Fn(&SessionRecord) -> Result<(), CliError>,
) -> Result<MaintenanceActionResult, CliError> {
    let operation = request.operation;
    use crate::lifecycle::writer::close;
    let _scope = if request.action.destructive() {
        Some(close::enter(
            context,
            id,
            request.request_id.as_deref(),
            true,
            close::Options {
                incarnation: request.expected_session_incarnation.as_deref(),
                tmux: Some(tmux_bin),
                maintenance: Some((
                    request.action.as_str(),
                    &request.expected_preview_digest,
                    request.expected_session_generation,
                )),
                ..Default::default()
            },
        )?)
    } else {
        None
    };
    execute_inner(context, id, tmux_bin, request, &resume_guard)
        .map_err(|error| sanitize_maintenance_error(id, operation, error))
}

fn execute_inner(
    context: &CliContext,
    id: &str,
    tmux_bin: &Path,
    request: MaintenanceActionRequest,
    resume_guard: &impl Fn(&SessionRecord) -> Result<(), CliError>,
) -> Result<MaintenanceActionResult, CliError> {
    use crate::lifecycle::writer::close;
    let requested_operation = request.operation;
    let contract = request.schema_version;
    validate_action_pair(requested_operation, request.action, contract)?;
    validate_digest(&request.expected_preview_digest)?;
    if request.action.destructive() && !request.confirmed {
        return Err(CliError::data(
            "maintenance-confirmation-required",
            "destructive maintenance action requires explicit confirmation",
            Some(json!({
                "operation": requested_operation.as_str(),
                "action": request.action.as_str(),
            })),
        ));
    }
    let observed = load_session_record(context, id)?;
    let canonical_id = observed.id.clone();
    let _record_lock = acquire_maintenance_lock(context, &canonical_id, requested_operation)?;
    let mut record = load_session_record(context, &canonical_id)?;
    ensure_same_session_identity(&observed, &record)?;
    if request.action.destructive() {
        crate::coordination::handover::participant::unreserved(context, &record.id)?;
        ensure_session_deletion_supported(&record)?;
    }
    let prepared = preview_locked(context, &record, tmux_bin, request.operation, contract)?;
    let prepared_runtime_status = prepared.assessment.runtime_status;
    let preview = &prepared.view;
    if preview.session_incarnation != request.expected_session_incarnation
        || preview.session_generation != request.expected_session_generation
        || preview.preview_digest != request.expected_preview_digest
    {
        return Err(stale_preview_error(&record));
    }
    // Re-derived under the lock: the record must still have no reachable signal
    // boundary right now, not merely when the preview was taken.
    if request.action == MaintenanceActionId::RemoveConsoleRecord && !prepared.record_only_removable
    {
        return Err(stale_preview_error(&record));
    }

    if request.action.mutates_session_state() {
        crate::ensure_session_lifecycle_mutation_allowed(context, &record)?;
    }

    if matches!(
        request.action,
        MaintenanceActionId::RetryResume | MaintenanceActionId::TerminateRuntimeThenResume
    ) {
        crate::admission::check_relaunch(context, &record)?;
        resume_guard(&record)?;
    }

    if matches!(
        request.action,
        MaintenanceActionId::TerminateRuntimeThenResume
            | MaintenanceActionId::TerminateRuntimeThenDelete
    ) {
        if preview.state != "repairable" {
            return Err(stale_preview_error(&record));
        }
        let expected_identity = prepared
            .assessment
            .repairable_identity
            .ok_or_else(|| stale_preview_error(&record))?;
        crate::lifecycle::writer::close::freeze(context, &record)?;
        terminate_orphaned_runtime_locked(
            context,
            &mut record,
            tmux_bin,
            &expected_identity,
            request.operation,
        )?;
        if request.action == MaintenanceActionId::TerminateRuntimeThenResume {
            close::terminated(context, &record)?;
        }
    }

    match request.action {
        MaintenanceActionId::RemoveConsoleRecord => {
            let resolved = resolve_session_record_path(context, &canonical_id)?;
            validate_record_id(&record, &resolved.expected_id, &resolved.record_path)?;
            // Deliberately no signal of any kind. This reuses the same atomic
            // quarantine commit ordinary deletion uses, so the existing janitor
            // finishes the physical cleanup and no recursive delete is added.
            let registry_fence = SessionRegistryFence::from_record(&record);
            let deleted = finish_session_delete(
                context,
                record,
                resolved.session_dir,
                registry_fence,
                crate::board::CloseReason::Deleted,
            )?;
            let deleted_registry_fence = deleted.registry_fence.clone();
            Ok(MaintenanceActionResult {
                schema_version: contract.as_str(),
                session_id: deleted.id,
                operation: request.operation,
                action: request.action,
                // Never "deleted": nothing was stopped, and an unverified
                // process may still be running.
                outcome: "record_removed",
                session_incarnation: None,
                session_generation: None,
                status: "record_removed",
                cleanup_pending: deleted.cleanup_pending,
                conversation_not_opened: None,
                deleted_registry_fence: Some(deleted_registry_fence),
            })
        }
        MaintenanceActionId::RetryResume | MaintenanceActionId::TerminateRuntimeThenResume => {
            let resumed = resume_session_locked(context, record, tmux_bin)?;
            Ok(MaintenanceActionResult {
                schema_version: contract.as_str(),
                session_id: resumed.session.id,
                operation: request.operation,
                action: request.action,
                outcome: "resumed",
                session_incarnation: resumed.session_incarnation,
                session_generation: resumed.session_generation,
                status: "running",
                cleanup_pending: false,
                conversation_not_opened: resumed.session.conversation_view.conversation_not_opened,
                deleted_registry_fence: None,
            })
        }
        MaintenanceActionId::RetryDelete | MaintenanceActionId::TerminateRuntimeThenDelete => {
            let resolved = resolve_session_record_path(context, &canonical_id)?;
            validate_record_id(&record, &resolved.expected_id, &resolved.record_path)?;
            let deleted = delete_session_locked_with_timeouts(
                context,
                record,
                resolved.session_dir,
                tmux_bin,
                PANE_INPUT_COMMAND_TIMEOUT,
                DELETE_TERMINATION_VERIFY_TIMEOUT,
            )?;
            let deleted_registry_fence = deleted.registry_fence.clone();
            Ok(MaintenanceActionResult {
                schema_version: contract.as_str(),
                session_id: deleted.id,
                operation: request.operation,
                action: request.action,
                outcome: "deleted",
                session_incarnation: None,
                session_generation: None,
                status: "deleted",
                cleanup_pending: deleted.cleanup_pending,
                conversation_not_opened: None,
                deleted_registry_fence: Some(deleted_registry_fence),
            })
        }
        MaintenanceActionId::RetryAttach | MaintenanceActionId::Inspect => {
            Ok(MaintenanceActionResult {
                schema_version: contract.as_str(),
                session_id: record.id,
                operation: request.operation,
                action: request.action,
                outcome: "inspected",
                session_incarnation: record
                    .runtime
                    .as_ref()
                    .map(|runtime| runtime.launch_id.clone())
                    .filter(|value| !value.is_empty()),
                session_generation: record.runtime.as_ref().map(|runtime| runtime.generation),
                status: prepared_runtime_status,
                cleanup_pending: false,
                conversation_not_opened: None,
                deleted_registry_fence: None,
            })
        }
    }
}

fn validate_action_pair(
    operation: MaintenanceOperation,
    action: MaintenanceActionId,
    contract: MaintenanceContract,
) -> Result<(), CliError> {
    let valid = matches!(
        (operation, action),
        (
            MaintenanceOperation::Resume,
            MaintenanceActionId::RetryResume
        ) | (
            MaintenanceOperation::Resume,
            MaintenanceActionId::TerminateRuntimeThenResume
        ) | (
            MaintenanceOperation::Delete,
            MaintenanceActionId::RetryDelete
        ) | (
            MaintenanceOperation::Delete,
            MaintenanceActionId::TerminateRuntimeThenDelete
        ) | (
            MaintenanceOperation::Attach,
            MaintenanceActionId::RetryAttach
        ) | (MaintenanceOperation::Inspect, MaintenanceActionId::Inspect)
    ) || (operation == MaintenanceOperation::Delete
        && action == MaintenanceActionId::RemoveConsoleRecord
        && contract.supports_record_only_removal());
    if valid {
        Ok(())
    } else {
        Err(CliError::usage(
            "invalid-maintenance-action",
            "maintenance action does not match the requested operation",
            Some(json!({
                "operation": operation.as_str(),
                "action": action.as_str(),
                "schema_version": contract.as_str(),
            })),
        ))
    }
}

fn validate_digest(value: &str) -> Result<(), CliError> {
    let valid = value.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    });
    if valid {
        Ok(())
    } else {
        Err(CliError::usage(
            "invalid-maintenance-preview-digest",
            "expected_preview_digest must be sha256 followed by 64 lowercase hexadecimal characters",
            Some(json!({ "field": "expected_preview_digest" })),
        ))
    }
}

fn stale_preview_error(record: &SessionRecord) -> CliError {
    CliError::runtime(
        "maintenance-preview-stale",
        "session maintenance state changed; inspect it again before retrying",
        Some(json!({ "id": record.id })),
    )
}

fn acquire_maintenance_lock(
    context: &CliContext,
    id: &str,
    operation: MaintenanceOperation,
) -> Result<SessionRecordLock, CliError> {
    acquire_session_record_lock_timed(context, id, MAINTENANCE_LOCK_TIMEOUT).map_err(|error| {
        if error.code() == "session-record-lock-timeout" {
            CliError::runtime(
                "maintenance-session-busy",
                "session maintenance is busy; retry after the current operation finishes",
                Some(json!({
                    "id": id,
                    "operation": operation.as_str(),
                    "retryable": true,
                })),
            )
        } else {
            error
        }
    })
}

fn maintenance_failure_error(
    record: &SessionRecord,
    reason: SessionTerminationFailure,
    operation: MaintenanceOperation,
) -> CliError {
    let kind = match reason {
        SessionTerminationFailure::GracefulShutdownIncomplete
        | SessionTerminationFailure::StillRunning
        | SessionTerminationFailure::ObservedTmuxRunning(_) => "session_still_running",
        SessionTerminationFailure::ProcessStillRunning
        | SessionTerminationFailure::ObservedProcessRunning(_) => "process_boundary_live",
        SessionTerminationFailure::RuntimeIdentityChanged
        | SessionTerminationFailure::RuntimeIdentityMismatch => "runtime_identity_changed",
        #[cfg(target_os = "linux")]
        SessionTerminationFailure::ProcessSessionMemberCgroupMismatch(_) => {
            "runtime_identity_changed"
        }
        SessionTerminationFailure::RuntimeIdentityUnavailable
        | SessionTerminationFailure::ProcessIdentityUnavailable
        | SessionTerminationFailure::ObservedProcessUnavailable(_) => {
            "runtime_identity_unavailable"
        }
        SessionTerminationFailure::KillFailed
        | SessionTerminationFailure::KillTimeout
        | SessionTerminationFailure::KillError => "unknown",
        SessionTerminationFailure::VerificationFailed
        | SessionTerminationFailure::TmuxStatusUnavailable
        | SessionTerminationFailure::ProcessStatusUnavailable
        | SessionTerminationFailure::ObservedProcessStatusUnavailable(_) => {
            "runtime_identity_unavailable"
        }
    };
    safe_maintenance_failure(
        &record.id,
        operation,
        kind,
        !matches!(
            reason,
            SessionTerminationFailure::VerificationFailed
                | SessionTerminationFailure::TmuxStatusUnavailable
                | SessionTerminationFailure::ProcessStatusUnavailable
                | SessionTerminationFailure::ObservedProcessStatusUnavailable(_)
        ) && reason.retryable(),
    )
}

fn safe_maintenance_failure(
    id: &str,
    operation: MaintenanceOperation,
    kind: &'static str,
    retryable: bool,
) -> CliError {
    CliError::runtime(
        "session-maintenance-failed",
        "session maintenance could not safely complete; session metadata was retained",
        Some(json!({
            "id": id,
            "operation": operation.as_str(),
            "kind": kind,
            "retryable": retryable,
            "session_metadata_retained": true,
        })),
    )
}

fn sanitize_maintenance_error(
    id: &str,
    operation: MaintenanceOperation,
    error: CliError,
) -> CliError {
    let code = error.code().to_string();
    if matches!(
        code.as_str(),
        "maintenance-preview-stale"
            | "lifecycle-changed"
            | "lifecycle-denied"
            | "lifecycle-evidence-needed"
            | "lifecycle-reconcile"
            | "maintenance-session-busy"
            | "invalid-maintenance-action"
            | "invalid-maintenance-preview-digest"
            | "maintenance-confirmation-required"
            | "session-maintenance-failed"
            | "coordination-notification-submission-in-progress"
            | "agent-profile-unavailable"
            | "claude-account-required"
            | "session-admission-config-invalid"
            | "worker-quarantined"
    ) {
        return error;
    }
    if code == "session-not-found" {
        return CliError::data(
            "session-not-found",
            "session was not found",
            Some(json!({ "id": id })),
        );
    }
    if code == "coordination-runtime-unverified" {
        return safe_maintenance_failure(id, operation, "runtime_identity_unavailable", false);
    }
    if code == "session-termination-failed" {
        let reason = error
            .0
            .details
            .as_ref()
            .and_then(|details| details.get("reason"))
            .and_then(Value::as_str);
        let (kind, retryable) = match reason {
            Some("session-still-running") => ("session_still_running", true),
            Some("process-still-running") => ("process_boundary_live", true),
            Some("runtime-identity-changed" | "runtime-identity-mismatch") => {
                ("runtime_identity_changed", false)
            }
            Some("runtime-identity-unavailable" | "verification-failed") => {
                ("runtime_identity_unavailable", false)
            }
            _ => ("unknown", false),
        };
        return safe_maintenance_failure(id, operation, kind, retryable);
    }
    safe_maintenance_failure(id, operation, "unknown", false)
}

fn terminate_orphaned_runtime_locked(
    context: &CliContext,
    record: &mut SessionRecord,
    tmux_bin: &Path,
    expected_identity: &TmuxRuntimeIdentity,
    operation: MaintenanceOperation,
) -> Result<(), CliError> {
    recover_interrupted_tmux_termination_locked(context, record)
        .map_err(|reason| maintenance_failure_error(record, reason, operation))?;
    match capture_tmux_runtime_identity(context, record, tmux_bin, DELETE_TERMINATION_PROBE_TIMEOUT)
        .map_err(|reason| maintenance_failure_error(record, reason, operation))?
    {
        TmuxRuntimeProbe::Running(_) => return Err(stale_preview_error(record)),
        TmuxRuntimeProbe::Stopped => {}
    }
    let mut identity = persisted_tmux_runtime_identity(record)
        .map_err(|reason| maintenance_failure_error(record, reason, operation))?
        .filter(|identity| {
            identity.same_runtime_target(expected_identity)
                && identity.same_process_identity(expected_identity)
        })
        .ok_or_else(|| stale_preview_error(record))?;
    identity.merge_process_evidence_from(expected_identity);
    let prior_identities = persisted_prior_tmux_runtime_identities(record)
        .map_err(|reason| maintenance_failure_error(record, reason, operation))?;
    verify_stopped_process_runtimes(&prior_identities, DELETE_TERMINATION_VERIFY_TIMEOUT)
        .map_err(|reason| maintenance_failure_error(record, reason, operation))?;
    if process_runtime_status(&identity) != ProcessGroupStatus::Running {
        return Err(stale_preview_error(record));
    }
    match terminate_verified_process_runtime_transaction(
        context,
        record,
        &mut identity,
        VerifiedRuntimeTerminationMode::AlreadyStopped { tmux_bin },
        DELETE_TERMINATION_VERIFY_TIMEOUT,
        false,
    )
    .map_err(|reason| maintenance_failure_error(record, reason, operation))?
    {
        VerifiedRuntimeTerminationOutcome::Complete => Ok(()),
        VerifiedRuntimeTerminationOutcome::TmuxIdentityChanged => Err(stale_preview_error(record)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn locked_lifecycle_refusals_keep_their_outcome_through_maintenance() {
        use nils_common::lifecycle::Outcome;
        for (outcome, expected) in [
            (Outcome::Changed, "lifecycle-changed"),
            (Outcome::Denied, "lifecycle-denied"),
            (Outcome::Reconcile, "lifecycle-reconcile"),
            (Outcome::EvidenceNeeded, "lifecycle-evidence-needed"),
        ] {
            let error = crate::lifecycle::writer::Refusal {
                outcome,
                code: "fixture",
            };
            let reported =
                sanitize_maintenance_error("worker", MaintenanceOperation::Delete, error.into());
            assert_eq!(reported.code(), expected);
        }
    }

    #[test]
    fn unavailable_runtime_errors_keep_the_safe_maintenance_contract() {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = CliContext {
            state_dir: tmp.path().to_path_buf(),
            host: None,
        };
        let record = create_record(RecordRequest {
            context: &context,
            agent: AgentKind::Codex,
            mode: "interactive",
            coordination_mode: crate::cli::CoordinationMode::Advisory,
            title: None,
            title_state: None,
            explicit_id: Some("maintenance-errors"),
            cwd: Path::new("/repo"),
            prompt: None,
            log_file_name: None,
            provider_resume: None,
            agent_args: Vec::new(),
            agent_bin: None,
        })
        .unwrap()
        .record;
        let operation = MaintenanceOperation::Resume;
        let errors = [
            maintenance_failure_error(
                &record,
                SessionTerminationFailure::VerificationFailed,
                operation,
            ),
            sanitize_maintenance_error(
                &record.id,
                operation,
                CliError::runtime(
                    "session-termination-failed",
                    "private diagnostic",
                    Some(
                        json!({ "reason": "verification-failed", "stderr": "private diagnostic" }),
                    ),
                ),
            ),
            sanitize_maintenance_error(
                &record.id,
                operation,
                CliError::runtime(
                    "coordination-runtime-unverified",
                    "private diagnostic",
                    None,
                ),
            ),
        ];
        for error in errors {
            let inner = error.into_inner();
            let wire = crate::EnvelopeError::new(inner.code, inner.message)
                .with_details(inner.details.unwrap());
            let serialized = serde_json::to_value(wire).unwrap();
            assert_eq!(serialized["code"], "session-maintenance-failed");
            assert_eq!(
                serialized["details"],
                json!({
                    "id": record.id, "operation": "resume", "kind": "runtime_identity_unavailable",
                    "retryable": false, "session_metadata_retained": true,
                })
            );
            assert!(!serialized.to_string().contains("private diagnostic"));
        }
        let kill =
            maintenance_failure_error(&record, SessionTerminationFailure::KillFailed, operation);
        assert_eq!(kill.0.details.unwrap()["kind"], "unknown");
    }

    #[test]
    fn repairable_preview_fixture_matches_the_producer_projection() {
        let projected = SessionMaintenancePreview {
            schema_version: SCHEMA_VERSION,
            session_id: "fixture-codex".to_string(),
            operation: MaintenanceOperation::Resume,
            state: "repairable",
            session_incarnation: Some("fixture-runtime-incarnation".to_string()),
            session_generation: Some(1),
            issue: Some(MaintenanceIssue {
                kind: "process_boundary_live",
                operation: "resume",
                retryable: true,
                preserves_session_metadata: true,
                message: "the recorded runtime process boundary is still live",
            }),
            boundary: MaintenanceBoundary {
                kind: "managed_scope",
                safe_process_count: 2,
            },
            preservation: MaintenancePreservation {
                session_metadata_retained_until_success: true,
                provider_conversation_retained: true,
                destructive_scope: "verified_recorded_runtime_only",
            },
            actions: vec![
                action_view(MaintenanceActionId::RetryResume),
                action_view(MaintenanceActionId::TerminateRuntimeThenResume),
            ],
            preview_digest:
                "sha256:8d5dece08afdf22b39fcbba1d1bc33dd6d967e81a4728a715be06995d9db7f24"
                    .to_string(),
        };
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/maintenance/session-maintenance-v1-repairable.json"
        ))
        .expect("fixture must contain valid JSON");

        assert_eq!(serde_json::to_value(projected).unwrap(), fixture);
    }

    #[test]
    fn version_one_never_admits_the_record_only_action() {
        // v1 clients reject unknown actions instead of degrading, so the
        // producer refuses record-only removal outright on that contract.
        assert!(
            validate_action_pair(
                MaintenanceOperation::Delete,
                MaintenanceActionId::RemoveConsoleRecord,
                MaintenanceContract::V1,
            )
            .is_err()
        );
        assert!(
            validate_action_pair(
                MaintenanceOperation::Delete,
                MaintenanceActionId::RemoveConsoleRecord,
                MaintenanceContract::V2,
            )
            .is_ok()
        );
        // Impossible operation/action pairs stay closed on the successor too.
        for operation in [
            MaintenanceOperation::Resume,
            MaintenanceOperation::Attach,
            MaintenanceOperation::Inspect,
        ] {
            assert!(
                validate_action_pair(
                    operation,
                    MaintenanceActionId::RemoveConsoleRecord,
                    MaintenanceContract::V2,
                )
                .is_err(),
                "record-only removal must not pair with {operation:?}"
            );
        }
    }

    #[test]
    fn unknown_contract_versions_fail_closed() {
        assert_eq!(
            serde_json::from_str::<MaintenanceContract>("\"agent-session.session-maintenance.v1\"")
                .expect("v1 parses"),
            MaintenanceContract::V1
        );
        assert_eq!(
            serde_json::from_str::<MaintenanceContract>("\"agent-session.session-maintenance.v2\"")
                .expect("v2 parses"),
            MaintenanceContract::V2
        );
        assert!(
            serde_json::from_str::<MaintenanceContract>("\"agent-session.session-maintenance.v3\"")
                .is_err(),
            "an unrecognized contract version must not deserialize"
        );
        // Absent means v1, so an existing client keeps working unchanged.
        assert_eq!(MaintenanceContract::default(), MaintenanceContract::V1);
    }

    #[test]
    fn record_only_action_states_that_it_stops_nothing() {
        let actions = actions_for(MaintenanceOperation::Delete, false, true);
        assert_eq!(
            actions.iter().map(|action| action.id).collect::<Vec<_>>(),
            vec![
                MaintenanceActionId::RetryDelete,
                MaintenanceActionId::RemoveConsoleRecord,
            ]
        );
        let record_only = actions.last().expect("record-only action");
        assert_eq!(record_only.label, "Remove from Console only");
        assert!(record_only.destructive);
        assert!(record_only.requires_confirmation);
        assert!(!record_only.preserves_session_metadata);
        // It signals nothing and says so, and it admits a process may survive.
        assert_eq!(record_only.terminates_runtime, Some(false));
        assert_eq!(record_only.may_leave_runtime_running, Some(true));
        let label = record_only.label.to_ascii_lowercase();
        assert!(!label.contains("force"), "label must not say force");
        assert!(!label.contains("kill"), "label must not say kill");

        // Absent evidence means the action is not offered at all.
        let without = actions_for(MaintenanceOperation::Delete, false, false);
        assert!(
            !without
                .iter()
                .any(|action| action.id == MaintenanceActionId::RemoveConsoleRecord)
        );
    }

    #[test]
    fn version_one_action_payloads_keep_their_exact_shape() {
        // The caveat flags must stay absent on every pre-existing action, or a
        // v1 client would receive a field its contract does not describe.
        for id in [
            MaintenanceActionId::RetryResume,
            MaintenanceActionId::RetryDelete,
            MaintenanceActionId::RetryAttach,
            MaintenanceActionId::Inspect,
            MaintenanceActionId::TerminateRuntimeThenResume,
            MaintenanceActionId::TerminateRuntimeThenDelete,
        ] {
            let rendered = serde_json::to_value(action_view(id)).expect("action json");
            let fields = rendered.as_object().expect("action object");
            assert!(
                !fields.contains_key("terminates_runtime")
                    && !fields.contains_key("may_leave_runtime_running"),
                "{id:?} must keep its v1 payload shape"
            );
            assert_eq!(fields.len(), 5, "{id:?} gained or lost a field");
        }
    }

    #[test]
    fn only_boundaries_without_a_safe_signal_are_record_only_candidates() {
        // A changed runtime identity and an unverifiable status must keep
        // blocking every destructive action rather than degrading to removal.
        for (issue, expected) in [
            ("runtime_identity_unavailable", true),
            ("process_boundary_live", true),
            ("runtime_identity_changed", false),
            ("session_still_running", false),
            ("unknown", false),
            ("runtime_stop_fenced", false),
        ] {
            let assessment =
                blocked_assessment(issue, "message", "stopped", "unknown", 0, Vec::new());
            assert_eq!(
                assessment.record_only_candidate, expected,
                "{issue} record-only candidacy"
            );
        }
        // A startup that never established a boundary is an ordinary delete.
        assert!(!startup_failed_assessment(Vec::new()).record_only_candidate);
    }

    #[test]
    fn contract_versions_produce_distinct_preview_digests() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let context = CliContext {
            state_dir: tmp.path().to_path_buf(),
            host: None,
        };
        let record = create_record(RecordRequest {
            context: &context,
            agent: AgentKind::Codex,
            mode: "interactive",
            coordination_mode: crate::cli::CoordinationMode::Enforce,
            title: None,
            title_state: None,
            explicit_id: Some("maintenance-contract-digest"),
            cwd: Path::new("/repo"),
            prompt: None,
            log_file_name: None,
            provider_resume: None,
            agent_args: Vec::new(),
            agent_bin: None,
        })
        .expect("create record")
        .record;
        let digest_for = |contract, record_only| {
            preview_digest(
                &record,
                MaintenanceOperation::Delete,
                "blocked",
                Some("process_boundary_live"),
                "process_group",
                1,
                &[],
                contract,
                record_only,
            )
            .expect("preview digest")
        };

        // A v1 digest can never authorize a v2-only action, and vice versa.
        assert_ne!(
            digest_for(MaintenanceContract::V1, false),
            digest_for(MaintenanceContract::V2, false)
        );
        // v2 binds the record-only evidence, so a preview taken while nothing
        // was reachable cannot be replayed once a boundary reappears.
        assert_ne!(
            digest_for(MaintenanceContract::V2, false),
            digest_for(MaintenanceContract::V2, true)
        );
        // v1 ignores it, which keeps already-published v1 digests stable.
        assert_eq!(
            digest_for(MaintenanceContract::V1, false),
            digest_for(MaintenanceContract::V1, true)
        );
    }
}

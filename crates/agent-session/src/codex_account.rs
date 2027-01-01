//! Per-session Codex account binding and host credential-broker contract.
//!
//! Durable session state contains only an allowlisted account nickname and
//! binding metadata. Access tokens are resolved on demand, kept in memory, and
//! never serialized into the session document or HTTP projection.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::account_broker::{
    AccountInventory, AccountSummary, BROKER_OUTPUT_LIMIT, BROKER_TIMEOUT, BrokerClient,
    BrokerProtocol, MAX_PLAN_BYTES,
};
use crate::{
    CliContext, CliError, SessionRecord, acquire_session_record_lock, load_session_record,
    write_session_record,
};

mod queued_switch;
mod reconnect;
mod restart;
pub(crate) use queued_switch::next_apply_has_authoritative_idle;
pub(crate) use reconnect::resume_source_binding;
pub(crate) use restart::{authorize_restart_exit_locked, prepare_resume_runtime};

pub(crate) const BROKER_SCHEMA_VERSION: &str = "agent-session.codex-auth-broker.v1";
pub(crate) const BINDING_SCHEMA_VERSION: &str = "agent-session.codex-account-binding.v1";
pub(crate) const VIEW_SCHEMA_VERSION: &str = "agent-session.codex-account.v1";
pub(crate) const NEXT_SCHEMA_VERSION: &str = "agent-session.codex-account-next.v1";
const BINDING_KEY: &str = "codex_account_binding";
const INPUT_FENCE_KEY: &str = "codex_account_input_fence";
const NEXT_KEY: &str = "codex_account_next";
const BROKER_ENV: &str = "AGENT_SESSION_CODEX_ACCOUNT_BROKER";
// Codex 0.144.1 waits ten seconds for external-auth refresh. Leave transport
// margin so a late helper result is never persisted after Codex gives up.
const BROKER_REFRESH_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_ACCOUNT_ID_BYTES: usize = 512;

/// Codex keeps the v1 broker protocol: no `--provider` argument.
pub(crate) const BROKER: BrokerClient = BrokerClient {
    provider: "codex",
    display: "Codex",
    env: BROKER_ENV,
    schema: BROKER_SCHEMA_VERSION,
    protocol: BrokerProtocol::CodexV1,
    unsupported: unsupported_error,
};

/// Selection strategies the daemon understands from a Codex broker.
const SELECTION_STRATEGIES: [&str; 3] = [
    "current_default",
    "default_with_capacity",
    "next_with_capacity",
];

#[derive(Clone)]
pub(crate) struct CodexAccountCredentials {
    pub(crate) access_token: String,
    pub(crate) chatgpt_account_id: String,
    pub(crate) chatgpt_plan_type: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
struct DurableBinding {
    schema_version: String,
    selected_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selection_source: Option<String>,
    revision: u64,
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    applied_runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reconnect_from: Option<Box<reconnect::AppliedBinding>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure_reason: Option<String>,
    updated_at: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
struct DurableInputFence {
    schema_version: String,
    launch_id: String,
    activity_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding_revision: Option<u64>,
}

/// Durable, additive intent to apply a different Codex account before the next
/// prompt. It never replaces `selected_account`: the applied binding stays
/// authoritative until an apply succeeds. Credentials are never stored here.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
struct DurableNextAccount {
    schema_version: String,
    account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selection_source: Option<String>,
    revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    intent_id: Option<String>,
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    applying_runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure_reason: Option<String>,
    updated_at: String,
}

enum DecodedBinding {
    Absent,
    Valid(DurableBinding),
    Invalid,
}

enum DecodedNext {
    Absent,
    Valid(DurableNextAccount),
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextAccountIdentity {
    pub account: String,
    pub revision: u64,
    pub intent_id: Option<String>,
    pub(crate) selection_source: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NextTransitionState {
    Absent,
    Pending,
    Failed,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BindingSnapshot {
    Unbound,
    Bound { account: String, revision: u64 },
    Blocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RefreshBindingAttempt {
    previous_revision: u64,
    revision: u64,
}

impl RefreshBindingAttempt {
    pub(crate) fn revision(self) -> u64 {
        self.revision
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CodexAccountView {
    pub(crate) schema_version: &'static str,
    pub supported: bool,
    pub applicable: bool,
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) effective_account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) selection_source: Option<String>,
    pub(crate) revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_runtime_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) failure_reason: Option<String>,
    /// Additive queued next-account intent. Absent for old daemons, unsupported
    /// sessions, and whenever no next account is queued.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<CodexNextAccountView>,
}

/// Public projection of a queued next-account intent. Additive and secret-free:
/// it exposes the desired nickname, its revision, and its lifecycle state only.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CodexNextAccountView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub(crate) revision: u64,
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<String>,
    pub blocking_reason: &'static str,
}

pub(crate) type CodexAccountSummary = AccountSummary;

/// One listed account in the v1 wire shape.
#[derive(Deserialize)]
struct BrokerListedAccount {
    account: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    plan: Option<String>,
}

impl From<BrokerListedAccount> for AccountSummary {
    fn from(listed: BrokerListedAccount) -> Self {
        Self {
            account: listed.account,
            label: listed.label,
            plan: listed.plan,
        }
    }
}

#[derive(Deserialize)]
struct BrokerResolveResponse {
    schema_version: String,
    account: String,
    access_token: String,
    chatgpt_account_id: String,
    #[serde(default)]
    plan: Option<String>,
}

#[derive(Deserialize)]
struct BrokerSelectResponse {
    schema_version: String,
    account: Option<String>,
    #[serde(default)]
    plan: Option<String>,
}

pub(crate) fn broker_is_configured() -> bool {
    BROKER.is_configured()
}

pub fn view_for_record(record: &SessionRecord) -> CodexAccountView {
    let decoded = decode_binding(record);
    let applicable = record.agent == "codex"
        && crate::runtime_environment::provider_facts::account_applicable(record);
    if record.agent != "codex"
        || !crate::codex_app_server::runtime_is_supported(record)
        || !broker_is_configured()
        || !applicable
    {
        return CodexAccountView {
            schema_version: VIEW_SCHEMA_VERSION,
            supported: false,
            applicable,
            state: "unsupported",
            selected_account: match &decoded {
                DecodedBinding::Valid(binding) => Some(binding.selected_account.clone()),
                DecodedBinding::Absent | DecodedBinding::Invalid => None,
            },
            effective_account: match &decoded {
                DecodedBinding::Valid(binding) => Some(binding.selected_account.clone()),
                DecodedBinding::Absent | DecodedBinding::Invalid => None,
            },
            selection_source: match &decoded {
                DecodedBinding::Valid(binding) => binding.selection_source.clone(),
                DecodedBinding::Absent | DecodedBinding::Invalid => None,
            },
            revision: match &decoded {
                DecodedBinding::Valid(binding) => binding.revision,
                DecodedBinding::Absent | DecodedBinding::Invalid => 0,
            },
            applied_runtime_id: None,
            failure_reason: None,
            next: None,
        };
    }
    let binding = match decoded {
        DecodedBinding::Absent => {
            return CodexAccountView {
                schema_version: VIEW_SCHEMA_VERSION,
                supported: true,
                applicable: true,
                state: "unbound",
                selected_account: None,
                effective_account: None,
                selection_source: None,
                revision: 0,
                applied_runtime_id: None,
                failure_reason: None,
                next: next_view(record),
            };
        }
        DecodedBinding::Invalid => {
            return CodexAccountView {
                schema_version: VIEW_SCHEMA_VERSION,
                supported: true,
                applicable: true,
                state: "failed",
                selected_account: None,
                effective_account: None,
                selection_source: None,
                revision: 0,
                applied_runtime_id: None,
                failure_reason: Some("binding_invalid".to_string()),
                next: next_view(record),
            };
        }
        DecodedBinding::Valid(binding) => binding,
    };
    let state = match binding.state.as_str() {
        "pending" => "pending",
        "bound" => "bound",
        "failed" => "failed",
        _ => "failed",
    };
    let effective_account = (state == "bound").then(|| binding.selected_account.clone());
    CodexAccountView {
        schema_version: VIEW_SCHEMA_VERSION,
        supported: true,
        applicable: true,
        state,
        selected_account: Some(binding.selected_account.clone()),
        effective_account,
        selection_source: binding.selection_source,
        revision: binding.revision,
        applied_runtime_id: binding.applied_runtime_id,
        failure_reason: binding.failure_reason,
        next: next_view(record),
    }
}

pub(crate) fn selected_account(record: &SessionRecord) -> Option<String> {
    match decode_binding(record) {
        DecodedBinding::Valid(binding) => Some(binding.selected_account),
        DecodedBinding::Absent | DecodedBinding::Invalid => None,
    }
}

pub(crate) fn account_for_archive(record: &SessionRecord) -> Result<Option<String>, CliError> {
    match decode_binding(record) {
        DecodedBinding::Absent => Ok(None),
        DecodedBinding::Valid(binding) => Ok(Some(binding.selected_account)),
        DecodedBinding::Invalid => Err(invalid_binding_error(record)),
    }
}

pub(crate) fn binding_is_present(record: &SessionRecord) -> bool {
    record.extra.contains_key(BINDING_KEY)
}

pub(crate) fn binding_snapshot(record: &SessionRecord) -> BindingSnapshot {
    match decode_binding(record) {
        DecodedBinding::Absent => BindingSnapshot::Unbound,
        DecodedBinding::Valid(binding)
            if binding.state == "bound"
                && binding.applied_runtime_id.as_deref()
                    == record
                        .runtime
                        .as_ref()
                        .map(|runtime| runtime.launch_id.as_str()) =>
        {
            BindingSnapshot::Bound {
                account: binding.selected_account,
                revision: binding.revision,
            }
        }
        DecodedBinding::Valid(_) | DecodedBinding::Invalid => BindingSnapshot::Blocked,
    }
}

pub(crate) fn account_for_control_rebind(
    record: &SessionRecord,
) -> Result<Option<(String, u64)>, CliError> {
    match decode_binding(record) {
        DecodedBinding::Absent => Ok(None),
        // A malformed binding stays fenced, but the control loop must remain
        // available so an explicit account switch can repair it.
        DecodedBinding::Invalid => Ok(None),
        DecodedBinding::Valid(binding) if binding.state == "pending" => {
            Ok(Some((binding.selected_account, binding.revision)))
        }
        DecodedBinding::Valid(_) => Ok(None),
    }
}

#[cfg(test)]
pub(crate) fn set_initial_binding(
    record: &mut SessionRecord,
    account: Option<&str>,
) -> Result<(), CliError> {
    set_initial_binding_with_source(record, account, account.map(|_| "explicit"))
}

pub(crate) fn set_initial_binding_with_source(
    record: &mut SessionRecord,
    account: Option<&str>,
    selection_source: Option<&str>,
) -> Result<(), CliError> {
    let Some(account) = account else {
        return Ok(());
    };
    validate_account(account)?;
    validate_selection_source(selection_source)?;
    if record.agent != "codex" {
        return Err(CliError::usage(
            "codex-account-agent-conflict",
            "codex_account is supported only for Codex sessions",
            None,
        ));
    }
    if broker_argv()?.is_none() {
        return Err(unsupported_error());
    }
    store_binding(
        record,
        &DurableBinding {
            schema_version: BINDING_SCHEMA_VERSION.to_string(),
            selected_account: account.to_string(),
            selection_source: selection_source.map(str::to_string),
            revision: 1,
            state: "pending".to_string(),
            applied_runtime_id: None,
            reconnect_from: None,
            failure_reason: None,
            updated_at: jiff::Timestamp::now().to_string(),
        },
    )
}

#[cfg(test)]
pub(crate) fn seed_bound_binding_for_test(
    record: &mut SessionRecord,
    account: &str,
    runtime_id: &str,
) {
    validate_account(account).unwrap();
    store_binding(
        record,
        &DurableBinding {
            schema_version: BINDING_SCHEMA_VERSION.to_string(),
            selected_account: account.to_string(),
            selection_source: Some("default_at_launch".to_string()),
            revision: 1,
            state: "bound".to_string(),
            applied_runtime_id: Some(runtime_id.to_string()),
            reconnect_from: None,
            failure_reason: None,
            updated_at: jiff::Timestamp::now().to_string(),
        },
    )
    .unwrap();
}

/// A Codex session record on a supported runtime carrying `value` as its
/// durable binding.
#[cfg(test)]
pub(crate) fn record_with_binding_value(value: Value) -> SessionRecord {
    SessionRecord {
        schema_version: crate::SESSION_DOCUMENT_VERSION.to_string(),
        id: "binding-fixture".to_string(),
        agent: "codex".to_string(),
        mode: "interactive".to_string(),
        coordination_mode: crate::cli::CoordinationMode::Advisory,
        title: None,
        title_state: None,
        title_revision: 0,
        cwd: "/repo".to_string(),
        tmux_session: "hs-binding-fixture".to_string(),
        prompt_file: None,
        log_file: None,
        created_at: "2030-01-01T00:00:00Z".to_string(),
        updated_at: "2030-01-01T00:00:00Z".to_string(),
        provider_resume: None,
        runtime: Some(crate::RuntimeInfo {
            kind: crate::codex_app_server::RUNTIME_KIND.to_string(),
            tmux_session: "hs-binding-fixture".to_string(),
            generation: 1,
            started_at: "2030-01-01T00:00:00Z".to_string(),
            launch_id: "runtime-binding-fixture".to_string(),
            extra: std::collections::BTreeMap::from([
                (
                    crate::codex_app_server::PROTOCOL_KEY.to_string(),
                    json!(crate::codex_app_server::PROTOCOL_VERSION),
                ),
                (
                    crate::codex_app_server::SOCKET_KEY.to_string(),
                    json!("/run/codex.sock"),
                ),
                (
                    crate::codex_app_server::PROXY_KEY.to_string(),
                    json!("/run/codex.proxy"),
                ),
                (
                    crate::codex_app_server::THREAD_HANDOFF_KEY.to_string(),
                    json!("/run/codex.thread"),
                ),
                (
                    crate::codex_app_server::THREAD_ATTACHED_KEY.to_string(),
                    json!("/run/codex.attached"),
                ),
            ]),
        }),
        public_metadata: None,
        agent_args: Vec::new(),
        agent_bin: None,
        extra: std::collections::BTreeMap::from([(BINDING_KEY.to_string(), value)]),
        lineage: None,
        work: None,
        role: None,
        resume_sidecar_extra: std::collections::BTreeMap::new(),
    }
}

pub(crate) fn mark_runtime_pending(record: &mut SessionRecord) -> Result<(), CliError> {
    let mut binding = match decode_binding(record) {
        DecodedBinding::Absent => return Ok(()),
        // Keep malformed state fenced across resume. A repair-capable control
        // is still launched so an explicit switch can replace it.
        DecodedBinding::Invalid => return Ok(()),
        // Let existing intent recovery select a queued replacement first.
        DecodedBinding::Valid(binding)
            if binding.state == "failed" && !matches!(decode_next(record), DecodedNext::Absent) =>
        {
            return Ok(());
        }
        DecodedBinding::Valid(binding) => binding,
    };
    binding.state = "pending".to_string();
    binding.applied_runtime_id = None;
    binding.reconnect_from = None;
    binding.failure_reason = None;
    binding.updated_at = jiff::Timestamp::now().to_string();
    store_binding(record, &binding)
}

pub(crate) fn prepare_control_reconnect(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
) -> Result<SessionRecord, CliError> {
    let _lock = acquire_session_record_lock(context, id)?;
    let mut record = load_session_record(context, id)?;
    ensure_runtime(&record, expected_launch_id)?;
    let mut changed = false;
    match decode_binding(&record) {
        DecodedBinding::Absent => {}
        DecodedBinding::Valid(DurableBinding { state, .. })
            if state == "pending" || state == "failed" => {}
        DecodedBinding::Valid(mut binding) => {
            binding.reconnect_from =
                reconnect::AppliedBinding::capture(&binding, expected_launch_id).map(Box::new);
            binding.state = "pending".to_string();
            binding.applied_runtime_id = None;
            binding.failure_reason = None;
            binding.updated_at = jiff::Timestamp::now().to_string();
            store_binding(&mut record, &binding)?;
            changed = true;
        }
        // Preserve malformed state. Input remains fail-closed and the explicit
        // switch path is the only operation allowed to replace it.
        DecodedBinding::Invalid => {}
    }
    if matches!(
        decode_next(&record),
        DecodedNext::Valid(DurableNextAccount { ref state, .. }) if state == "applying"
    ) {
        recover_next_after_restart(context, &mut record)?;
        changed = true;
    }
    if changed {
        record.updated_at = jiff::Timestamp::now().to_string();
        write_session_record(context, &record)?;
    }
    Ok(record)
}

pub(crate) fn begin_refresh_binding(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    account: &str,
) -> Result<RefreshBindingAttempt, CliError> {
    validate_account(account)?;
    let _lock = acquire_session_record_lock(context, id)?;
    let mut record = load_session_record(context, id)?;
    ensure_runtime(&record, expected_launch_id)?;
    if !broker_is_configured() {
        return Err(unsupported_error_with(Some(json!({ "id": id }))));
    }
    let prior = match decode_binding(&record) {
        DecodedBinding::Valid(binding)
            if binding.state == "bound"
                && binding.selected_account == account
                && binding.applied_runtime_id.as_deref() == Some(expected_launch_id) =>
        {
            binding
        }
        DecodedBinding::Valid(_) | DecodedBinding::Absent | DecodedBinding::Invalid => {
            return Err(CliError::runtime(
                "codex-account-refresh-superseded",
                "Codex account binding changed before its credential refresh",
                Some(json!({ "id": id })),
            ));
        }
    };
    let previous_revision = prior.revision;
    let revision = previous_revision.saturating_add(1).max(1);
    store_binding(
        &mut record,
        &DurableBinding {
            schema_version: BINDING_SCHEMA_VERSION.to_string(),
            selected_account: account.to_string(),
            selection_source: prior.selection_source,
            revision,
            state: "pending".to_string(),
            applied_runtime_id: None,
            reconnect_from: None,
            failure_reason: None,
            updated_at: jiff::Timestamp::now().to_string(),
        },
    )?;
    record.updated_at = jiff::Timestamp::now().to_string();
    write_session_record(context, &record)?;
    Ok(RefreshBindingAttempt {
        previous_revision,
        revision,
    })
}

/// Roll a failed external-auth refresh back to the exact binding that was
/// authoritative when the refresh began. Initial binding and account-switch
/// failures still use `finish_binding` and remain fail-closed.
pub(crate) fn restore_binding_after_refresh_failure(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    account: &str,
    attempt: RefreshBindingAttempt,
) -> Result<CodexAccountView, CliError> {
    let _lock = acquire_session_record_lock(context, id)?;
    let mut record = load_session_record(context, id)?;
    ensure_runtime(&record, expected_launch_id)?;
    let current = match decode_binding(&record) {
        DecodedBinding::Valid(binding)
            if attempt.previous_revision > 0
                && attempt.revision == attempt.previous_revision.saturating_add(1).max(1)
                && binding.state == "pending"
                && binding.selected_account == account
                && binding.revision == attempt.revision
                && binding.applied_runtime_id.is_none() =>
        {
            binding
        }
        DecodedBinding::Valid(_) | DecodedBinding::Absent | DecodedBinding::Invalid => {
            return Err(CliError::runtime(
                "codex-account-binding-superseded",
                "Codex account binding changed while its credential refresh was failing",
                Some(json!({ "id": id })),
            ));
        }
    };
    store_binding(
        &mut record,
        &DurableBinding {
            schema_version: BINDING_SCHEMA_VERSION.to_string(),
            selected_account: account.to_string(),
            selection_source: current.selection_source,
            revision: attempt.revision,
            state: "bound".to_string(),
            applied_runtime_id: Some(expected_launch_id.to_string()),
            reconnect_from: None,
            failure_reason: None,
            updated_at: jiff::Timestamp::now().to_string(),
        },
    )?;
    record.updated_at = jiff::Timestamp::now().to_string();
    write_session_record(context, &record)?;
    Ok(view_for_record(&record))
}

pub(crate) fn finish_binding(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    account: &str,
    revision: u64,
    result: Result<(), &'static str>,
) -> Result<CodexAccountView, CliError> {
    let _lock = acquire_session_record_lock(context, id)?;
    let mut record = load_session_record(context, id)?;
    ensure_runtime(&record, expected_launch_id)?;
    let current = match decode_binding(&record) {
        DecodedBinding::Valid(binding) => binding,
        DecodedBinding::Absent => {
            return Err(CliError::data(
                "codex-account-binding-missing",
                "Codex account binding state is missing",
                Some(json!({ "id": id })),
            ));
        }
        DecodedBinding::Invalid => return Err(invalid_binding_error(&record)),
    };
    if current.selected_account != account || current.revision != revision {
        return Err(CliError::runtime(
            "codex-account-binding-superseded",
            "Codex account binding changed while it was being applied",
            Some(json!({ "id": id })),
        ));
    }
    // A daemon completion may follow the control's more specific failure.
    // Keep that diagnosis for this exact account, revision and incarnation.
    if result == Err("control_apply_unconfirmed") && current.state == "failed" {
        return Ok(view_for_record(&record));
    }
    let (state, applied_runtime_id, failure_reason) = match result {
        Ok(()) => ("bound", Some(expected_launch_id.to_string()), None),
        Err(reason) => ("failed", None, Some(reason.to_string())),
    };
    store_binding(
        &mut record,
        &DurableBinding {
            schema_version: BINDING_SCHEMA_VERSION.to_string(),
            selected_account: account.to_string(),
            selection_source: current.selection_source,
            revision,
            state: state.to_string(),
            applied_runtime_id,
            reconnect_from: None,
            failure_reason,
            updated_at: jiff::Timestamp::now().to_string(),
        },
    )?;
    record.updated_at = jiff::Timestamp::now().to_string();
    write_session_record(context, &record)?;
    Ok(view_for_record(&record))
}

pub(crate) fn ensure_input_allowed(record: &SessionRecord) -> Result<(), CliError> {
    // A queued, applying, failed, or malformed next-account intent fences the
    // next prompt until it is applied or cancelled (fail closed on malformed).
    match decode_next(record) {
        DecodedNext::Absent => {}
        DecodedNext::Valid(_) | DecodedNext::Invalid => return Err(next_pending_error(record)),
    }
    ensure_terminal_input_allowed(record)
}

/// Validate a TUI turn inside the already-running app-server proxy.
///
/// The daemon-owned broker is required to create or mutate a binding, but the
/// detached tmux scope intentionally receives only an allowlisted runtime
/// environment. Once a binding is durably `bound` to this exact runtime, the
/// proxy can authorize input from that immutable evidence without inheriting
/// the credential-broker command. A queued next-account intent still fences the
/// next turn and is applied only by the daemon's control connection.
pub(crate) fn ensure_proxy_input_allowed(record: &SessionRecord) -> Result<(), CliError> {
    match decode_next(record) {
        DecodedNext::Absent => {}
        DecodedNext::Valid(_) | DecodedNext::Invalid => return Err(next_pending_error(record)),
    }
    ensure_applied_runtime_input_allowed(record)
}

/// Report whether the durable next-account intent is still being applied.
///
/// Unlike the public account view, this predicate intentionally does not
/// require the daemon-only broker environment. Detached proxies use it only to
/// decide whether to hold a turn while the daemon control connection drains
/// the intent; they never apply or mutate the account themselves.
pub(crate) fn proxy_next_account_is_pending(record: &SessionRecord) -> bool {
    matches!(
        decode_next(record),
        DecodedNext::Valid(next) if matches!(next.state.as_str(), "queued" | "applying")
    )
}

/// Bounded view of the durable applied binding for proxy diagnostics. This
/// deliberately ignores broker availability: detached proxies validate their
/// binding from session state and do not inherit the daemon's broker.
pub(crate) fn proxy_binding_diagnostic(record: &SessionRecord) -> (&'static str, u64) {
    match decode_binding(record) {
        DecodedBinding::Absent => ("unbound", 0),
        DecodedBinding::Valid(binding) => {
            let state = match binding.state.as_str() {
                "pending" => "pending",
                "bound" => "bound",
                "failed" => "failed",
                _ => return ("unknown", 0),
            };
            (state, binding.revision)
        }
        DecodedBinding::Invalid => ("unknown", 0),
    }
}

/// Fresh-start-only predicate for the initial account binding while its
/// control connection applies it to the newly launched runtime. Other pending
/// bindings remain fail-closed and are not waited out by the proxy.
pub(crate) fn proxy_initial_binding_is_pending(record: &SessionRecord) -> bool {
    record.agent == "codex"
        && record.runtime.is_some()
        && matches!(
            decode_binding(record),
            DecodedBinding::Valid(binding)
                if binding.revision == 1
                    && binding.state == "pending"
                    && binding.applied_runtime_id.is_none()
                    && binding.failure_reason.is_none()
        )
}

/// Confirm that the exact initial binding observed while a fresh `thread/start`
/// was waiting has completed for the same runtime. Later bindings do not
/// inherit the create-bootstrap authorization.
pub(crate) fn proxy_initial_binding_is_bound(
    record: &SessionRecord,
    expected_runtime_id: &str,
) -> bool {
    record.agent == "codex"
        && record
            .runtime
            .as_ref()
            .is_some_and(|runtime| runtime.launch_id == expected_runtime_id)
        && matches!(
            decode_binding(record),
            DecodedBinding::Valid(binding)
                if binding.revision == 1
                    && binding.state == "bound"
                    && binding.applied_runtime_id.as_deref() == Some(expected_runtime_id)
                    && binding.failure_reason.is_none()
        )
}

/// Validate the account currently bound to the live runtime without treating a
/// queued next-account intent as a reason to reject terminal input. The
/// app-server proxy remains the structured boundary that fences `turn/start`;
/// this lets an active turn continue to receive `turn/steer`. Same-host
/// operators need only the durable binding applied to this exact runtime;
/// broker authority is required when creating or changing the binding.
pub(crate) fn ensure_terminal_input_allowed(record: &SessionRecord) -> Result<(), CliError> {
    ensure_applied_runtime_input_allowed(record)
}

fn ensure_applied_runtime_input_allowed(record: &SessionRecord) -> Result<(), CliError> {
    let binding = match decode_binding(record) {
        DecodedBinding::Absent => return Ok(()),
        DecodedBinding::Invalid => return Err(not_bound_error(record, None)),
        DecodedBinding::Valid(binding) => binding,
    };
    let launch_id = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.as_str())
        .unwrap_or_default();
    if binding.state == "bound"
        && binding.applied_runtime_id.as_deref() == Some(launch_id)
        && crate::codex_app_server::runtime_is_supported(record)
    {
        return Ok(());
    }
    Err(not_bound_error(record, Some(&binding)))
}

/// Record provider input authorization while the caller holds the session
/// record lock. The fence closes the small interval before activity advances.
pub(crate) fn authorize_input_locked(
    context: &CliContext,
    record: &mut SessionRecord,
) -> Result<(), CliError> {
    authorize_input_locked_with(context, record, false)
}

/// Record provider input authorization for a detached app-server proxy.
///
/// A bound proxy proves its exact applied runtime from durable state and must
/// not inherit the daemon-only credential broker. Turn input also writes the
/// durable fence that closes the accepted-but-not-yet-observed window;
/// thread creation only needs the binding validation.
pub(crate) fn authorize_proxy_input_locked(
    context: &CliContext,
    record: &mut SessionRecord,
    record_turn_fence: bool,
) -> Result<(), CliError> {
    crate::auth_incident::failover::ensure_input_allowed(context, record)?;
    if record.agent != "codex" || !binding_is_present(record) {
        return Ok(());
    }
    ensure_proxy_input_allowed(record)?;
    if record_turn_fence {
        record_input_fence_locked(context, record)?;
    }
    Ok(())
}

/// Record authorization for terminal input while allowing the currently bound
/// runtime to receive input during a queued next-account transition.
pub(crate) fn authorize_terminal_input_locked(
    context: &CliContext,
    record: &mut SessionRecord,
) -> Result<(), CliError> {
    authorize_input_locked_with(context, record, true)
}

fn authorize_input_locked_with(
    context: &CliContext,
    record: &mut SessionRecord,
    allow_pending_next: bool,
) -> Result<(), CliError> {
    if record.agent != "codex" {
        return Ok(());
    }
    let ensure_allowed = if allow_pending_next {
        ensure_terminal_input_allowed
    } else {
        ensure_input_allowed
    };
    if binding_is_present(record) {
        ensure_allowed(record)?;
        return record_input_fence_locked(context, record);
    }
    if !crate::codex_app_server::runtime_is_supported(record) || !broker_is_configured() {
        return Ok(());
    }
    ensure_allowed(record)?;
    record_input_fence_locked(context, record)
}

fn record_input_fence_locked(
    context: &CliContext,
    record: &mut SessionRecord,
) -> Result<(), CliError> {
    let launch_id = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.clone())
        .ok_or_else(|| invalid_binding_error(record))?;
    let activity_revision =
        crate::activity::state_for_view(context, record).map_or(0, |state| state.revision);
    let (binding_account, binding_revision) = match decode_binding(record) {
        DecodedBinding::Valid(binding) => (Some(binding.selected_account), Some(binding.revision)),
        DecodedBinding::Absent | DecodedBinding::Invalid => (None, None),
    };
    record.extra.insert(
        INPUT_FENCE_KEY.to_string(),
        serde_json::to_value(DurableInputFence {
            schema_version: BINDING_SCHEMA_VERSION.to_string(),
            launch_id,
            activity_revision,
            binding_account,
            binding_revision,
        })
        .map_err(|_| invalid_binding_error(record))?,
    );
    record.updated_at = jiff::Timestamp::now().to_string();
    write_session_record(context, record)
}

/// Atomically revalidate incarnation and idleness and publish `pending`.
/// Input authorization uses the same record lock, so only one transition wins.
pub(crate) fn begin_switch_binding(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    account: &str,
) -> Result<u64, CliError> {
    validate_account(account)?;
    let _lock = acquire_session_record_lock(context, id)?;
    crate::coordination::handover::participant::unreserved(context, id)?;
    let _account_gate = crate::codex_app_server::acquire_account_mutation_gate(context, id)?;
    let mut record = load_session_record(context, id)?;
    publish_switch_binding_locked(context, &mut record, expected_launch_id, account)
}

/// The queued explicit account that should repair a binding which is not
/// ready for this runtime (failed, malformed, or still pending). A control in
/// that state refuses `ApplyNext`, so the daemon promotes this intent with
/// [`begin_queued_switch_repair`] instead.
pub(crate) fn queued_switch_repair(record: &SessionRecord) -> Option<String> {
    if binding_snapshot(record) != BindingSnapshot::Blocked {
        return None;
    }
    match decode_next(record) {
        DecodedNext::Valid(next)
            if next.state == "queued"
                && next.selection_source.as_deref() != Some("auto_failover") =>
        {
            Some(next.account)
        }
        DecodedNext::Valid(_) | DecodedNext::Absent | DecodedNext::Invalid => None,
    }
}

/// Promote a [`queued_switch_repair`] intent into the immediate switch that
/// `PUT /sessions/{id}/account` performs: the same incarnation, idleness, and
/// input-fence checks publish a `pending` binding and clear the intent. The
/// caller binds the returned account and revision on the control connection.
pub(crate) fn begin_queued_switch_repair(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
) -> Result<Option<(String, u64)>, CliError> {
    let _lock = acquire_session_record_lock(context, id)?;
    crate::coordination::handover::participant::unreserved(context, id)?;
    let _account_gate = crate::codex_app_server::acquire_account_mutation_gate(context, id)?;
    let mut record = load_session_record(context, id)?;
    let Some(account) = queued_switch_repair(&record) else {
        return Ok(None);
    };
    // The roster may have changed since the CLI queued this repair. Use the
    // daemon's precheck before consuming the intent or publishing a binding.
    crate::session_account::codex_switch_precheck(context, &record, expected_launch_id, &account)?;
    crate::auth_incident::failover::pre_apply_codex(context, &record)?;
    let revision =
        publish_switch_binding_locked(context, &mut record, expected_launch_id, &account)?;
    Ok(Some((account, revision)))
}

fn publish_switch_binding_locked(
    context: &CliContext,
    record: &mut SessionRecord,
    expected_launch_id: &str,
    account: &str,
) -> Result<u64, CliError> {
    let id = record.id.clone();
    ensure_runtime(record, expected_launch_id).map_err(|_| {
        CliError::data(
            "codex-account-session-incarnation-conflict",
            "session was replaced before its Codex account switch was applied",
            Some(json!({ "id": id, "expected_session_incarnation": expected_launch_id })),
        )
    })?;
    if !broker_is_configured() {
        return Err(unsupported_error_with(Some(json!({ "id": id }))));
    }
    let activity = crate::activity::state_for_view(context, record);
    let Some(activity) =
        activity.filter(|activity| activity.phase == crate::activity::TurnPhase::Waiting)
    else {
        return Err(session_busy_error(record));
    };
    if input_fence(record)?.is_some_and(|fence| {
        fence.launch_id == expected_launch_id && activity.revision <= fence.activity_revision
    }) {
        return Err(session_busy_error(record));
    }
    crate::auto_resume::cancel_for_account_switch_locked(
        context,
        &record.id,
        &jiff::Timestamp::now().to_string(),
    )?;
    let prior = match decode_binding(record) {
        DecodedBinding::Valid(binding) => Some(binding),
        DecodedBinding::Absent | DecodedBinding::Invalid => None,
    };
    let revision = match prior.as_ref() {
        Some(prior) => prior.revision.saturating_add(1).max(1),
        None => 1,
    };
    // An immediate switch is authoritative over any queued, applying, failed,
    // or malformed next intent. Clear it under the same record lock before
    // publishing the pending binding so stale workers cannot win later.
    clear_next(record);
    store_binding(
        record,
        &DurableBinding {
            schema_version: BINDING_SCHEMA_VERSION.to_string(),
            selected_account: account.to_string(),
            selection_source: Some("explicit".to_string()),
            revision,
            state: "pending".to_string(),
            applied_runtime_id: None,
            reconnect_from: None,
            failure_reason: None,
            updated_at: jiff::Timestamp::now().to_string(),
        },
    )?;
    record.updated_at = jiff::Timestamp::now().to_string();
    write_session_record(context, record)?;
    Ok(revision)
}

fn decode_next(record: &SessionRecord) -> DecodedNext {
    let Some(value) = record.extra.get(NEXT_KEY).cloned() else {
        return DecodedNext::Absent;
    };
    let decoded: Result<DurableNextAccount, _> = serde_json::from_value(value);
    match decoded {
        Ok(next)
            if next.schema_version == NEXT_SCHEMA_VERSION
                && validate_account(&next.account).is_ok()
                && validate_selection_source(next.selection_source.as_deref()).is_ok()
                && next.revision > 0
                && next
                    .intent_id
                    .as_deref()
                    .is_none_or(|intent_id| validate_intent_id(intent_id).is_ok())
                && matches!(next.state.as_str(), "queued" | "applying" | "failed") =>
        {
            DecodedNext::Valid(next)
        }
        Ok(_) | Err(_) => DecodedNext::Invalid,
    }
}

fn store_next(record: &mut SessionRecord, next: &DurableNextAccount) -> Result<(), CliError> {
    let value = serde_json::to_value(next).map_err(|_| {
        CliError::runtime(
            "codex-account-next-encode-failed",
            "failed to encode Codex next-account intent",
            Some(json!({ "id": record.id })),
        )
    })?;
    record.extra.insert(NEXT_KEY.to_string(), value);
    Ok(())
}

fn clear_next(record: &mut SessionRecord) {
    record.extra.remove(NEXT_KEY);
}

fn next_view(record: &SessionRecord) -> Option<CodexNextAccountView> {
    match decode_next(record) {
        DecodedNext::Absent => None,
        DecodedNext::Invalid => Some(CodexNextAccountView {
            account: None,
            revision: 0,
            state: "failed",
            failure_reason: Some("next_invalid".to_string()),
            blocking_reason: "next_invalid",
        }),
        DecodedNext::Valid(next) => {
            let state = match next.state.as_str() {
                "queued" => "queued",
                "applying" => "applying",
                _ => "failed",
            };
            Some(CodexNextAccountView {
                account: Some(next.account),
                revision: next.revision,
                state,
                failure_reason: next.failure_reason,
                blocking_reason: match state {
                    "queued" => "awaiting_idle_confirmation",
                    "applying" => "account_binding_in_progress",
                    _ => "account_switch_failed",
                },
            })
        }
    }
}

fn next_pending_error(record: &SessionRecord) -> CliError {
    CliError::runtime(
        "codex-account-next-pending",
        "apply or cancel the queued Codex account before submitting the next prompt",
        Some(json!({ "id": record.id })),
    )
}

fn invalid_next_error(record: &SessionRecord) -> CliError {
    CliError::data(
        "codex-account-next-invalid",
        "Codex next-account intent state is invalid and must be repaired explicitly",
        Some(json!({ "id": record.id })),
    )
}

/// Return a queued next account ready to apply at the idle boundary, if any.
/// Only a `queued` intent is drainable; `applying`/`failed` are not re-driven
/// here, and a malformed intent fails closed.
pub(crate) fn pending_next_apply(
    record: &SessionRecord,
) -> Result<Option<(String, u64)>, CliError> {
    match decode_next(record) {
        DecodedNext::Absent => Ok(None),
        DecodedNext::Invalid => Err(invalid_next_error(record)),
        DecodedNext::Valid(next) if next.state == "queued" => {
            Ok(Some((next.account, next.revision)))
        }
        DecodedNext::Valid(_) => Ok(None),
    }
}

pub fn next_account_identity(
    record: &SessionRecord,
) -> Result<Option<NextAccountIdentity>, CliError> {
    match decode_next(record) {
        DecodedNext::Absent => Ok(None),
        DecodedNext::Invalid => Err(invalid_next_error(record)),
        DecodedNext::Valid(next) => Ok(Some(NextAccountIdentity {
            account: next.account,
            revision: next.revision,
            intent_id: next.intent_id,
            selection_source: next.selection_source,
        })),
    }
}

pub(crate) fn next_transition_state(record: &SessionRecord) -> NextTransitionState {
    match decode_next(record) {
        DecodedNext::Absent => NextTransitionState::Absent,
        DecodedNext::Valid(next) if matches!(next.state.as_str(), "queued" | "applying") => {
            NextTransitionState::Pending
        }
        DecodedNext::Valid(_) => NextTransitionState::Failed,
        DecodedNext::Invalid => NextTransitionState::Invalid,
    }
}

pub(crate) fn queue_auto_failover_locked(
    context: &CliContext,
    record: &mut SessionRecord,
    account: &str,
) -> Result<(), CliError> {
    queue_failover_locked(context, record, account, "auto_failover", None)
}

pub(crate) fn queue_auth_failover_locked(
    context: &CliContext,
    record: &mut SessionRecord,
    account: &str,
    operation_id: &str,
) -> Result<(), CliError> {
    queue_failover_locked(context, record, account, "explicit", Some(operation_id))
}

fn queue_failover_locked(
    context: &CliContext,
    record: &mut SessionRecord,
    account: &str,
    source: &str,
    intent_id: Option<&str>,
) -> Result<(), CliError> {
    validate_account(account)?;
    crate::coordination::handover::participant::unreserved(context, &record.id)?;
    let current = match decode_binding(record) {
        DecodedBinding::Valid(binding)
            if binding.state == "bound"
                || source == "explicit"
                    && matches!(binding.state.as_str(), "pending" | "failed") =>
        {
            binding
        }
        DecodedBinding::Valid(_) | DecodedBinding::Absent | DecodedBinding::Invalid => {
            return Err(not_bound_error(record, None));
        }
    };
    if current.selected_account == account {
        return Err(CliError::data(
            "codex-account-failover-same-account",
            "automatic failover must select a different account",
            Some(json!({ "id": record.id })),
        ));
    }
    if next_transition_state(record) != NextTransitionState::Absent {
        return Err(CliError::runtime(
            "codex-account-next-superseded",
            "a Codex account transition is already pending",
            Some(json!({ "id": record.id })),
        ));
    }
    store_next(
        record,
        &DurableNextAccount {
            schema_version: NEXT_SCHEMA_VERSION.to_string(),
            account: account.to_string(),
            selection_source: Some(source.to_string()),
            revision: 1,
            intent_id: Some(
                intent_id
                    .map(str::to_string)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()),
            ),
            state: "queued".to_string(),
            applying_runtime_id: None,
            failure_reason: None,
            updated_at: jiff::Timestamp::now().to_string(),
        },
    )?;
    record.updated_at = jiff::Timestamp::now().to_string();
    write_session_record(context, record)
}

/// Queue a durable next-account intent for an already-bound session.
pub fn queue_next_account(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    account: &str,
) -> Result<CodexAccountView, CliError> {
    queue_next_account_inner(context, id, expected_launch_id, account, false, None, None)
}

/// Queue a durable next-account intent while a turn is working. Selecting the
/// current applied account cancels any queued intent. A different account, or
/// the first explicit account for an unbound session, supersedes a prior queued
/// intent and cancels auto-resume so no automatic prompt races ahead under the
/// current account. `selected_account` is never changed here; any applied
/// binding stays authoritative until an apply succeeds.
pub(crate) fn queue_next_account_with_unbound(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    account: &str,
) -> Result<CodexAccountView, CliError> {
    queue_next_account_inner(context, id, expected_launch_id, account, true, None, None)
}

pub fn queue_next_account_if_unchanged(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    account: &str,
    expected_next: Option<&NextAccountIdentity>,
    reserved_intent_id: &str,
) -> Result<CodexAccountView, CliError> {
    validate_intent_id(reserved_intent_id)?;
    queue_next_account_inner(
        context,
        id,
        expected_launch_id,
        account,
        false,
        Some(expected_next),
        Some(reserved_intent_id),
    )
}

fn queue_next_account_inner(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    account: &str,
    allow_unbound: bool,
    expected_next: Option<Option<&NextAccountIdentity>>,
    reserved_intent_id: Option<&str>,
) -> Result<CodexAccountView, CliError> {
    validate_account(account)?;
    let _lock = acquire_session_record_lock(context, id)?;
    crate::coordination::handover::participant::unreserved(context, id)?;
    let _account_gate = crate::codex_app_server::acquire_account_mutation_gate(context, id)?;
    let mut record = load_session_record(context, id)?;
    ensure_runtime(&record, expected_launch_id).map_err(|_| {
        CliError::data(
            "codex-account-session-incarnation-conflict",
            "session was replaced before its Codex account switch was applied",
            Some(json!({ "id": id, "expected_session_incarnation": expected_launch_id })),
        )
    })?;
    if !broker_is_configured() {
        return Err(unsupported_error_with(Some(json!({ "id": id }))));
    }
    if let Some(expected_next) = expected_next {
        let current_next = next_account_identity(&record)?;
        if current_next.as_ref() != expected_next {
            return Err(CliError::runtime(
                "codex-account-next-superseded",
                "the queued Codex account changed before the intent could be reserved",
                Some(json!({ "id": id })),
            ));
        }
    }
    let current = match decode_binding(&record) {
        DecodedBinding::Valid(binding) if binding.state == "bound" => Some(binding),
        // The opt-in may also queue the repair of a failed, pending, or
        // malformed binding (for example after a daemon rebuild). The binding
        // stays blocked until the daemon promotes the intent into an explicit
        // switch; see `begin_queued_switch_repair`.
        DecodedBinding::Absent | DecodedBinding::Valid(_) | DecodedBinding::Invalid
            if allow_unbound =>
        {
            None
        }
        DecodedBinding::Valid(binding) => return Err(not_bound_error(&record, Some(&binding))),
        DecodedBinding::Absent | DecodedBinding::Invalid => {
            return Err(not_bound_error(&record, None));
        }
    };
    if current
        .as_ref()
        .is_some_and(|current| current.selected_account == account)
    {
        // Selecting the current account cancels any queued intent.
        clear_next(&mut record);
        record.updated_at = jiff::Timestamp::now().to_string();
        write_session_record(context, &record)?;
        return Ok(view_for_record(&record));
    }
    // A different account cancels auto-resume so an automatic prompt cannot race
    // ahead under the current account before the queued switch applies.
    crate::auto_resume::cancel_for_account_switch_locked(
        context,
        &record.id,
        &jiff::Timestamp::now().to_string(),
    )?;
    let revision = match decode_next(&record) {
        DecodedNext::Valid(prior) => prior.revision.saturating_add(1).max(1),
        DecodedNext::Absent | DecodedNext::Invalid => 1,
    };
    let intent_id = reserved_intent_id
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    store_next(
        &mut record,
        &DurableNextAccount {
            schema_version: NEXT_SCHEMA_VERSION.to_string(),
            account: account.to_string(),
            selection_source: Some("explicit".to_string()),
            revision,
            intent_id: Some(intent_id),
            state: "queued".to_string(),
            applying_runtime_id: None,
            failure_reason: None,
            updated_at: jiff::Timestamp::now().to_string(),
        },
    )?;
    record.updated_at = jiff::Timestamp::now().to_string();
    write_session_record(context, &record)?;
    Ok(view_for_record(&record))
}

fn validate_intent_id(intent_id: &str) -> Result<(), CliError> {
    if intent_id.is_empty()
        || intent_id.len() > 128
        || !intent_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(CliError::data(
            "codex-account-intent-id-invalid",
            "Codex account intent identity is invalid",
            None,
        ));
    }
    Ok(())
}

/// Explicitly cancel any queued next-account intent. Idempotent; the applied
/// binding is never changed.
#[cfg(test)]
pub(crate) fn cancel_next_account(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    expected_account: Option<&str>,
    expected_revision: Option<u64>,
) -> Result<CodexAccountView, CliError> {
    let _lock = acquire_session_record_lock(context, id)?;
    let mut record = load_session_record(context, id)?;
    ensure_runtime(&record, expected_launch_id).map_err(|_| {
        CliError::data(
            "codex-account-session-incarnation-conflict",
            "session was replaced before its Codex account switch was applied",
            Some(json!({ "id": id, "expected_session_incarnation": expected_launch_id })),
        )
    })?;
    match (
        decode_next(&record),
        expected_account.zip(expected_revision),
    ) {
        (DecodedNext::Absent, None) => {}
        (DecodedNext::Valid(next), Some((account, revision)))
            if next.account == account
                && next.revision == revision
                && matches!(next.state.as_str(), "queued" | "failed") => {}
        (DecodedNext::Invalid, _) => return Err(invalid_next_error(&record)),
        _ => {
            return Err(CliError::runtime(
                "codex-account-next-superseded",
                "the queued Codex account changed before cancellation",
                Some(json!({ "id": id })),
            ));
        }
    }
    clear_next(&mut record);
    record.updated_at = jiff::Timestamp::now().to_string();
    write_session_record(context, &record)?;
    Ok(view_for_record(&record))
}

pub fn cancel_next_account_if_matches(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    expected_next: Option<&NextAccountIdentity>,
) -> Result<CodexAccountView, CliError> {
    let _lock = acquire_session_record_lock(context, id)?;
    let mut record = load_session_record(context, id)?;
    ensure_runtime(&record, expected_launch_id).map_err(|_| {
        CliError::data(
            "codex-account-session-incarnation-conflict",
            "session was replaced before its Codex account switch was applied",
            Some(json!({ "id": id, "expected_session_incarnation": expected_launch_id })),
        )
    })?;
    let current = next_account_identity(&record)?;
    if current.as_ref() != expected_next
        || matches!(
            decode_next(&record),
            DecodedNext::Valid(ref next) if !matches!(next.state.as_str(), "queued" | "failed")
        )
    {
        return Err(CliError::runtime(
            "codex-account-next-superseded",
            "the queued Codex account changed before cancellation",
            Some(json!({ "id": id })),
        ));
    }
    clear_next(&mut record);
    record.updated_at = jiff::Timestamp::now().to_string();
    write_session_record(context, &record)?;
    Ok(view_for_record(&record))
}

/// Transition a queued intent to `applying` under the current incarnation and
/// return the account + revision to apply. Returns `None` when nothing is
/// drainable; a malformed intent fails closed.
pub fn begin_next_apply(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
) -> Result<Option<NextAccountIdentity>, CliError> {
    begin_next_apply_inner(context, id, expected_launch_id, None)
}

pub(crate) fn begin_next_apply_if_unchanged(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    expected: &NextAccountIdentity,
) -> Result<Option<NextAccountIdentity>, CliError> {
    begin_next_apply_inner(context, id, expected_launch_id, Some(expected))
}

fn begin_next_apply_inner(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    expected: Option<&NextAccountIdentity>,
) -> Result<Option<NextAccountIdentity>, CliError> {
    let _lock = acquire_session_record_lock(context, id)?;
    crate::coordination::handover::participant::unreserved(context, id)?;
    let _account_gate = crate::codex_app_server::acquire_account_mutation_gate(context, id)?;
    let mut record = load_session_record(context, id)?;
    ensure_runtime(&record, expected_launch_id)?;
    if crate::activity::runtime_is_unhealthy(context, &record) {
        return Ok(None);
    }
    if !broker_is_configured() || !crate::codex_app_server::runtime_is_supported(&record) {
        return Ok(None);
    }
    let mut next = match decode_next(&record) {
        DecodedNext::Absent => return Ok(None),
        DecodedNext::Invalid => return Err(invalid_next_error(&record)),
        DecodedNext::Valid(next) if next.state == "queued" => next,
        DecodedNext::Valid(_) => return Ok(None),
    };
    let current = NextAccountIdentity {
        account: next.account.clone(),
        revision: next.revision,
        intent_id: next.intent_id.clone(),
        selection_source: next.selection_source.clone(),
    };
    if let Some(expected) = expected
        && (&current != expected || !next_apply_has_authoritative_idle(context, &record))
    {
        return Ok(None);
    }
    if next.intent_id.is_none() {
        next.intent_id = Some(uuid::Uuid::new_v4().simple().to_string());
    }
    crate::auth_incident::failover::pre_apply_codex(context, &record)?;
    next.state = "applying".to_string();
    next.applying_runtime_id = Some(expected_launch_id.to_string());
    next.failure_reason = None;
    next.updated_at = jiff::Timestamp::now().to_string();
    let outcome = NextAccountIdentity {
        account: next.account.clone(),
        revision: next.revision,
        intent_id: next.intent_id.clone(),
        selection_source: next.selection_source.clone(),
    };
    store_next(&mut record, &next)?;
    record.updated_at = jiff::Timestamp::now().to_string();
    write_session_record(context, &record)?;
    Ok(Some(outcome))
}

/// Record the result of applying a queued next account. On success the account
/// becomes the applied binding and the intent is cleared; on failure the intent
/// is marked `failed`, the applied binding is untouched, and the next prompt
/// stays fenced. A stale worker whose intent was superseded, cancelled, or
/// re-queued is rejected without mutating newer state.
pub fn finish_next_apply(
    context: &CliContext,
    id: &str,
    expected_launch_id: &str,
    account: &str,
    revision: u64,
    intent_id: &str,
    result: Result<(), &'static str>,
) -> Result<CodexAccountView, CliError> {
    validate_intent_id(intent_id)?;
    let _lock = acquire_session_record_lock(context, id)?;
    let mut record = load_session_record(context, id)?;
    ensure_runtime(&record, expected_launch_id)?;
    let next = match decode_next(&record) {
        DecodedNext::Valid(next)
            if next.state == "applying"
                && next.account == account
                && next.revision == revision
                && next.intent_id.as_deref() == Some(intent_id)
                && next.applying_runtime_id.as_deref() == Some(expected_launch_id) =>
        {
            next
        }
        DecodedNext::Valid(_) | DecodedNext::Absent | DecodedNext::Invalid => {
            return Err(CliError::runtime(
                "codex-account-next-superseded",
                "the queued Codex account changed while it was being applied",
                Some(json!({ "id": id })),
            ));
        }
    };
    match result {
        Ok(()) => {
            let prior_revision = match decode_binding(&record) {
                DecodedBinding::Valid(binding) => binding.revision,
                DecodedBinding::Absent | DecodedBinding::Invalid => 0,
            };
            store_binding(
                &mut record,
                &DurableBinding {
                    schema_version: BINDING_SCHEMA_VERSION.to_string(),
                    selected_account: account.to_string(),
                    selection_source: next.selection_source.clone(),
                    revision: prior_revision.saturating_add(1).max(1),
                    state: "bound".to_string(),
                    applied_runtime_id: Some(expected_launch_id.to_string()),
                    reconnect_from: None,
                    failure_reason: None,
                    updated_at: jiff::Timestamp::now().to_string(),
                },
            )?;
            clear_next(&mut record);
        }
        Err(reason) => {
            let mut failed = next;
            failed.state = "failed".to_string();
            failed.applying_runtime_id = None;
            failed.failure_reason = Some(reason.to_string());
            failed.updated_at = jiff::Timestamp::now().to_string();
            store_next(&mut record, &failed)?;
        }
    }
    record.updated_at = jiff::Timestamp::now().to_string();
    write_session_record(context, &record)?;
    Ok(view_for_record(&record))
}

/// Recover a next intent after a runtime restart: an interrupted `applying`
/// intent is re-queued so the fresh runtime re-applies it before the next
/// prompt. `queued` and `failed` intents are preserved; malformed state is left
/// for explicit repair. The caller persists the record.
pub(crate) fn recover_next_after_restart(
    context: &CliContext,
    record: &mut SessionRecord,
) -> Result<(), CliError> {
    match decode_next(record) {
        DecodedNext::Valid(mut next) if next.state == "applying" => {
            next.state = "queued".to_string();
            next.applying_runtime_id = None;
            next.failure_reason = None;
            next.updated_at = jiff::Timestamp::now().to_string();
            store_next(record, &next)
        }
        DecodedNext::Valid(next)
            if next.state == "queued"
                && next.selection_source.as_deref() != Some("auto_failover")
                && matches!(decode_binding(record), DecodedBinding::Valid(ref binding) if binding.state == "failed") =>
        {
            let _account_gate =
                crate::codex_app_server::acquire_account_mutation_gate(context, &record.id)?;
            let launch_id = record
                .runtime
                .as_ref()
                .map(|runtime| runtime.launch_id.as_str())
                .ok_or_else(|| invalid_binding_error(record))?;
            crate::session_account::codex_switch_precheck(
                context,
                record,
                launch_id,
                &next.account,
            )?;
            crate::auth_incident::failover::pre_apply_codex(context, record)?;
            let DecodedBinding::Valid(mut binding) = decode_binding(record) else {
                unreachable!("failed binding checked above");
            };
            binding.selected_account = next.account;
            binding.selection_source = next.selection_source;
            binding.revision = binding.revision.max(next.revision).saturating_add(1).max(1);
            binding.state = "pending".to_string();
            binding.applied_runtime_id = None;
            binding.reconnect_from = None;
            binding.failure_reason = None;
            binding.updated_at = jiff::Timestamp::now().to_string();
            store_binding(record, &binding)?;
            clear_next(record);
            Ok(())
        }
        DecodedNext::Valid(_) | DecodedNext::Absent | DecodedNext::Invalid => Ok(()),
    }
}

fn input_fence(record: &SessionRecord) -> Result<Option<DurableInputFence>, CliError> {
    let Some(value) = record.extra.get(INPUT_FENCE_KEY).cloned() else {
        return Ok(None);
    };
    let fence: DurableInputFence =
        serde_json::from_value(value).map_err(|_| invalid_binding_error(record))?;
    if fence.schema_version != BINDING_SCHEMA_VERSION || fence.launch_id.is_empty() {
        return Err(invalid_binding_error(record));
    }
    Ok(Some(fence))
}

pub(crate) fn input_binding_identity(
    record: &SessionRecord,
) -> Result<Option<(String, u64)>, CliError> {
    let Some(fence) = input_fence(record)? else {
        return Ok(None);
    };
    match (fence.binding_account, fence.binding_revision) {
        (Some(account), Some(revision)) if validate_account(&account).is_ok() && revision > 0 => {
            Ok(Some((account, revision)))
        }
        (None, None) => Ok(None),
        _ => Err(invalid_binding_error(record)),
    }
}

fn session_busy_error(record: &SessionRecord) -> CliError {
    CliError::data(
        "codex-account-session-busy",
        "wait for the current Codex turn to finish before switching accounts",
        Some(json!({ "id": record.id })),
    )
}

fn not_bound_error(record: &SessionRecord, binding: Option<&DurableBinding>) -> CliError {
    CliError::runtime(
        "codex-account-not-bound",
        "the selected Codex account is not ready; retry the account switch before submitting input",
        Some(json!({
            "id": record.id,
            "account": binding.map(|binding| binding.selected_account.as_str()),
            "revision": binding.map(|binding| binding.revision).unwrap_or(0),
            "state": binding.map(|binding| binding.state.as_str()).unwrap_or("invalid")
        })),
    )
}

pub(crate) fn list_accounts() -> Result<Vec<CodexAccountSummary>, CliError> {
    list_accounts_with_timeout(BROKER_TIMEOUT)
}

/// Lists public account metadata within the caller's time budget.
pub(crate) fn list_accounts_with_timeout(
    timeout: Duration,
) -> Result<Vec<CodexAccountSummary>, CliError> {
    Ok(BROKER.list::<BrokerListedAccount>(timeout)?.accounts)
}

/// Validated accounts plus the selection strategies the daemon understands.
pub(crate) fn list_inventory() -> Result<AccountInventory, CliError> {
    let mut inventory = BROKER.list::<BrokerListedAccount>(BROKER_TIMEOUT)?;
    inventory
        .selection_strategies
        .retain(|strategy| SELECTION_STRATEGIES.contains(&strategy.as_str()));
    Ok(inventory)
}

/// Refuses an invalid nickname, a daemon without a broker, or an account the
/// broker does not list.
pub(crate) fn ensure_listed(account: &str) -> Result<(), CliError> {
    validate_account(account)?;
    // Without a broker, listing fails with `unsupported_error()`.
    if list_accounts()?
        .iter()
        .any(|listed| listed.account == account)
    {
        return Ok(());
    }
    Err(CliError::usage(
        "codex-account-unknown",
        "Codex account is not configured in the account broker",
        None,
    ))
}

pub(crate) fn broker_advertises_selection_strategy(strategy: &str) -> Result<bool, CliError> {
    if !SELECTION_STRATEGIES.contains(&strategy) {
        return Err(unsupported_strategy_error());
    }
    Ok(BROKER
        .list_response::<Value>(BROKER_TIMEOUT)?
        .selection_strategies
        .iter()
        .any(|candidate| candidate == strategy))
}

pub(crate) fn resolve_account(
    account: &str,
    force_refresh: bool,
) -> Result<CodexAccountCredentials, CliError> {
    let timeout = if force_refresh {
        BROKER_REFRESH_TIMEOUT
    } else {
        BROKER_TIMEOUT
    };
    resolve_account_with_timeout(account, force_refresh, timeout)
}

pub(crate) fn resolve_account_with_timeout(
    account: &str,
    force_refresh: bool,
    timeout: Duration,
) -> Result<CodexAccountCredentials, CliError> {
    validate_account(account)?;
    let mut args = vec!["--account", account];
    if force_refresh {
        args.push("--force-refresh");
    }
    let broker_timeout = if force_refresh {
        BROKER_REFRESH_TIMEOUT
    } else {
        BROKER_TIMEOUT
    }
    .min(timeout);
    let value = BROKER.call("resolve", &args, broker_timeout)?;
    let response: BrokerResolveResponse = BROKER.decode(
        value,
        "invalid credentials",
        |response: &BrokerResolveResponse| (response.schema_version.as_str(), None),
    )?;
    if response.account != account
        || response.access_token.trim().is_empty()
        || response.access_token.len() as u64 > BROKER_OUTPUT_LIMIT
        || response.chatgpt_account_id.trim().is_empty()
        || response.chatgpt_account_id.len() > MAX_ACCOUNT_ID_BYTES
    {
        return Err(BROKER.invalid_response("mismatched or invalid credentials"));
    }
    BROKER.ensure_public_string(&response.plan, MAX_PLAN_BYTES)?;
    Ok(CodexAccountCredentials {
        access_token: response.access_token,
        chatgpt_account_id: response.chatgpt_account_id,
        chatgpt_plan_type: response.plan.filter(|value| !value.trim().is_empty()),
    })
}

pub(crate) fn select_account(strategy: &str) -> Result<CodexAccountSummary, CliError> {
    select_account_with_timeout(strategy, BROKER_TIMEOUT)
}

pub(crate) fn select_account_with_timeout(
    strategy: &str,
    timeout: Duration,
) -> Result<CodexAccountSummary, CliError> {
    if !matches!(strategy, "default_with_capacity" | "current_default") {
        return Err(unsupported_strategy_error());
    }
    let selected = broker_select(&["--strategy", strategy], BROKER_TIMEOUT.min(timeout))?;
    selected.ok_or_else(|| BROKER.invalid_response(INVALID_SELECTION))
}

pub(crate) fn select_next_account(
    after: &str,
    excluded: &[String],
) -> Result<Option<CodexAccountSummary>, CliError> {
    validate_account(after)?;
    let mut args = vec!["--strategy", "next_with_capacity", "--after", after];
    for account in excluded {
        validate_account(account)?;
        args.extend(["--exclude", account.as_str()]);
    }
    match broker_select(&args, BROKER_TIMEOUT) {
        Err(error) if error.code() == "codex-account-broker-rejected" => Ok(None),
        result => result,
    }
}

const INVALID_SELECTION: &str = "an invalid account selection";

/// Runs `select` and validates the selected account, if any.
fn broker_select(
    args: &[&str],
    timeout: Duration,
) -> Result<Option<CodexAccountSummary>, CliError> {
    let value = BROKER.call("select", args, timeout)?;
    let response: BrokerSelectResponse = BROKER.decode(
        value,
        INVALID_SELECTION,
        |response: &BrokerSelectResponse| (response.schema_version.as_str(), None),
    )?;
    let Some(account) = response.account else {
        return Ok(None);
    };
    BROKER.ensure_broker_nickname(&account, INVALID_SELECTION)?;
    BROKER.ensure_public_string(&response.plan, MAX_PLAN_BYTES)?;
    Ok(Some(CodexAccountSummary {
        account,
        label: None,
        plan: response.plan.filter(|value| !value.trim().is_empty()),
    }))
}

fn decode_binding(record: &SessionRecord) -> DecodedBinding {
    let Some(value) = record.extra.get(BINDING_KEY).cloned() else {
        return DecodedBinding::Absent;
    };
    let decoded: Result<DurableBinding, _> = serde_json::from_value(value);
    match decoded {
        Ok(binding)
            if binding.schema_version == BINDING_SCHEMA_VERSION
                && validate_account(&binding.selected_account).is_ok()
                && validate_selection_source(binding.selection_source.as_deref()).is_ok()
                && binding.revision > 0
                && matches!(binding.state.as_str(), "pending" | "bound" | "failed") =>
        {
            DecodedBinding::Valid(binding)
        }
        Ok(_) | Err(_) => DecodedBinding::Invalid,
    }
}

fn invalid_binding_error(record: &SessionRecord) -> CliError {
    CliError::data(
        "codex-account-binding-invalid",
        "Codex account binding state is invalid and must be repaired explicitly",
        Some(json!({ "id": record.id })),
    )
}

fn store_binding(record: &mut SessionRecord, binding: &DurableBinding) -> Result<(), CliError> {
    let value = serde_json::to_value(binding).map_err(|_| {
        CliError::runtime(
            "codex-account-binding-encode-failed",
            "failed to encode Codex account binding state",
            Some(json!({ "id": record.id })),
        )
    })?;
    record.extra.insert(BINDING_KEY.to_string(), value);
    Ok(())
}

fn ensure_runtime(record: &SessionRecord, expected_launch_id: &str) -> Result<(), CliError> {
    if record.agent == "codex"
        && crate::codex_app_server::runtime_is_supported(record)
        && record
            .runtime
            .as_ref()
            .is_some_and(|runtime| runtime.launch_id == expected_launch_id)
    {
        return Ok(());
    }
    Err(CliError::runtime(
        "codex-account-runtime-changed",
        "Codex session runtime changed while applying its account binding",
        Some(json!({ "id": record.id })),
    ))
}

pub fn validate_account(account: &str) -> Result<(), CliError> {
    if !nils_common::provider_runtime::accounts::is_valid_account_nickname(account) {
        return Err(CliError::usage(
            "invalid-codex-account",
            "Codex account must be a short configured nickname",
            None,
        ));
    }
    Ok(())
}

fn validate_selection_source(source: Option<&str>) -> Result<(), CliError> {
    if source
        .is_none_or(|source| matches!(source, "default_at_launch" | "explicit" | "auto_failover"))
    {
        return Ok(());
    }
    Err(CliError::data(
        "codex-account-selection-source-invalid",
        "Codex account selection source is invalid",
        None,
    ))
}

fn broker_argv() -> Result<Option<Vec<String>>, CliError> {
    BROKER.argv()
}

/// The one `codex-account-unsupported` error: a data condition (no broker is
/// configured), shared by every Codex path and the broker client.
fn unsupported_error() -> CliError {
    unsupported_error_with(None)
}

fn unsupported_error_with(details: Option<Value>) -> CliError {
    CliError::data(
        "codex-account-unsupported",
        "Codex account switching is not configured for this daemon",
        details,
    )
}

fn unsupported_strategy_error() -> CliError {
    CliError::runtime(
        "codex-account-broker-invalid-config",
        "Codex account selection strategy is unsupported",
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use nils_test_support::{EnvGuard, GlobalStateLock};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn nickname_validation_rejects_paths_and_identity_values() {
        assert!(validate_account("acct1").is_ok());
        assert!(validate_account("team-1").is_ok());
        assert!(validate_account("../auth.json").is_err());
        assert!(validate_account("person@example.com").is_err());
        assert!(validate_account("").is_err());
        // Nicknames reach broker argv (`resolve --account <nick>`), so an
        // option-shaped or dot-segment value must never pass.
        for invalid in ["--format", "-x", ".", "..", "_hidden", &"a".repeat(65)] {
            assert_eq!(
                validate_account(invalid).unwrap_err().code(),
                "invalid-codex-account",
                "{invalid}"
            );
        }
    }

    #[test]
    fn malformed_broker_configuration_fails_closed() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, "not-json");
        let error = list_accounts().unwrap_err();
        assert_eq!(error.code(), "codex-account-broker-invalid-config");
    }

    #[test]
    fn malformed_or_future_durable_bindings_fail_closed() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        for value in [
            json!({
                "schema_version": "agent-session.codex-account-binding.v2",
                "selected_account": "acct1",
                "revision": 1,
                "state": "bound",
                "applied_runtime_id": "runtime-binding-fixture",
                "updated_at": "2030-01-01T00:00:00Z"
            }),
            json!({ "schema_version": BINDING_SCHEMA_VERSION }),
            json!({
                "schema_version": BINDING_SCHEMA_VERSION,
                "selected_account": "../auth.json",
                "revision": 1,
                "state": "bound",
                "applied_runtime_id": "runtime-binding-fixture",
                "updated_at": "2030-01-01T00:00:00Z"
            }),
            json!({
                "schema_version": BINDING_SCHEMA_VERSION,
                "selected_account": "acct1",
                "revision": 0,
                "state": "bound",
                "applied_runtime_id": "runtime-binding-fixture",
                "updated_at": "2030-01-01T00:00:00Z"
            }),
        ] {
            let record = record_with_binding_value(value);
            assert_eq!(view_for_record(&record).state, "failed");
            assert_eq!(
                ensure_input_allowed(&record).unwrap_err().code(),
                "codex-account-not-bound"
            );
        }
    }

    #[test]
    fn bound_input_uses_current_runtime_without_caller_broker() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, "");
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, mut record) = persist_record(&tmp, valid_binding("bound"));

        authorize_input_locked(&context, &mut record).unwrap();
    }

    #[test]
    fn broker_free_terminal_input_fences_immediate_account_switch() {
        let lock = GlobalStateLock::new();
        let without_broker = EnvGuard::set(&lock, BROKER_ENV, "");
        let tmp = tempfile::TempDir::new().unwrap();
        let mut binding = valid_binding("bound");
        binding["selected_account"] = json!("alpha");
        let (context, mut record) = persist_record(&tmp, binding);
        mark_waiting(&context, &record);
        assert_eq!(
            crate::activity::state_for_view(&context, &record)
                .unwrap()
                .phase,
            crate::activity::TurnPhase::Waiting
        );

        let record_lock = acquire_session_record_lock(&context, &record.id).unwrap();
        authorize_terminal_input_locked(&context, &mut record).unwrap();
        drop(record_lock);
        // The daemon regains broker authority before turn/started is observed.
        drop(without_broker);
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        assert_eq!(
            begin_switch_binding(&context, &record.id, "runtime-binding-fixture", "beta")
                .unwrap_err()
                .code(),
            "codex-account-session-busy"
        );
    }

    #[test]
    fn proxy_input_uses_exact_applied_binding_without_broker_mutation_authority() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, "");
        let record = record_with_binding_value(valid_binding("bound"));

        assert!(ensure_proxy_input_allowed(&record).is_ok());
        assert!(ensure_input_allowed(&record).is_ok());

        let mut replaced = record.clone();
        replaced.runtime.as_mut().unwrap().launch_id = "replacement-runtime".to_string();
        assert_eq!(
            ensure_proxy_input_allowed(&replaced).unwrap_err().code(),
            "codex-account-not-bound"
        );

        let mut queued = record;
        queued.extra.insert(
            NEXT_KEY.to_string(),
            json!({
                "schema_version": NEXT_SCHEMA_VERSION,
                "account": "beta",
                "revision": 8,
                "intent_id": "intent-queued",
                "state": "queued",
                "updated_at": "2030-01-01T00:00:01Z"
            }),
        );
        assert_eq!(
            ensure_proxy_input_allowed(&queued).unwrap_err().code(),
            "codex-account-next-pending"
        );
    }

    #[test]
    fn proxy_locked_authorization_fences_account_switch_without_broker_authority() {
        let lock = GlobalStateLock::new();
        let without_broker = EnvGuard::set(&lock, BROKER_ENV, "");
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, mut record) = persist_record(&tmp, valid_binding("bound"));

        authorize_proxy_input_locked(&context, &mut record, true).unwrap();
        drop(without_broker);
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);

        assert_eq!(
            begin_switch_binding(&context, &record.id, "runtime-binding-fixture", "acct2",)
                .unwrap_err()
                .code(),
            "codex-account-session-busy"
        );
    }

    #[test]
    fn bound_input_never_falls_back_when_runtime_capability_is_lost() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let mut record = record_with_binding_value(valid_binding("bound"));
        record
            .runtime
            .as_mut()
            .unwrap()
            .extra
            .remove(crate::codex_app_server::PROTOCOL_KEY);
        let context = CliContext {
            state_dir: tmp.path().join("state"),
            host: None,
        };
        fs::create_dir_all(crate::session_dir(&context, &record.id)).unwrap();
        write_session_record(&context, &record).unwrap();

        assert_eq!(
            authorize_input_locked(&context, &mut record)
                .unwrap_err()
                .code(),
            "codex-account-not-bound"
        );
    }

    fn valid_binding(state: &str) -> Value {
        json!({
            "schema_version": BINDING_SCHEMA_VERSION,
            "selected_account": "acct1",
            "revision": 7,
            "state": state,
            "applied_runtime_id": if state == "bound" { Value::String("runtime-binding-fixture".into()) } else { Value::Null },
            "failure_reason": if state == "failed" { Value::String("refresh_failed".into()) } else { Value::Null },
            "updated_at": "2030-01-01T00:00:00Z"
        })
    }

    fn persist_record(tmp: &tempfile::TempDir, value: Value) -> (CliContext, SessionRecord) {
        let context = CliContext {
            state_dir: tmp.path().join("state"),
            host: None,
        };
        let record = record_with_binding_value(value);
        fs::create_dir_all(crate::session_dir(&context, &record.id)).unwrap();
        write_session_record(&context, &record).unwrap();
        crate::activity::activate_runtime(&context, &record).unwrap();
        (context, record)
    }

    #[test]
    fn input_authorization_and_account_switch_are_one_winner_transitions() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persist_record(&tmp, valid_binding("bound"));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));

        let input_context = context.clone();
        let input_id = record.id.clone();
        let input_barrier = barrier.clone();
        let input = std::thread::spawn(move || {
            input_barrier.wait();
            let _guard = acquire_session_record_lock(&input_context, &input_id).unwrap();
            let mut current = load_session_record(&input_context, &input_id).unwrap();
            authorize_input_locked(&input_context, &mut current).map(|_| "input")
        });

        let switch_context = context.clone();
        let switch_id = record.id.clone();
        let switch_barrier = barrier.clone();
        let switcher = std::thread::spawn(move || {
            switch_barrier.wait();
            begin_switch_binding(
                &switch_context,
                &switch_id,
                "runtime-binding-fixture",
                "acct2",
            )
            .map(|_| "switch")
        });
        barrier.wait();
        let input = input.join().unwrap();
        let switcher = switcher.join().unwrap();
        assert_ne!(input.is_ok(), switcher.is_ok());
        let loser = input.err().or_else(|| switcher.err()).unwrap();
        assert!(matches!(
            loser.code(),
            "codex-account-not-bound" | "codex-account-session-busy"
        ));
    }

    #[test]
    fn reconnect_fences_bound_but_preserves_failed_until_explicit_retry() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        for (state, expected_rebind) in [("bound", true), ("failed", false)] {
            let tmp = tempfile::TempDir::new().unwrap();
            let (context, record) = persist_record(&tmp, valid_binding(state));
            let prepared =
                prepare_control_reconnect(&context, &record.id, "runtime-binding-fixture").unwrap();
            assert_eq!(
                account_for_control_rebind(&prepared).unwrap().is_some(),
                expected_rebind
            );
            assert_eq!(
                view_for_record(&prepared).state,
                if expected_rebind { "pending" } else { "failed" }
            );
        }
    }

    #[test]
    fn resumed_runtime_retries_failed_binding_before_allowing_input() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let mut record = record_with_binding_value(valid_binding("failed"));

        mark_runtime_pending(&mut record).unwrap();

        assert_eq!(view_for_record(&record).state, "pending");
        assert_eq!(
            account_for_control_rebind(&record).unwrap(),
            Some(("acct1".to_string(), 7))
        );
        assert!(ensure_input_allowed(&record).is_err());
    }

    #[test]
    fn restart_promotes_newer_queued_account_over_failed_binding() {
        let lock = GlobalStateLock::new();
        let broker_dir = tempfile::TempDir::new().unwrap();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, &listing_broker(&broker_dir, "acct2"));
        let binding = json!({
            "schema_version": BINDING_SCHEMA_VERSION,
            "selected_account": "acct1",
            "revision": 3,
            "state": "failed",
            "failure_reason": "apply_failed",
            "updated_at": "2030-01-01T00:00:00Z"
        });
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, mut record) = persist_record(&tmp, binding);
        store_next(
            &mut record,
            &DurableNextAccount {
                schema_version: NEXT_SCHEMA_VERSION.to_string(),
                account: "acct2".to_string(),
                selection_source: Some("explicit".to_string()),
                revision: 2,
                intent_id: Some("queued-switch".to_string()),
                state: "queued".to_string(),
                applying_runtime_id: None,
                failure_reason: None,
                updated_at: "2030-01-01T00:00:00Z".to_string(),
            },
        )
        .unwrap();

        recover_next_after_restart(&context, &mut record).unwrap();

        let DecodedBinding::Valid(binding) = decode_binding(&record) else {
            panic!("recovered binding is valid");
        };
        assert_eq!(binding.selected_account, "acct2");
        assert_eq!(binding.revision, 4);
        assert_eq!(binding.state, "pending");
        assert!(next_account_identity(&record).unwrap().is_none());
        assert_eq!(
            account_for_control_rebind(&record).unwrap(),
            Some(("acct2".into(), 4))
        );
    }

    #[test]
    fn restart_keeps_failed_binding_and_queue_when_broker_no_longer_lists_account() {
        let lock = GlobalStateLock::new();
        let broker_dir = tempfile::TempDir::new().unwrap();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, &listing_broker(&broker_dir, "acct1"));
        let binding = json!({
            "schema_version": BINDING_SCHEMA_VERSION,
            "selected_account": "acct1",
            "revision": 3,
            "state": "failed",
            "failure_reason": "apply_failed",
            "updated_at": "2030-01-01T00:00:00Z"
        });
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, mut record) = persist_record(&tmp, binding.clone());
        store_next(
            &mut record,
            &DurableNextAccount {
                schema_version: NEXT_SCHEMA_VERSION.to_string(),
                account: "acct2".to_string(),
                selection_source: Some("explicit".to_string()),
                revision: 2,
                intent_id: Some("queued-switch".to_string()),
                state: "queued".to_string(),
                applying_runtime_id: None,
                failure_reason: None,
                updated_at: "2030-01-01T00:00:00Z".to_string(),
            },
        )
        .unwrap();

        let error = recover_next_after_restart(&context, &mut record).unwrap_err();

        assert_eq!(error.code(), "codex-account-unknown");
        assert_eq!(record.extra.get(BINDING_KEY), Some(&binding));
        assert_eq!(
            next_account_identity(&record).unwrap().unwrap().account,
            "acct2"
        );
    }

    #[test]
    fn stale_session_incarnation_cannot_mutate_replacement_binding() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persist_record(&tmp, valid_binding("bound"));
        let error =
            begin_switch_binding(&context, &record.id, "stale-launch", "acct2").unwrap_err();
        assert_eq!(error.code(), "codex-account-session-incarnation-conflict");
        assert_eq!(
            selected_account(&load_session_record(&context, &record.id).unwrap()).as_deref(),
            Some("acct1")
        );
    }

    #[test]
    fn broker_responses_use_only_the_current_field_names() {
        let retired_account = serde_json::json!({"nickname": "acct1"});
        assert!(serde_json::from_value::<BrokerListedAccount>(retired_account).is_err());
        let retired_plan = serde_json::json!({"account": "acct1", "chatgpt_plan_type": "team"});
        let listed: BrokerListedAccount = serde_json::from_value(retired_plan).unwrap();
        assert_eq!(listed.plan, None, "a retired plan key must not be read");

        let resolve = serde_json::json!({
            "schema_version": "agent-session.codex-auth-broker.v1",
            "nickname": "acct1",
            "access_token": "fixture-token",
            "chatgpt_account_id": "workspace-fixture",
        });
        assert!(serde_json::from_value::<BrokerResolveResponse>(resolve).is_err());
        let select = serde_json::json!({
            "schema_version": "agent-session.codex-auth-broker.v1",
            "account": "acct1",
            "chatgpt_plan_type": "team",
        });
        let selected: BrokerSelectResponse = serde_json::from_value(select).unwrap();
        assert_eq!(selected.plan, None, "a retired plan key must not be read");
    }

    #[test]
    fn broker_contract_lists_and_resolves_only_allowlisted_nicknames() {
        let lock = GlobalStateLock::new();
        let tmp = tempfile::TempDir::new().unwrap();
        let script = tmp.path().join("broker");
        let calls = tmp.path().join("calls");
        fs::write(
            &script,
            r#"#!/bin/sh
calls=$1
shift
printf '%s\n' "$*" >> "$calls"
case "$1" in
  list)
    printf '%s\n' '{"schema_version":"agent-session.codex-auth-broker.v1","accounts":[{"account":"acct1","label":"Acct1","plan":"team"}]}'
    ;;
  resolve)
    printf '%s\n' '{"schema_version":"agent-session.codex-auth-broker.v1","account":"acct1","access_token":"fixture-token","chatgpt_account_id":"workspace-fixture","plan":"team"}'
    ;;
  select)
    printf '%s\n' '{"schema_version":"agent-session.codex-auth-broker.v1","account":"acct1","plan":"team"}'
    ;;
  *) exit 2 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let argv = serde_json::to_string(&vec![
            script.to_string_lossy().into_owned(),
            calls.to_string_lossy().into_owned(),
        ])
        .unwrap();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, &argv);

        assert_eq!(
            list_accounts().unwrap(),
            vec![CodexAccountSummary {
                account: "acct1".to_string(),
                label: Some("Acct1".to_string()),
                plan: Some("team".to_string()),
            }]
        );
        let credentials = resolve_account("acct1", false).unwrap();
        assert_eq!(credentials.access_token, "fixture-token");
        assert_eq!(credentials.chatgpt_account_id, "workspace-fixture");
        assert_eq!(credentials.chatgpt_plan_type.as_deref(), Some("team"));
        let refreshed = resolve_account("acct1", true).unwrap();
        assert_eq!(refreshed.chatgpt_account_id, "workspace-fixture");
        assert_eq!(
            select_account("default_with_capacity").unwrap(),
            CodexAccountSummary {
                account: "acct1".to_string(),
                label: None,
                plan: Some("team".to_string()),
            }
        );

        assert_eq!(
            fs::read_to_string(calls)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            vec![
                "list --format json",
                "resolve --account acct1 --format json",
                "resolve --account acct1 --force-refresh --format json",
                "select --strategy default_with_capacity --format json",
            ]
        );
    }

    #[test]
    fn default_launch_binding_projects_actual_account_and_source() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let mut record = record_with_binding_value(Value::Null);
        record.extra.remove(BINDING_KEY);

        set_initial_binding_with_source(&mut record, Some("account-a"), Some("default_at_launch"))
            .unwrap();

        let view = view_for_record(&record);
        assert_eq!(view.selected_account.as_deref(), Some("account-a"));
        assert_eq!(view.effective_account, None);
        assert_eq!(view.selection_source.as_deref(), Some("default_at_launch"));
    }

    #[test]
    fn broker_supports_current_default_and_excluded_next_selection() {
        let lock = GlobalStateLock::new();
        let tmp = tempfile::TempDir::new().unwrap();
        let script = tmp.path().join("broker");
        let calls = tmp.path().join("calls");
        fs::write(
            &script,
            r#"#!/bin/sh
calls=$1
shift
printf '%s\n' "$*" >> "$calls"
printf '%s\n' '{"schema_version":"agent-session.codex-auth-broker.v1","account":"account-b"}'
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let argv = serde_json::to_string(&vec![
            script.to_string_lossy().into_owned(),
            calls.to_string_lossy().into_owned(),
        ])
        .unwrap();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, &argv);

        assert_eq!(
            select_account("current_default").unwrap().account,
            "account-b"
        );
        assert_eq!(
            select_next_account("account-a", &["account-c".to_string()])
                .unwrap()
                .unwrap()
                .account,
            "account-b"
        );
        assert_eq!(
            fs::read_to_string(calls)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            vec![
                "select --strategy current_default --format json",
                "select --strategy next_with_capacity --after account-a --exclude account-c --format json",
            ]
        );
    }

    #[test]
    fn automatic_failover_queues_a_source_tagged_next_account() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let binding = json!({
            "schema_version": BINDING_SCHEMA_VERSION,
            "selected_account": "account-a",
            "selection_source": "default_at_launch",
            "revision": 1,
            "state": "bound",
            "applied_runtime_id": "runtime-binding-fixture",
            "updated_at": "2030-01-01T00:00:00Z"
        });
        let (context, record) = persist_record(&tmp, binding);
        let _guard = acquire_session_record_lock(&context, &record.id).unwrap();
        let mut current = load_session_record(&context, &record.id).unwrap();

        queue_auto_failover_locked(&context, &mut current, "account-b").unwrap();

        let persisted = load_session_record(&context, &record.id).unwrap();
        let next = decode_next(&persisted);
        let DecodedNext::Valid(next) = next else {
            panic!("automatic failover did not persist a valid next account");
        };
        assert_eq!(next.account, "account-b");
        assert_eq!(next.selection_source.as_deref(), Some("auto_failover"));
        assert_eq!(
            view_for_record(&persisted).selected_account.as_deref(),
            Some("account-a")
        );
    }

    #[test]
    fn automatic_apply_identity_never_consumes_a_superseding_explicit_intent() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        {
            let _guard = acquire_session_record_lock(&context, &record.id).unwrap();
            let mut current = load_session_record(&context, &record.id).unwrap();
            queue_auto_failover_locked(&context, &mut current, "acct2").unwrap();
        }
        let expected = next_account_identity(&reload(&context, &record.id))
            .unwrap()
            .expect("automatic failover identity");

        queue_next_account(&context, &record.id, "runtime-binding-fixture", "omega").unwrap();

        assert!(
            begin_next_apply_if_unchanged(
                &context,
                &record.id,
                "runtime-binding-fixture",
                &expected,
            )
            .unwrap()
            .is_none(),
            "stale automatic approval must not consume a newer explicit intent"
        );
        let current = reload(&context, &record.id);
        let next = view_for_record(&current)
            .next
            .expect("explicit intent remains queued for the live idle probe");
        assert_eq!(next.account.as_deref(), Some("omega"));
        assert_eq!(next.state, "queued");
    }

    #[test]
    fn broker_failure_contracts_are_bounded_and_fail_closed() {
        let lock = GlobalStateLock::new();
        let tmp = tempfile::TempDir::new().unwrap();
        let script = tmp.path().join("failing-broker");
        fs::write(
            &script,
            r#"#!/bin/sh
mode=$1
shift
case "$mode" in
  future-list)
    printf '%s\n' '{"schema_version":"agent-session.codex-auth-broker.v2","accounts":[]}'
    ;;
  mismatch-resolve)
    printf '%s\n' '{"schema_version":"agent-session.codex-auth-broker.v1","account":"acct2","access_token":"fixture-token","chatgpt_account_id":"workspace-fixture"}'
    ;;
  invalid-select)
    printf '%s\n' '{"schema_version":"agent-session.codex-auth-broker.v1","account":"../auth.json"}'
    ;;
  unsafe-list)
    printf '%s\n' '{"schema_version":"agent-session.codex-auth-broker.v1","accounts":[{"account":"--format"}]}'
    ;;
  *) exit 2 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();

        let future_argv = serde_json::to_string(&vec![
            script.to_string_lossy().into_owned(),
            "future-list".to_string(),
        ])
        .unwrap();
        let broker = EnvGuard::set(&lock, BROKER_ENV, &future_argv);
        assert_eq!(
            list_accounts().unwrap_err().code(),
            "codex-account-broker-invalid-response"
        );
        drop(broker);

        // An unsafe listed nickname is a broker fault, not a client error.
        let unsafe_list_argv = serde_json::to_string(&vec![
            script.to_string_lossy().into_owned(),
            "unsafe-list".to_string(),
        ])
        .unwrap();
        let broker = EnvGuard::set(&lock, BROKER_ENV, &unsafe_list_argv);
        assert_eq!(
            list_accounts().unwrap_err().code(),
            "codex-account-broker-invalid-response"
        );
        drop(broker);

        let mismatch_argv = serde_json::to_string(&vec![
            script.to_string_lossy().into_owned(),
            "mismatch-resolve".to_string(),
        ])
        .unwrap();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, &mismatch_argv);
        let error = match resolve_account("acct1", false) {
            Ok(_) => panic!("mismatched broker account must be rejected"),
            Err(error) => error,
        };
        assert_eq!(error.code(), "codex-account-broker-invalid-response");
        drop(_broker);

        let invalid_select_argv = serde_json::to_string(&vec![
            script.to_string_lossy().into_owned(),
            "invalid-select".to_string(),
        ])
        .unwrap();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, &invalid_select_argv);
        assert_eq!(
            select_account("default_with_capacity").unwrap_err().code(),
            "codex-account-broker-invalid-response"
        );
    }

    fn persisted_bound(tmp: &tempfile::TempDir) -> (CliContext, SessionRecord) {
        persist_record(tmp, valid_binding("bound"))
    }

    fn reload(context: &CliContext, id: &str) -> SessionRecord {
        load_session_record(context, id).unwrap()
    }

    fn mark_waiting(context: &CliContext, record: &SessionRecord) {
        for (event_id, kind) in [
            ("next-account-turn-started", "turn_started"),
            ("next-account-turn-completed", "turn_completed"),
        ] {
            let event = serde_json::from_value(json!({
                "schema_version": crate::activity::TURN_EVENT_VERSION,
                "event_id": event_id,
                "runtime_id": "runtime-binding-fixture",
                "provider": "codex",
                "provider_turn_id": "turn-next-account",
                "kind": kind,
                "confidence": "authoritative"
            }))
            .unwrap();
            crate::activity::ingest_event(context, &record.id, event).unwrap();
        }
    }

    #[test]
    fn next_intent_projection_is_absent_by_default() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (_context, record) = persisted_bound(&tmp);
        let view = view_for_record(&record);
        assert_eq!(view.state, "bound");
        assert!(view.next.is_none());
        let json = serde_json::to_value(&view).unwrap();
        assert!(
            json.get("next").is_none(),
            "the next field must be omitted when no intent is queued"
        );
    }

    #[test]
    fn failed_refresh_restore_keeps_the_exact_bound_identity_retryable() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);

        let attempt =
            begin_refresh_binding(&context, &record.id, "runtime-binding-fixture", "acct1")
                .unwrap();
        assert_eq!(attempt.revision(), 8);
        let view = restore_binding_after_refresh_failure(
            &context,
            &record.id,
            "runtime-binding-fixture",
            "acct1",
            attempt,
        )
        .unwrap();

        assert_eq!(view.state, "bound");
        assert_eq!(view.selected_account.as_deref(), Some("acct1"));
        assert_eq!(view.revision, 8);
        assert_eq!(
            view.applied_runtime_id.as_deref(),
            Some("runtime-binding-fixture")
        );
        assert!(ensure_input_allowed(&reload(&context, &record.id)).is_ok());
    }

    #[test]
    fn failed_refresh_restore_cannot_overwrite_a_newer_account_switch() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        let attempt =
            begin_refresh_binding(&context, &record.id, "runtime-binding-fixture", "acct1")
                .unwrap();
        mark_waiting(&context, &record);
        begin_switch_binding(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();

        let error = restore_binding_after_refresh_failure(
            &context,
            &record.id,
            "runtime-binding-fixture",
            "acct1",
            attempt,
        )
        .unwrap_err();

        assert_eq!(error.code(), "codex-account-binding-superseded");
        let view = view_for_record(&reload(&context, &record.id));
        assert_eq!(view.state, "pending");
        assert_eq!(view.selected_account.as_deref(), Some("acct2"));
    }

    #[test]
    fn queue_next_account_records_queued_without_changing_current() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        let view =
            queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        assert_eq!(view.state, "bound");
        assert_eq!(view.selected_account.as_deref(), Some("acct1"));
        let next = view.next.expect("queued next intent present");
        assert_eq!(next.account.as_deref(), Some("acct2"));
        assert_eq!(next.state, "queued");
        assert_eq!(next.revision, 1);
        assert_eq!(
            selected_account(&reload(&context, &record.id)).as_deref(),
            Some("acct1"),
            "the applied account stays authoritative while a next account is queued"
        );
    }

    #[test]
    fn queued_account_can_establish_an_unbound_sessions_initial_binding() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, mut record) = persisted_bound(&tmp);
        record.extra.remove(BINDING_KEY);
        write_session_record(&context, &record).unwrap();

        let queued = queue_next_account_with_unbound(
            &context,
            &record.id,
            "runtime-binding-fixture",
            "acct2",
        )
        .unwrap();
        assert_eq!(queued.state, "unbound");
        assert!(queued.selected_account.is_none());
        assert_eq!(
            queued
                .next
                .as_ref()
                .and_then(|next| next.account.as_deref()),
            Some("acct2")
        );
        assert_eq!(queued.next.as_ref().map(|next| next.state), Some("queued"));

        let applying = begin_next_apply(&context, &record.id, "runtime-binding-fixture")
            .unwrap()
            .expect("queued account is drainable");
        assert_eq!(applying.account, "acct2");
        assert_eq!(applying.revision, 1);
        let intent_id = applying.intent_id.expect("intent identity");
        let bound = finish_next_apply(
            &context,
            &record.id,
            "runtime-binding-fixture",
            "acct2",
            1,
            &intent_id,
            Ok(()),
        )
        .unwrap();
        assert_eq!(bound.state, "bound");
        assert_eq!(bound.selected_account.as_deref(), Some("acct2"));
        assert_eq!(
            bound.applied_runtime_id.as_deref(),
            Some("runtime-binding-fixture")
        );
        assert!(bound.next.is_none());
    }

    #[test]
    fn unbound_queue_opt_in_queues_repair_but_keeps_blocked_binding_states() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);

        for (case, binding, state) in [
            ("pending", valid_binding("pending"), "pending"),
            ("failed", valid_binding("failed"), "failed"),
            (
                "malformed",
                Value::String("malformed-binding".to_string()),
                "invalid",
            ),
        ] {
            let tmp = tempfile::TempDir::new().unwrap();
            let (context, record) = persist_record(&tmp, binding.clone());
            let error =
                queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2")
                    .unwrap_err();
            assert_eq!(error.code(), "codex-account-not-bound", "{case}");
            assert_eq!(error.details().unwrap()["state"], state, "{case}");
            assert!(!reload(&context, &record.id).extra.contains_key(NEXT_KEY));

            let queued = queue_next_account_with_unbound(
                &context,
                &record.id,
                "runtime-binding-fixture",
                "acct2",
            )
            .unwrap();
            assert_eq!(queued.next.map(|next| next.state), Some("queued"), "{case}");

            let current = reload(&context, &record.id);
            assert_eq!(current.extra.get(BINDING_KEY), Some(&binding), "{case}");
            assert_eq!(queued_switch_repair(&current).as_deref(), Some("acct2"));
            assert!(ensure_input_allowed(&current).is_err(), "{case}");
        }
    }

    #[test]
    fn queued_repair_promotes_like_an_immediate_switch_under_the_same_fences() {
        let lock = GlobalStateLock::new();
        let broker_dir = tempfile::TempDir::new().unwrap();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, &listing_broker(&broker_dir, "acct1"));
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        rebuild_daemon_with_failed_rebind(&context, &record);
        queue_next_account_with_unbound(&context, &record.id, "runtime-binding-fixture", "acct1")
            .unwrap();

        let error = begin_queued_switch_repair(&context, &record.id, "stale-launch").unwrap_err();
        assert_eq!(error.code(), "codex-account-session-incarnation-conflict");
        let mut busy = reload(&context, &record.id);
        record_input_fence_locked(&context, &mut busy).unwrap();
        let error = begin_queued_switch_repair(&context, &record.id, "runtime-binding-fixture")
            .unwrap_err();
        assert_eq!(error.code(), "codex-account-session-busy");
        mark_waiting(&context, &record);

        let (account, revision) =
            begin_queued_switch_repair(&context, &record.id, "runtime-binding-fixture")
                .unwrap()
                .expect("queued repair is promoted");
        assert_eq!((account.as_str(), revision), ("acct1", 8));
        let pending = view_for_record(&reload(&context, &record.id));
        assert_eq!(pending.state, "pending");
        assert!(pending.next.is_none());
        assert!(
            begin_queued_switch_repair(&context, &record.id, "runtime-binding-fixture")
                .unwrap()
                .is_none()
        );

        let bound = finish_binding(
            &context,
            &record.id,
            "runtime-binding-fixture",
            &account,
            revision,
            Ok(()),
        )
        .unwrap();
        assert_eq!(bound.state, "bound");
        assert!(ensure_input_allowed(&reload(&context, &record.id)).is_ok());
    }

    #[test]
    fn ready_bindings_and_automatic_intents_are_not_promoted_as_repairs() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        assert!(queued_switch_repair(&reload(&context, &record.id)).is_none());

        let mut failed = record_with_binding_value(valid_binding("failed"));
        store_next(
            &mut failed,
            &DurableNextAccount {
                schema_version: NEXT_SCHEMA_VERSION.to_string(),
                account: "acct2".to_string(),
                selection_source: Some("auto_failover".to_string()),
                revision: 1,
                intent_id: None,
                state: "queued".to_string(),
                applying_runtime_id: None,
                failure_reason: None,
                updated_at: "2030-01-01T00:00:00Z".to_string(),
            },
        )
        .unwrap();
        assert!(queued_switch_repair(&failed).is_none());
    }

    #[test]
    fn failed_unbound_apply_stays_unbound_and_fences_input() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, mut record) = persisted_bound(&tmp);
        record.extra.remove(BINDING_KEY);
        write_session_record(&context, &record).unwrap();

        queue_next_account_with_unbound(&context, &record.id, "runtime-binding-fixture", "acct2")
            .unwrap();
        let applying = begin_next_apply(&context, &record.id, "runtime-binding-fixture")
            .unwrap()
            .expect("queued account is drainable");
        let intent_id = applying.intent_id.expect("intent identity");
        let view = finish_next_apply(
            &context,
            &record.id,
            "runtime-binding-fixture",
            "acct2",
            1,
            &intent_id,
            Err("refresh_failed"),
        )
        .unwrap();

        assert_eq!(view.state, "unbound");
        assert!(view.selected_account.is_none());
        assert!(view.applied_runtime_id.is_none());
        let next = view.next.expect("failed unbound intent remains visible");
        assert_eq!(next.state, "failed");
        assert_eq!(next.failure_reason.as_deref(), Some("refresh_failed"));
        assert_eq!(
            ensure_input_allowed(&reload(&context, &record.id))
                .unwrap_err()
                .code(),
            "codex-account-next-pending"
        );
    }

    #[test]
    fn selecting_current_account_cancels_queued_next() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        let view =
            queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct1").unwrap();
        assert!(
            view.next.is_none(),
            "selecting the current account cancels the queued intent"
        );
        assert_eq!(view.selected_account.as_deref(), Some("acct1"));
    }

    #[test]
    fn newer_choice_supersedes_queued_next() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        let view =
            queue_next_account(&context, &record.id, "runtime-binding-fixture", "omega").unwrap();
        let next = view.next.expect("superseding next intent present");
        assert_eq!(next.account.as_deref(), Some("omega"));
        assert_eq!(next.revision, 2);
        assert_eq!(next.state, "queued");
    }

    #[test]
    fn queued_next_fences_input_until_applied_or_cancelled() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        assert!(ensure_input_allowed(&reload(&context, &record.id)).is_ok());
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        assert_eq!(
            ensure_input_allowed(&reload(&context, &record.id))
                .unwrap_err()
                .code(),
            "codex-account-next-pending"
        );
        cancel_next_account(
            &context,
            &record.id,
            "runtime-binding-fixture",
            Some("acct2"),
            Some(1),
        )
        .unwrap();
        assert!(ensure_input_allowed(&reload(&context, &record.id)).is_ok());
    }

    #[test]
    fn queued_next_allows_terminal_submission_but_still_fences_a_new_turn() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        let queued = reload(&context, &record.id);

        assert!(
            ensure_terminal_input_allowed(&queued).is_ok(),
            "terminal input must reach the TUI so an active turn can emit turn/steer"
        );
        assert_eq!(
            ensure_input_allowed(&queued).unwrap_err().code(),
            "codex-account-next-pending",
            "the structured turn/start boundary remains fenced"
        );
    }

    #[test]
    fn cancel_next_account_rejects_a_newer_intent_without_clearing_it() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "omega").unwrap();

        let error = cancel_next_account(
            &context,
            &record.id,
            "runtime-binding-fixture",
            Some("acct2"),
            Some(1),
        )
        .unwrap_err();
        assert_eq!(error.code(), "codex-account-next-superseded");
        let next = view_for_record(&reload(&context, &record.id))
            .next
            .expect("newer intent must remain");
        assert_eq!(next.account.as_deref(), Some("omega"));
        assert_eq!(next.revision, 2);

        cancel_next_account(
            &context,
            &record.id,
            "runtime-binding-fixture",
            Some("omega"),
            Some(2),
        )
        .unwrap();
        assert!(
            view_for_record(&reload(&context, &record.id))
                .next
                .is_none()
        );
    }

    #[test]
    fn account_intent_cas_rejects_snapshot_overwrite_and_same_tuple_aba() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);

        let absent = next_account_identity(&reload(&context, &record.id)).unwrap();
        assert!(absent.is_none());
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "omega").unwrap();
        let overwrite = queue_next_account_if_unchanged(
            &context,
            &record.id,
            "runtime-binding-fixture",
            "acct2",
            absent.as_ref(),
            "reserved-account-intent-0001",
        )
        .unwrap_err();
        assert_eq!(overwrite.code(), "codex-account-next-superseded");
        let newer = next_account_identity(&reload(&context, &record.id))
            .unwrap()
            .expect("newer intent");
        assert_eq!(newer.account, "omega");

        cancel_next_account(
            &context,
            &record.id,
            "runtime-binding-fixture",
            Some("omega"),
            Some(newer.revision),
        )
        .unwrap();
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "omega").unwrap();
        let replacement = next_account_identity(&reload(&context, &record.id))
            .unwrap()
            .expect("replacement intent");
        assert_eq!(replacement.account, newer.account);
        assert_eq!(replacement.revision, newer.revision);
        assert_ne!(
            replacement.intent_id, newer.intent_id,
            "clearing and re-queueing the same account must create a new CAS identity"
        );

        let stale_cancel = cancel_next_account_if_matches(
            &context,
            &record.id,
            "runtime-binding-fixture",
            Some(&newer),
        )
        .unwrap_err();
        assert_eq!(stale_cancel.code(), "codex-account-next-superseded");
        assert_eq!(
            next_account_identity(&reload(&context, &record.id))
                .unwrap()
                .expect("replacement survives"),
            replacement
        );
    }

    #[test]
    fn malformed_next_intent_fails_closed_and_is_visible() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let mut record = record_with_binding_value(valid_binding("bound"));
        record.extra.insert(
            NEXT_KEY.to_string(),
            json!({
                "schema_version": "agent-session.codex-account-next.v2",
                "account": "acct2",
                "revision": 1,
                "state": "queued",
                "updated_at": "2030-01-01T00:00:00Z"
            }),
        );
        let next = view_for_record(&record)
            .next
            .expect("malformed next intent surfaces as failed");
        assert_eq!(next.state, "failed");
        assert_eq!(next.failure_reason.as_deref(), Some("next_invalid"));
        assert_eq!(
            ensure_input_allowed(&record).unwrap_err().code(),
            "codex-account-next-pending"
        );
    }

    #[test]
    fn apply_lifecycle_success_promotes_next_to_current_and_clears_it() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        let apply = begin_next_apply(&context, &record.id, "runtime-binding-fixture").unwrap();
        let apply = apply.expect("queued apply");
        assert_eq!(apply.account, "acct2");
        assert_eq!(apply.revision, 1);
        let intent_id = apply.intent_id.expect("intent id");
        assert_eq!(
            ensure_input_allowed(&reload(&context, &record.id))
                .unwrap_err()
                .code(),
            "codex-account-next-pending",
            "input stays fenced while the queued account is applying"
        );
        let view = finish_next_apply(
            &context,
            &record.id,
            "runtime-binding-fixture",
            "acct2",
            1,
            &intent_id,
            Ok(()),
        )
        .unwrap();
        assert_eq!(view.selected_account.as_deref(), Some("acct2"));
        assert_eq!(view.state, "bound");
        assert_eq!(
            view.revision, 8,
            "the applied binding revision advances on apply"
        );
        assert!(view.next.is_none(), "a successful apply clears the intent");
        assert!(ensure_input_allowed(&reload(&context, &record.id)).is_ok());
    }

    #[test]
    fn apply_failure_is_visible_and_keeps_input_fenced() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        let intent_id = begin_next_apply(&context, &record.id, "runtime-binding-fixture")
            .unwrap()
            .expect("queued apply")
            .intent_id
            .expect("intent id");
        let view = finish_next_apply(
            &context,
            &record.id,
            "runtime-binding-fixture",
            "acct2",
            1,
            &intent_id,
            Err("refresh_failed"),
        )
        .unwrap();
        assert_eq!(
            view.selected_account.as_deref(),
            Some("acct1"),
            "a failed apply never changes the applied account"
        );
        let next = view.next.expect("a failed intent stays visible");
        assert_eq!(next.state, "failed");
        assert_eq!(next.failure_reason.as_deref(), Some("refresh_failed"));
        assert_eq!(
            ensure_input_allowed(&reload(&context, &record.id))
                .unwrap_err()
                .code(),
            "codex-account-next-pending"
        );
        assert_eq!(
            begin_next_apply(&context, &record.id, "runtime-binding-fixture").unwrap(),
            None,
            "a failed intent is not re-driven without an explicit retry"
        );
    }

    #[test]
    fn restart_recovery_requeues_in_flight_apply() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        begin_next_apply(&context, &record.id, "runtime-binding-fixture").unwrap();
        let mut current = reload(&context, &record.id);
        assert_eq!(view_for_record(&current).next.unwrap().state, "applying");
        recover_next_after_restart(&context, &mut current).unwrap();
        assert_eq!(
            view_for_record(&current)
                .next
                .expect("recovered intent")
                .state,
            "queued"
        );
        assert_eq!(
            pending_next_apply(&current).unwrap(),
            Some(("acct2".to_string(), 1)),
            "a recovered intent is drainable again"
        );
    }

    #[test]
    fn control_reconnect_persists_in_flight_next_recovery() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        begin_next_apply(&context, &record.id, "runtime-binding-fixture").unwrap();

        let prepared =
            prepare_control_reconnect(&context, &record.id, "runtime-binding-fixture").unwrap();
        assert_eq!(
            view_for_record(&prepared)
                .next
                .expect("recovered next intent")
                .state,
            "queued"
        );
        let persisted = reload(&context, &record.id);
        assert_eq!(
            pending_next_apply(&persisted).unwrap(),
            Some(("acct2".to_string(), 1)),
            "daemon reconnect must persist a drainable recovered intent"
        );
    }

    #[test]
    fn immediate_switch_supersedes_an_applying_next_intent() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        let intent_id = begin_next_apply(&context, &record.id, "runtime-binding-fixture")
            .unwrap()
            .expect("queued apply")
            .intent_id
            .expect("intent id");
        mark_waiting(&context, &record);

        begin_switch_binding(&context, &record.id, "runtime-binding-fixture", "acct1").unwrap();
        let current = reload(&context, &record.id);
        assert!(
            view_for_record(&current).next.is_none(),
            "selecting the applied account supersedes an in-flight next intent"
        );
        assert_eq!(
            finish_next_apply(
                &context,
                &record.id,
                "runtime-binding-fixture",
                "acct2",
                1,
                &intent_id,
                Ok(()),
            )
            .unwrap_err()
            .code(),
            "codex-account-next-superseded"
        );
    }

    #[test]
    fn immediate_switch_clears_a_failed_next_intent() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        let intent_id = begin_next_apply(&context, &record.id, "runtime-binding-fixture")
            .unwrap()
            .expect("queued apply")
            .intent_id
            .expect("intent id");
        finish_next_apply(
            &context,
            &record.id,
            "runtime-binding-fixture",
            "acct2",
            1,
            &intent_id,
            Err("refresh_failed"),
        )
        .unwrap();
        mark_waiting(&context, &record);

        begin_switch_binding(&context, &record.id, "runtime-binding-fixture", "acct1").unwrap();
        assert!(
            view_for_record(&reload(&context, &record.id))
                .next
                .is_none(),
            "retrying the applied account explicitly repairs failed next state"
        );
    }

    #[test]
    fn stale_worker_cannot_finish_after_supersession() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        let intent_id = begin_next_apply(&context, &record.id, "runtime-binding-fixture")
            .unwrap()
            .expect("queued apply")
            .intent_id
            .expect("intent id");
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "omega").unwrap();
        let error = finish_next_apply(
            &context,
            &record.id,
            "runtime-binding-fixture",
            "acct2",
            1,
            &intent_id,
            Ok(()),
        )
        .unwrap_err();
        assert_eq!(error.code(), "codex-account-next-superseded");
        let view = view_for_record(&reload(&context, &record.id));
        assert_eq!(view.selected_account.as_deref(), Some("acct1"));
        assert_eq!(view.next.unwrap().account.as_deref(), Some("omega"));
    }

    #[test]
    fn stale_worker_cannot_finish_after_cancel_and_requeue() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        let stale_intent_id = begin_next_apply(&context, &record.id, "runtime-binding-fixture")
            .unwrap()
            .expect("queued apply")
            .intent_id
            .expect("intent id");
        // Cancel by selecting the current account, then re-queue the same one.
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct1").unwrap();
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        let error = finish_next_apply(
            &context,
            &record.id,
            "runtime-binding-fixture",
            "acct2",
            1,
            &stale_intent_id,
            Ok(()),
        )
        .unwrap_err();
        assert_eq!(
            error.code(),
            "codex-account-next-superseded",
            "a stale worker cannot complete against a re-queued intent it does not own"
        );
    }

    #[test]
    fn stale_apply_completion_cannot_cross_same_account_revision_intent_aba() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        for stale_result in [Ok(()), Err("refresh_failed")] {
            let tmp = tempfile::TempDir::new().unwrap();
            let (context, record) = persisted_bound(&tmp);
            queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
            let stale = begin_next_apply(&context, &record.id, "runtime-binding-fixture")
                .unwrap()
                .expect("stale apply");
            let stale_intent_id = stale.intent_id.expect("stale intent id");

            let mut current = reload(&context, &record.id);
            store_next(
                &mut current,
                &DurableNextAccount {
                    schema_version: NEXT_SCHEMA_VERSION.to_string(),
                    account: "acct2".to_string(),
                    selection_source: Some("explicit".to_string()),
                    revision: 1,
                    intent_id: Some("replacement-intent".to_string()),
                    state: "applying".to_string(),
                    applying_runtime_id: Some("runtime-binding-fixture".to_string()),
                    failure_reason: None,
                    updated_at: "2030-01-01T00:00:01Z".to_string(),
                },
            )
            .unwrap();
            write_session_record(&context, &current).unwrap();

            let error = finish_next_apply(
                &context,
                &record.id,
                "runtime-binding-fixture",
                "acct2",
                1,
                &stale_intent_id,
                stale_result,
            )
            .unwrap_err();
            assert_eq!(error.code(), "codex-account-next-superseded");
            assert_eq!(
                next_account_identity(&reload(&context, &record.id))
                    .unwrap()
                    .expect("replacement")
                    .intent_id
                    .as_deref(),
                Some("replacement-intent"),
                "stale success and failure completion must preserve the replacement"
            );
        }
    }

    #[test]
    fn legacy_queued_intent_mints_identity_before_entering_applying() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        let mut current = reload(&context, &record.id);
        store_next(
            &mut current,
            &DurableNextAccount {
                schema_version: NEXT_SCHEMA_VERSION.to_string(),
                account: "acct2".to_string(),
                selection_source: None,
                revision: 1,
                intent_id: None,
                state: "queued".to_string(),
                applying_runtime_id: None,
                failure_reason: None,
                updated_at: "2030-01-01T00:00:00Z".to_string(),
            },
        )
        .unwrap();
        write_session_record(&context, &current).unwrap();

        let apply = begin_next_apply(&context, &record.id, "runtime-binding-fixture")
            .unwrap()
            .expect("v1 compatibility apply");
        let intent_id = apply.intent_id.expect("minted intent id");
        let persisted = next_account_identity(&reload(&context, &record.id))
            .unwrap()
            .expect("persisted apply");
        assert_eq!(persisted.intent_id.as_deref(), Some(intent_id.as_str()));
        finish_next_apply(
            &context,
            &record.id,
            "runtime-binding-fixture",
            "acct2",
            1,
            &intent_id,
            Ok(()),
        )
        .unwrap();
        assert_eq!(
            view_for_record(&reload(&context, &record.id))
                .selected_account
                .as_deref(),
            Some("acct2")
        );
    }

    #[test]
    fn stale_session_incarnation_cannot_queue_next() {
        let lock = GlobalStateLock::new();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, r#"["/configured/broker"]"#);
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        let error = queue_next_account(&context, &record.id, "stale-launch", "acct2").unwrap_err();
        assert_eq!(error.code(), "codex-account-session-incarnation-conflict");
        assert!(
            view_for_record(&reload(&context, &record.id))
                .next
                .is_none()
        );
    }

    /// Replays a daemon rebuild: the reconnect fence republishes the bound
    /// account as `pending` and the new control's startup rebind fails.
    fn rebuild_daemon_with_failed_rebind(context: &CliContext, record: &SessionRecord) {
        let prepared =
            prepare_control_reconnect(context, &record.id, "runtime-binding-fixture").unwrap();
        let (account, revision) = account_for_control_rebind(&prepared).unwrap().unwrap();
        let view = finish_binding(
            context,
            &record.id,
            "runtime-binding-fixture",
            &account,
            revision,
            Err("apply_failed"),
        )
        .unwrap();
        assert_eq!(view.state, "failed");
    }

    /// A broker argv that lists only `account`.
    fn listing_broker(dir: &tempfile::TempDir, account: &str) -> String {
        let script = dir.path().join("broker");
        let listing = json!({
            "schema_version": BROKER_SCHEMA_VERSION,
            "accounts": [{ "account": account }]
        });
        fs::write(
            &script,
            format!("#!/bin/sh\n[ \"$1\" = list ] || exit 2\nprintf '%s\\n' '{listing}'\n"),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        serde_json::to_string(&[script.to_string_lossy()]).unwrap()
    }

    #[test]
    fn repair_of_an_account_the_broker_no_longer_lists_is_rejected_before_mutation() {
        let lock = GlobalStateLock::new();
        let broker_dir = tempfile::TempDir::new().unwrap();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, &listing_broker(&broker_dir, "acct2"));
        for (case, binding) in [
            ("failed", valid_binding("failed")),
            ("pending", valid_binding("pending")),
        ] {
            let tmp = tempfile::TempDir::new().unwrap();
            let (context, record) = persist_record(&tmp, binding.clone());
            // The HTTP route, busy opt-in queue included, runs this precheck too.
            let error = crate::session_account::codex_switch_precheck(
                &context,
                &record,
                "runtime-binding-fixture",
                "acct1",
            )
            .unwrap_err();
            assert_eq!(error.code(), "codex-account-unknown", "{case}");

            let error = crate::session_account::switch_unjournaled(
                &context,
                &record.id,
                "acct1",
                None,
                std::path::Path::new("tmux"),
            )
            .unwrap_err();
            assert_eq!(error.code(), "codex-account-unknown", "{case}");
            let current = reload(&context, &record.id);
            assert_eq!(current.extra.get(BINDING_KEY), Some(&binding), "{case}");
            assert!(!current.extra.contains_key(NEXT_KEY), "{case}");
        }

        // Re-selecting the account bound to this runtime still cancels a
        // queued switch without the broker listing it.
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        queue_next_account(&context, &record.id, "runtime-binding-fixture", "acct2").unwrap();
        let switched = crate::session_account::switch_unjournaled(
            &context,
            &record.id,
            "acct1",
            None,
            std::path::Path::new("tmux"),
        )
        .unwrap();
        let switched = serde_json::to_value(&switched).unwrap();
        assert_eq!(switched["codex_account"]["state"], "bound");
        assert!(switched["codex_account"].get("next").is_none());
    }

    #[test]
    fn queued_repair_rechecks_serve_roster_before_promoting_the_intent() {
        let lock = GlobalStateLock::new();
        let broker_dir = tempfile::TempDir::new().unwrap();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, &listing_broker(&broker_dir, "acct2"));
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record) = persisted_bound(&tmp);
        rebuild_daemon_with_failed_rebind(&context, &record);
        mark_waiting(&context, &record);
        queue_next_account_with_unbound(&context, &record.id, "runtime-binding-fixture", "acct1")
            .unwrap();
        let before =
            fs::read(crate::session_dir(&context, &record.id).join("session.json")).unwrap();

        let error = begin_queued_switch_repair(&context, &record.id, "runtime-binding-fixture")
            .unwrap_err();
        assert_eq!(error.code(), "codex-account-unknown");
        assert_eq!(
            fs::read(crate::session_dir(&context, &record.id).join("session.json")).unwrap(),
            before,
            "a removed account cannot change the binding or consume the repair intent"
        );
    }

    #[test]
    fn cli_switch_queues_repair_of_a_binding_blocked_after_daemon_rebuild() {
        let lock = GlobalStateLock::new();
        // A repair is not a re-selection of a bound account, so the CLI lists it.
        let broker_dir = tempfile::TempDir::new().unwrap();
        let _broker = EnvGuard::set(&lock, BROKER_ENV, &listing_broker(&broker_dir, "acct1"));
        for case in ["failed-after-rebuild", "malformed"] {
            let tmp = tempfile::TempDir::new().unwrap();
            let (context, record) = persisted_bound(&tmp);
            if case == "malformed" {
                let mut current = reload(&context, &record.id);
                current
                    .extra
                    .insert(BINDING_KEY.to_string(), json!("malformed-binding"));
                write_session_record(&context, &current).unwrap();
            } else {
                rebuild_daemon_with_failed_rebind(&context, &record);
            }
            let blocked = reload(&context, &record.id);
            assert_eq!(
                ensure_input_allowed(&blocked).unwrap_err().code(),
                "codex-account-not-bound",
                "{case}"
            );

            let switched = crate::session_account::switch_unjournaled(
                &context,
                &record.id,
                "acct1",
                None,
                std::path::Path::new("tmux"),
            )
            .unwrap_or_else(|err| panic!("{case}: CLI switch failed: {}", err.code()));
            let switched = serde_json::to_value(&switched).unwrap();
            assert_eq!(
                switched["session_incarnation"], "runtime-binding-fixture",
                "{case}"
            );
            assert_eq!(
                switched["codex_account"]["next"]["account"], "acct1",
                "{case}"
            );
            assert_eq!(
                switched["codex_account"]["next"]["state"], "queued",
                "{case}"
            );

            // Queuing the repair never unblocks the binding by itself.
            let current = reload(&context, &record.id);
            assert_eq!(
                current.extra.get(BINDING_KEY),
                blocked.extra.get(BINDING_KEY),
                "{case}"
            );
            assert!(ensure_input_allowed(&current).is_err(), "{case}");
        }
    }
}

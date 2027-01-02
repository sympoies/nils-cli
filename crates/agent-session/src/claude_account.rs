//! Per-session Claude account binding over the provider-neutral account
//! broker contract (`agent-session.account-broker.v2`).
//!
//! Claude Code has no public way to inject credentials into a running process,
//! but it honors a separate `CLAUDE_CONFIG_DIR` per account. The host broker
//! therefore *materializes* an account directory and returns only its absolute
//! path; no token ever crosses the broker. Durable session state holds the
//! nickname, selection provenance, revision, and the directory path used for
//! the current runtime. HTTP projections never include the path.
//!
//! A bound account is kept for the life of the session: every resume
//! re-materializes the same nickname, and a requested switch is queued as a
//! durable next-account intent that applies on the next launch.

use std::fs;
pub(crate) mod generation;
pub(crate) mod history;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::account_broker::{
    AccountInventory, AccountSummary, BROKER_TIMEOUT, BrokerClient, BrokerProtocol,
};
use crate::send::input_origin::UnansweredInput;
use crate::{CliError, SessionRecord};

pub(crate) const BROKER_SCHEMA_VERSION: &str = "agent-session.account-broker.v2";
pub(crate) const BINDING_SCHEMA_VERSION: &str = "agent-session.claude-account-binding.v1";
pub(crate) const VIEW_SCHEMA_VERSION: &str = "agent-session.claude-account.v1";
pub(crate) const NEXT_SCHEMA_VERSION: &str = "agent-session.claude-account-next.v1";
/// Reason the view reports when the directory the runtime runs in is not the
/// bound account's directory. The relaunch that follows repairs the record, so
/// an admission path treats this one reason as resumable while the view keeps
/// it visible. Every other reason still refuses.
pub(crate) const RUNTIME_CONFIG_DIR_MISMATCH: &str = "runtime_config_dir_mismatch";
const PROVIDER: &str = "claude";
const BINDING_KEY: &str = "claude_account_binding";
const NEXT_KEY: &str = "claude_account_next";
const BROKER_ENV: &str = "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER";
const CREDENTIALS_FILE: &str = ".credentials.json";
const MAX_CONFIG_DIR_BYTES: usize = 4096;

/// Claude speaks the provider-neutral v2 broker protocol.
pub(crate) const BROKER: BrokerClient = BrokerClient {
    provider: PROVIDER,
    display: "Claude",
    env: BROKER_ENV,
    schema: BROKER_SCHEMA_VERSION,
    protocol: BrokerProtocol::ProviderV2,
    unsupported: unsupported_error,
};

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
    config_dir: Option<String>,
    /// Input the last switch dropped before a turn answered it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unanswered_input: Vec<UnansweredInput>,
    /// Cancelling a failed switch keeps its report through the next launch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    carry_unanswered_input: bool,
    updated_at: String,
}

/// Durable intent to run the session on a different account from its next
/// launch. The applied binding stays authoritative until that launch succeeds.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
struct DurableNextAccount {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry_after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry_runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blocking_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure_reason: Option<String>,
    /// Input the last switch dropped before a turn answered it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unanswered_input: Vec<UnansweredInput>,
    schema_version: String,
    account: String,
    revision: u64,
    state: String,
    updated_at: String,
}

enum Decoded<T> {
    Absent,
    Valid(T),
    Invalid,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct ClaudeAccountView {
    schema_version: &'static str,
    pub(crate) supported: bool,
    pub(crate) applicable: bool,
    pub(crate) state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) selected_account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selection_source: Option<String>,
    pub(crate) revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    applied_runtime_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_reason: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unanswered_input: Vec<UnansweredInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<ClaudeNextAccountView>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct ClaudeNextAccountView {
    #[serde(skip_serializing_if = "Option::is_none")]
    blocking_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    revision: u64,
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_reason: Option<String>,
}

pub(crate) type ClaudeAccountInventory = AccountInventory;

#[derive(Deserialize)]
struct BrokerSelectResponse {
    schema_version: String,
    provider: String,
    account: Option<String>,
}

#[derive(Deserialize)]
struct BrokerMaterializeResponse {
    schema_version: String,
    provider: String,
    account: String,
    config_dir: String,
}

pub(crate) fn broker_is_configured() -> bool {
    BROKER.is_configured()
}

/// Public, path-free account projection. `None` keeps every non-Claude
/// session, and every Claude session on a daemon without a Claude broker,
/// byte-identical to the pre-binding contract.
pub(crate) fn view_for_record(record: &SessionRecord) -> Option<ClaudeAccountView> {
    if record.agent != PROVIDER {
        return None;
    }
    let binding = decode_binding(record);
    let next = decode_next(record);
    let eligible = crate::runtime_environment::provider_facts::account_applicable(record);
    let configured = broker_is_configured() && eligible;
    if !configured
        && eligible
        && matches!(binding, Decoded::Absent)
        && matches!(next, Decoded::Absent)
    {
        return None;
    }
    let next_view = match &next {
        Decoded::Absent => None,
        Decoded::Valid(next) => Some(ClaudeNextAccountView {
            blocking_reason: next.blocking_reason.clone(),
            account: Some(next.account.clone()),
            revision: next.revision,
            state: if next.state == "failed" {
                "failed"
            } else {
                "queued"
            },
            failure_reason: next.failure_reason.clone(),
        }),
        Decoded::Invalid => Some(ClaudeNextAccountView {
            blocking_reason: None,
            account: None,
            revision: 0,
            state: "failed",
            failure_reason: Some("next_invalid".to_string()),
        }),
    };
    let mut view = ClaudeAccountView {
        schema_version: VIEW_SCHEMA_VERSION,
        supported: configured,
        applicable: eligible,
        state: "unbound",
        selected_account: None,
        selection_source: None,
        revision: 0,
        applied_runtime_id: None,
        failure_reason: None,
        unanswered_input: Vec::new(),
        next: next_view,
    };
    match binding {
        Decoded::Absent => {}
        Decoded::Invalid => {
            view.state = "failed";
            view.failure_reason = Some("binding_invalid".to_string());
        }
        Decoded::Valid(binding) => {
            view.selected_account = Some(binding.selected_account);
            view.selection_source = binding.selection_source;
            view.revision = binding.revision;
            view.applied_runtime_id = binding.applied_runtime_id;
            view.unanswered_input = binding.unanswered_input;
            // A binding names the account a session uses only while its
            // runtime runs in the binding's directory. A record that still
            // hands the runtime another directory reports the mismatch rather
            // than naming an account the session is not using.
            let bound_dir = binding.config_dir.as_deref().map(PathBuf::from);
            if crate::session_effective_provider_config_dir(record) == bound_dir {
                view.state = "bound";
            } else {
                view.state = "failed";
                view.failure_reason = Some(RUNTIME_CONFIG_DIR_MISMATCH.to_string());
            }
        }
    }
    if let Decoded::Valid(next) = next
        && !next.unanswered_input.is_empty()
    {
        view.unanswered_input = next.unanswered_input;
    }
    if let Some(next) = view.next.as_ref().filter(|next| next.state == "failed") {
        view.state = "failed";
        view.failure_reason = next.failure_reason.clone();
    }
    if !configured {
        view.state = "unsupported";
    }
    Some(view)
}

/// Whether a view's state refuses an operation that ends in a relaunch.
///
/// A directory frozen beside an applied binding is repaired by that relaunch,
/// so refusing would strand the record: the relaunch is the only thing that
/// clears the frozen directory. That reading belongs to the `failed` state
/// alone. A session that cannot use an account at all keeps the same reason
/// beside `unsupported`, and that state has always refused.
pub(crate) fn state_blocks_relaunch(view: &ClaudeAccountView) -> bool {
    let repaired_by_relaunch = view.state == "failed"
        && view.failure_reason.as_deref() == Some(RUNTIME_CONFIG_DIR_MISMATCH);
    view.state != "bound" && !repaired_by_relaunch
}

/// Account directory for the record's current runtime, if it was bound to it.
pub(crate) fn config_dir_for_runtime(record: &SessionRecord) -> Option<PathBuf> {
    if record.agent != PROVIDER {
        return None;
    }
    let Decoded::Valid(binding) = decode_binding(record) else {
        return None;
    };
    let launch_id = record.runtime.as_ref().map(|runtime| &runtime.launch_id)?;
    if binding.state != "bound" || binding.applied_runtime_id.as_ref() != Some(launch_id) {
        return None;
    }
    binding
        .config_dir
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// Identity of the account already applied to this launch.
pub(crate) fn applied_identity(record: &SessionRecord) -> Option<(String, u64)> {
    let Decoded::Valid(binding) = decode_binding(record) else {
        return None;
    };
    let runtime = record.runtime.as_ref()?;
    (record.agent == PROVIDER
        && binding.applied_runtime_id.as_deref() == Some(runtime.launch_id.as_str()))
    .then_some((binding.selected_account, binding.revision))
}

pub(crate) fn account_for_archive(record: &SessionRecord) -> Result<Option<String>, CliError> {
    match decode_binding(record) {
        Decoded::Absent => Ok(None),
        Decoded::Valid(binding) => Ok(Some(binding.selected_account)),
        Decoded::Invalid => Err(invalid_binding_error(record)),
    }
}

pub(crate) fn has_binding_state(record: &SessionRecord) -> bool {
    record.extra.contains_key(BINDING_KEY) || record.extra.contains_key(NEXT_KEY)
}

/// Resolves the account for a fresh daemon-created Claude session. An explicit
/// nickname wins; otherwise the broker's `current_default` is recorded as
/// `default_at_launch`. Without a configured broker the session stays on the
/// host login, exactly as before account binding existed.
pub(crate) fn resolve_initial_account(
    explicit: Option<String>,
) -> Result<Option<(String, &'static str)>, CliError> {
    if let Some(account) = explicit {
        validate_account(&account)?;
        if !broker_is_configured() {
            broker_argv()?;
            return Err(unsupported_error());
        }
        return Ok(Some((account, "explicit")));
    }
    if !broker_is_configured() {
        return Ok(None);
    }
    let inventory = list_accounts()?;
    if !inventory
        .selection_strategies
        .iter()
        .any(|strategy| strategy == "current_default")
    {
        return Ok(None);
    }
    Ok(Some((select_current_default()?, "default_at_launch")))
}

/// Binds a freshly created record to `account` before its first launch.
pub(crate) fn bind_initial(
    record: &mut SessionRecord,
    account: &str,
    selection_source: &str,
) -> Result<(), CliError> {
    validate_account(account)?;
    validate_selection_source(Some(selection_source))?;
    if record.agent != PROVIDER {
        return Err(agent_conflict_error());
    }
    let config_dir = materialize(account)?;
    bind_prepared_initial(record, account, selection_source, &config_dir)
}

/// Bind the exact account root already materialized and checked at admission.
pub(crate) fn bind_prepared_initial(
    record: &mut SessionRecord,
    account: &str,
    selection_source: &str,
    config_dir: &Path,
) -> Result<(), CliError> {
    validate_account(account)?;
    validate_selection_source(Some(selection_source))?;
    validate_config_dir(config_dir, current_euid())?;
    let launch_id = current_launch_id(record)?;
    store_binding(
        record,
        &DurableBinding {
            schema_version: BINDING_SCHEMA_VERSION.to_string(),
            selected_account: account.to_string(),
            selection_source: Some(selection_source.to_string()),
            revision: 1,
            state: "bound".to_string(),
            applied_runtime_id: Some(launch_id),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
            unanswered_input: Vec::new(),
            carry_unanswered_input: false,
            updated_at: jiff::Timestamp::now().to_string(),
        },
    )?;
    generation::capture(record, account);
    Ok(())
}

/// Re-materializes the session's account for a new runtime. A queued next
/// account is applied here; otherwise the bound account is kept. Fails closed
/// when a bound session can no longer reach its broker, so it never silently
/// falls back to the host login.
pub(crate) fn prepare_launch(record: &mut SessionRecord) -> Result<(), CliError> {
    if record.agent != PROVIDER || !has_binding_state(record) {
        return Ok(());
    }
    let binding = match decode_binding(record) {
        Decoded::Absent => None,
        Decoded::Valid(binding) => Some(binding),
        Decoded::Invalid => return Err(invalid_binding_error(record)),
    };
    let next = match decode_next(record) {
        Decoded::Absent => None,
        Decoded::Valid(next) => Some(next),
        Decoded::Invalid => return Err(invalid_binding_error(record)),
    };
    let prepared_next = if next.is_some() {
        // Failed intents are still retryable, but an earlier pre-stop check
        // is not authority to launch with credentials that have since changed.
        prepare_next_credentials(record)?
    } else {
        None
    };
    if broker_argv()?.is_none() {
        return Err(unsupported_error());
    }
    let launch_id = current_launch_id(record)?;
    let (account, selection_source, revision) = match (&binding, &next) {
        (Some(binding), Some(next)) if next.account != binding.selected_account => (
            next.account.clone(),
            Some("explicit".to_string()),
            binding.revision.saturating_add(1).max(next.revision),
        ),
        (None, Some(next)) => (next.account.clone(), Some("explicit".to_string()), 1),
        (Some(binding), _) => (
            binding.selected_account.clone(),
            binding.selection_source.clone(),
            binding.revision,
        ),
        (None, None) => return Ok(()),
    };
    let config_dir = match prepared_next {
        Some(config_dir) => config_dir,
        None => materialize(&account)?,
    };
    record.extra.remove(NEXT_KEY);
    store_binding(
        record,
        &DurableBinding {
            schema_version: BINDING_SCHEMA_VERSION.to_string(),
            selected_account: account.clone(),
            selection_source,
            revision,
            state: "bound".to_string(),
            applied_runtime_id: Some(launch_id),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
            unanswered_input: next
                .map(|next| next.unanswered_input)
                .filter(|input| !input.is_empty())
                .or_else(|| {
                    binding
                        .filter(|b| b.carry_unanswered_input)
                        .map(|b| b.unanswered_input)
                })
                .unwrap_or_default(),
            carry_unanswered_input: false,
            updated_at: jiff::Timestamp::now().to_string(),
        },
    )?;
    generation::capture(record, &account);
    Ok(())
}

/// Durably queues `account` for the session's next launch. Requesting the
/// currently bound account cancels any queued intent instead.
pub(crate) fn queue_next(record: &mut SessionRecord, account: &str) -> Result<(), CliError> {
    validate_account(account)?;
    if record.agent != PROVIDER {
        return Err(agent_conflict_error());
    }
    crate::session_config_dir::local_claude::ensure_switch_allowed(record)?;
    if broker_argv()?.is_none() {
        return Err(unsupported_error());
    }
    let mut binding = match decode_binding(record) {
        Decoded::Absent => None,
        Decoded::Valid(binding) => Some(binding),
        // A malformed binding is repaired by an explicit account choice.
        Decoded::Invalid => {
            record.extra.remove(BINDING_KEY);
            None
        }
    };
    if let Some(binding) = binding.as_mut()
        && binding.selected_account == account
    {
        return cancel_next(record, binding);
    }
    if !list_accounts()?
        .accounts
        .iter()
        .any(|listed| listed.account == account)
    {
        return Err(CliError::usage(
            "claude-account-unknown",
            "Claude account is not configured in the account broker",
            None,
        ));
    }
    // A switch that failed after the stop already dropped its input, so the
    // next choice keeps that report.
    let (prior_next_revision, unanswered_input) = match decode_next(record) {
        Decoded::Valid(next) => (next.revision, next.unanswered_input),
        Decoded::Absent | Decoded::Invalid => (0, Vec::new()),
    };
    let revision = binding
        .as_ref()
        .map_or(1, |binding| binding.revision.saturating_add(1))
        .max(prior_next_revision.saturating_add(1));
    let next = DurableNextAccount {
        retry_after: None,
        retry_runtime_id: None,
        blocking_reason: None,
        failure_reason: None,
        unanswered_input,
        schema_version: NEXT_SCHEMA_VERSION.to_string(),
        account: account.to_string(),
        revision,
        state: "queued".to_string(),
        updated_at: jiff::Timestamp::now().to_string(),
    };
    let value = serde_json::to_value(&next).map_err(|_| encode_error(record))?;
    record.extra.insert(NEXT_KEY.to_string(), value);
    Ok(())
}

pub(crate) fn queue_is_valid(record: &SessionRecord) -> bool {
    !matches!(decode_next(record), Decoded::Invalid)
}

pub(crate) fn has_queued_next(record: &SessionRecord) -> bool {
    matches!(decode_next(record), Decoded::Valid(next) if next.state == "queued")
}

/// Update only a queued intent's path-free reason; unchanged reasons do not
/// rewrite the record on every daemon tick.
pub(crate) fn set_next_blocking_reason(
    record: &mut SessionRecord,
    reason: Option<&str>,
) -> Result<bool, CliError> {
    let Decoded::Valid(mut next) = decode_next(record) else {
        return Ok(false);
    };
    if next.state != "queued" || next.blocking_reason.as_deref() == reason {
        return Ok(false);
    }
    next.retry_after = None;
    next.retry_runtime_id = None;
    next.blocking_reason = reason.map(str::to_string);
    next.updated_at = jiff::Timestamp::now().to_string();
    let value = serde_json::to_value(next).map_err(|_| encode_error(record))?;
    record.extra.insert(NEXT_KEY.to_string(), value);
    Ok(true)
}

/// Record input dropped by a verified stop before attempting the relaunch.
pub(crate) fn set_next_unanswered_input(
    record: &mut SessionRecord,
    unanswered_input: Vec<UnansweredInput>,
) -> Result<bool, CliError> {
    let Decoded::Valid(mut next) = decode_next(record) else {
        return Ok(false);
    };
    if next.unanswered_input == unanswered_input {
        return Ok(false);
    }
    next.unanswered_input = unanswered_input;
    let value = serde_json::to_value(next).map_err(|_| encode_error(record))?;
    record.extra.insert(NEXT_KEY.to_string(), value);
    Ok(true)
}

/// The refusal reason belongs to this intent's revision; a new explicit
/// choice creates a fresh intent without a retry deadline.
pub(crate) fn queued_blocking_reason(record: &SessionRecord) -> Option<String> {
    match decode_next(record) {
        Decoded::Valid(next) if next.state == "queued" => next.blocking_reason,
        _ => None,
    }
}

pub(crate) fn next_retry_is_deferred(record: &SessionRecord, now: jiff::Timestamp) -> bool {
    matches!(decode_next(record), Decoded::Valid(next)
        if next.state == "queued" && next.blocking_reason.is_some()
            && next.retry_runtime_id.as_deref() == record.runtime.as_ref().map(|runtime| runtime.launch_id.as_str())
            && next.retry_after.as_deref().and_then(|at| at.parse::<jiff::Timestamp>().ok())
                .is_some_and(|deadline| now < deadline))
}

/// Persist a bounded retry window even when the refusal reason is unchanged.
/// The regular reason setter clears it when the idle gate changes.
pub(crate) fn defer_next_retry(
    record: &mut SessionRecord,
    reason: &str,
    now: jiff::Timestamp,
) -> Result<(), CliError> {
    let Decoded::Valid(mut next) = decode_next(record) else {
        return Ok(());
    };
    if next.state != "queued" {
        return Ok(());
    }
    next.blocking_reason = Some(reason.to_string());
    next.retry_runtime_id = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.clone());
    next.retry_after = Some(
        now.checked_add(jiff::SignedDuration::from_secs(30))
            .map_err(|_| encode_error(record))?
            .to_string(),
    );
    next.updated_at = now.to_string();
    let value = serde_json::to_value(next).map_err(|_| encode_error(record))?;
    record.extra.insert(NEXT_KEY.to_string(), value);
    Ok(())
}

/// Persist a failed post-stop attempt without losing its retryable account
/// intent, even if launch rollback retained a newer runtime record.
pub(crate) fn mark_next_resume_failed(
    record: &mut SessionRecord,
    stopped: &SessionRecord,
    cause: &str,
) -> Result<(), CliError> {
    let Decoded::Valid(mut next) = decode_next(stopped) else {
        return Err(invalid_binding_error(stopped));
    };
    next.retry_after = None;
    next.retry_runtime_id = None;
    next.blocking_reason = None;
    next.state = "failed".to_string();
    next.failure_reason = Some(cause.to_string());
    next.updated_at = jiff::Timestamp::now().to_string();
    let value = serde_json::to_value(next).map_err(|_| encode_error(record))?;
    record.extra.insert(NEXT_KEY.to_string(), value);
    Ok(())
}

/// The account queued for the session's next launch, if any.
pub(crate) fn queued_next_account(record: &SessionRecord) -> Option<String> {
    match decode_next(record) {
        Decoded::Valid(next) => Some(next.account),
        Decoded::Absent | Decoded::Invalid => None,
    }
}

/// An explicit selection of the bound account abandons a pending transition.
/// Callers must prove the source stopped and hold its record lock before
/// persisting the result; observational preflight uses only a cloned record.
pub(crate) fn abandon_next_for_resume(record: &mut SessionRecord) -> Result<bool, CliError> {
    match decode_next(record) {
        Decoded::Absent => return Ok(false),
        Decoded::Invalid => return Err(invalid_binding_error(record)),
        Decoded::Valid(_) => {}
    }
    if config_dir_for_runtime(record).is_none() {
        return Err(invalid_binding_error(record));
    }
    let Decoded::Valid(mut binding) = decode_binding(record) else {
        return Err(invalid_binding_error(record));
    };
    cancel_next(record, &mut binding)?;
    Ok(true)
}

fn cancel_next(record: &mut SessionRecord, binding: &mut DurableBinding) -> Result<(), CliError> {
    if let Decoded::Valid(next) = decode_next(record)
        && !next.unanswered_input.is_empty()
    {
        binding.unanswered_input = next.unanswered_input;
        binding.carry_unanswered_input = true;
        store_binding(record, binding)?;
    }
    record.extra.remove(NEXT_KEY);
    Ok(())
}

/// Materializes the queued next account before a running session is stopped
/// for it, so a broker refusal or an unsafe directory never costs the user a
/// running session. The refusal is typed and carries the broker's code.
pub(crate) fn preflight_next(record: &SessionRecord) -> Result<(), CliError> {
    prepare_next_credentials(record).map(|_| ())
}

/// Reuse this directory at launch rather than materializing credentials
/// again after verifying their publication evidence.
fn prepare_next_credentials(record: &SessionRecord) -> Result<Option<PathBuf>, CliError> {
    let Decoded::Valid(next) = decode_next(record) else {
        return Ok(None);
    };
    let prepare = || -> Result<Option<PathBuf>, CliError> {
        let config_dir = materialize(&next.account)?;
        generation::verify_switch(&next.account)?;
        Ok(Some(config_dir))
    };
    prepare().map_err(|error| {
        let mut details = json!({ "id": record.id, "cause": error.code() });
        if let Some(reason) = error.details().and_then(|value| value.get("reason")) {
            details["reason"] = reason.clone();
        }
        CliError::data(
            "claude-account-switch-refused",
            "the next Claude account could not be prepared; no replacement runtime was launched",
            Some(details),
        )
    })
}

pub(crate) fn list_accounts() -> Result<ClaudeAccountInventory, CliError> {
    let mut inventory = BROKER.list::<AccountSummary>(BROKER_TIMEOUT)?;
    inventory
        .selection_strategies
        .retain(|strategy| strategy == "current_default");
    Ok(inventory)
}

fn select_current_default() -> Result<String, CliError> {
    const INVALID_SELECTION: &str = "an invalid account selection";
    let value = BROKER.call("select", &["--strategy", "current_default"], BROKER_TIMEOUT)?;
    let response: BrokerSelectResponse = BROKER.decode(
        value,
        INVALID_SELECTION,
        |response: &BrokerSelectResponse| {
            (
                response.schema_version.as_str(),
                Some(response.provider.as_str()),
            )
        },
    )?;
    let account = response
        .account
        .ok_or_else(|| BROKER.invalid_response(INVALID_SELECTION))?;
    BROKER.ensure_broker_nickname(&account, INVALID_SELECTION)?;
    Ok(account)
}

/// Asks the broker to materialize `account` and validates the returned
/// directory before any Claude process may run in it.
pub(crate) fn materialize(account: &str) -> Result<PathBuf, CliError> {
    validate_account(account)?;
    let value = BROKER.call("materialize", &["--account", account], BROKER_TIMEOUT)?;
    let response: BrokerMaterializeResponse = BROKER.decode(
        value,
        "an invalid account directory",
        |response: &BrokerMaterializeResponse| {
            (
                response.schema_version.as_str(),
                Some(response.provider.as_str()),
            )
        },
    )?;
    if response.account != account {
        return Err(BROKER.invalid_response("a mismatched account directory"));
    }
    if response.config_dir.is_empty()
        || response.config_dir.len() > MAX_CONFIG_DIR_BYTES
        || response.config_dir.contains(['\0', '\n', '\r'])
    {
        return Err(BROKER.invalid_response("an invalid account directory"));
    }
    let config_dir = PathBuf::from(response.config_dir);
    validate_config_dir(&config_dir, current_euid())?;
    Ok(config_dir)
}

/// Requires an absolute, normalized, real directory owned by `uid` that is not
/// world-writable and holds a regular (non-symlink) `.credentials.json` owned
/// by the same user. Claude Code opens that file with `O_NOFOLLOW`.
pub(crate) fn validate_config_dir(path: &Path, uid: u32) -> Result<(), CliError> {
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
    {
        return Err(unsafe_dir_error("not_absolute"));
    }
    let metadata = fs::symlink_metadata(path).map_err(|_| unsafe_dir_error("missing"))?;
    if !metadata.file_type().is_dir() {
        return Err(unsafe_dir_error("not_directory"));
    }
    if metadata.uid() != uid {
        return Err(unsafe_dir_error("not_owned"));
    }
    if metadata.mode() & 0o002 != 0 {
        return Err(unsafe_dir_error("world_writable"));
    }
    let credentials = fs::symlink_metadata(path.join(CREDENTIALS_FILE))
        .map_err(|_| unsafe_dir_error("credentials_missing"))?;
    if !credentials.file_type().is_file() {
        return Err(unsafe_dir_error("credentials_not_regular"));
    }
    if credentials.uid() != uid {
        return Err(unsafe_dir_error("credentials_not_owned"));
    }
    Ok(())
}

pub(crate) fn validate_account(account: &str) -> Result<(), CliError> {
    if !nils_common::provider_runtime::accounts::is_valid_account_nickname(account) {
        return Err(CliError::usage(
            "invalid-claude-account",
            "Claude account must be a short configured nickname",
            None,
        ));
    }
    Ok(())
}

fn validate_selection_source(source: Option<&str>) -> Result<(), CliError> {
    if source.is_none_or(|source| matches!(source, "default_at_launch" | "explicit")) {
        return Ok(());
    }
    Err(CliError::data(
        "claude-account-selection-source-invalid",
        "Claude account selection source is invalid",
        None,
    ))
}

fn decode_binding(record: &SessionRecord) -> Decoded<DurableBinding> {
    let Some(value) = record.extra.get(BINDING_KEY).cloned() else {
        return Decoded::Absent;
    };
    match serde_json::from_value::<DurableBinding>(value) {
        Ok(binding)
            if binding.schema_version == BINDING_SCHEMA_VERSION
                && validate_account(&binding.selected_account).is_ok()
                && validate_selection_source(binding.selection_source.as_deref()).is_ok()
                && binding.revision > 0
                && binding.state == "bound" =>
        {
            Decoded::Valid(binding)
        }
        Ok(_) | Err(_) => Decoded::Invalid,
    }
}

fn decode_next(record: &SessionRecord) -> Decoded<DurableNextAccount> {
    let Some(value) = record.extra.get(NEXT_KEY).cloned() else {
        return Decoded::Absent;
    };
    match serde_json::from_value::<DurableNextAccount>(value) {
        Ok(next)
            if next.schema_version == NEXT_SCHEMA_VERSION
                && validate_account(&next.account).is_ok()
                && next.revision > 0
                && ((next.state == "queued" && next.failure_reason.is_none())
                    || (next.state == "failed"
                        && next.failure_reason.as_deref().is_some_and(|code| {
                            !code.is_empty()
                                && code.len() <= 128
                                && code.bytes().all(|byte| {
                                    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
                                })
                        }))) =>
        {
            Decoded::Valid(next)
        }
        Ok(_) | Err(_) => Decoded::Invalid,
    }
}

fn store_binding(record: &mut SessionRecord, binding: &DurableBinding) -> Result<(), CliError> {
    let value = serde_json::to_value(binding).map_err(|_| encode_error(record))?;
    record.extra.insert(BINDING_KEY.to_string(), value);
    Ok(())
}

fn current_launch_id(record: &SessionRecord) -> Result<String, CliError> {
    record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.clone())
        .filter(|launch_id| !launch_id.is_empty())
        .ok_or_else(|| {
            CliError::runtime(
                "claude-account-runtime-missing",
                "Claude account binding requires a session runtime",
                Some(json!({ "id": record.id })),
            )
        })
}

fn current_euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

fn broker_argv() -> Result<Option<Vec<String>>, CliError> {
    BROKER.argv()
}

fn unsafe_dir_error(reason: &'static str) -> CliError {
    CliError::runtime(
        "claude-account-dir-unsafe",
        "Claude account broker returned an unsafe account directory",
        Some(json!({ "reason": reason })),
    )
}

fn unsupported_error() -> CliError {
    CliError::data(
        "claude-account-unsupported",
        "Claude account binding is not configured for this daemon",
        None,
    )
}

fn agent_conflict_error() -> CliError {
    CliError::usage(
        "claude-account-agent-conflict",
        "claude_account is supported only for Claude sessions",
        None,
    )
}

fn invalid_binding_error(record: &SessionRecord) -> CliError {
    CliError::data(
        "claude-account-binding-invalid",
        "Claude account binding state is invalid and must be repaired explicitly",
        Some(json!({ "id": record.id })),
    )
}

fn encode_error(record: &SessionRecord) -> CliError {
    CliError::runtime(
        "claude-account-binding-encode-failed",
        "failed to encode Claude account binding state",
        Some(json!({ "id": record.id })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn account_dir(root: &Path) -> PathBuf {
        let dir = root.join("alpha");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(dir.join(CREDENTIALS_FILE), "{}").unwrap();
        dir
    }

    fn reason(result: Result<(), CliError>) -> String {
        let error = result.unwrap_err();
        assert_eq!(error.code(), "claude-account-dir-unsafe");
        error
            .details()
            .and_then(|details| details["reason"].as_str())
            .map(str::to_string)
            .expect("unsafe directory reason")
    }

    #[test]
    fn config_dir_validation_accepts_a_private_account_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = account_dir(tmp.path());
        validate_config_dir(&dir, current_euid()).unwrap();
    }

    #[test]
    fn config_dir_validation_rejects_unsafe_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = account_dir(tmp.path());
        let uid = current_euid();

        assert_eq!(
            reason(validate_config_dir(Path::new("relative/alpha"), uid)),
            "not_absolute"
        );
        assert_eq!(
            reason(validate_config_dir(&tmp.path().join("alpha/../alpha"), uid)),
            "not_absolute"
        );
        assert_eq!(
            reason(validate_config_dir(&tmp.path().join("missing"), uid)),
            "missing"
        );
        let linked = tmp.path().join("linked");
        symlink(&dir, &linked).unwrap();
        assert_eq!(reason(validate_config_dir(&linked, uid)), "not_directory");
        assert_eq!(
            reason(validate_config_dir(&dir, uid.wrapping_add(1))),
            "not_owned"
        );

        fs::set_permissions(&dir, fs::Permissions::from_mode(0o703)).unwrap();
        assert_eq!(reason(validate_config_dir(&dir, uid)), "world_writable");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();

        let credentials = dir.join(CREDENTIALS_FILE);
        fs::remove_file(&credentials).unwrap();
        assert_eq!(
            reason(validate_config_dir(&dir, uid)),
            "credentials_missing"
        );
        let elsewhere = tmp.path().join("elsewhere.json");
        fs::write(&elsewhere, "{}").unwrap();
        symlink(&elsewhere, &credentials).unwrap();
        assert_eq!(
            reason(validate_config_dir(&dir, uid)),
            "credentials_not_regular"
        );
    }

    #[test]
    fn account_nicknames_are_short_and_shell_free() {
        validate_account("alpha.team-1_x").unwrap();
        for invalid in [
            "",
            "has space",
            "semi;colon",
            "../up",
            "-x",
            "--format",
            ".",
            "..",
            "_hidden",
            &"a".repeat(65),
        ] {
            assert_eq!(
                validate_account(invalid).unwrap_err().code(),
                "invalid-claude-account"
            );
        }
    }
}

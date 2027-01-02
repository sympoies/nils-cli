//! Preview, register, replace or remove one named consumer.

use std::fs;
use std::path::Path;

use nils_common::fs::write_atomic;
use serde::Serialize;
use serde_json::json;

use crate::contract::{digest, digest_serializable};
use crate::error::HookError;
use crate::model::{LoadedPolicy, Product, SetupAction};
use crate::paths::Layout;
use crate::setup::{policy_groups, setup_lock};

use super::registry::{self, Approval, EVENT, Registration, Registry, Selection};

/// Consumers run one after another inside the 60-second dispatcher deadline.
const MAX_CONSUMERS: usize = 4;
const MAX_ARGS: usize = 32;
const MAX_ARG_BYTES: usize = 8 * 1024;
const MAX_SELECT_VALUE_BYTES: usize = 1024;
/// Managed launches accept switches under this prefix (`agent-session start --env`).
const SELECT_PREFIX: &str = "AGENT_RUNTIME_";

pub(crate) struct Request<'a> {
    pub(crate) product: Product,
    pub(crate) action: SetupAction,
    pub(crate) consumer: &'a str,
    pub(crate) command: Option<&'a Path>,
    pub(crate) args: &'a [String],
    pub(crate) select: Option<&'a str>,
    pub(crate) expected_plan_digest: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum ConsumerStatus {
    Missing,
    Registered,
    Changed,
}

impl ConsumerStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Registered => "registered",
            Self::Changed => "changed",
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct ConsumerSetupResult {
    schema_version: &'static str,
    pub(crate) product: &'static str,
    pub(crate) action: &'static str,
    pub(crate) consumer: String,
    /// State before this action: the stored approval against the request and
    /// the executable on disk.
    pub(crate) status: ConsumerStatus,
    changed: bool,
    would_change: bool,
    apply_allowed: bool,
    plan_digest: String,
    /// The approval to review: the requested one, or the one a removal drops.
    registration: Option<Approval>,
    trust: &'static str,
}

pub(crate) fn run(
    layout: &Layout,
    loaded: &LoadedPolicy,
    request: &Request<'_>,
) -> Result<ConsumerSetupResult, HookError> {
    if request.product != Product::Codex {
        return Err(HookError::usage(
            "consumer-product-unsupported",
            "consumer prompt hooks are registered for Codex only",
        ));
    }
    let consumer = request.consumer;
    if !valid_name(consumer) {
        return Err(HookError::usage(
            "consumer-name-invalid",
            "a consumer name has at most 64 lowercase letters, digits and hyphens and starts with a letter or digit",
        ));
    }
    let requested = if request.action.is_remove() {
        None
    } else {
        require_one_dispatcher(loaded)?;
        Some(Registration::new(consumer, approval(request)?)?)
    };
    let preview = request.action.is_preview();
    if !preview && request.expected_plan_digest.is_none() {
        return Err(HookError::data(
            "setup-plan-digest-required",
            "every consumer registration change requires the exact reviewed plan digest",
        ));
    }
    // Plan under the lock, so the digest is compared with the state it changes.
    let _lock = (!preview).then(|| setup_lock(layout)).transpose()?;
    let current = Registry::load(&layout.state_root)?;
    let existing = current.consumers.get(consumer).cloned();
    let status = match (&existing, &requested) {
        (None, _) => ConsumerStatus::Missing,
        (Some(existing), requested)
            if existing.is_current(consumer)
                && requested
                    .as_ref()
                    .is_none_or(|requested| requested == existing) =>
        {
            ConsumerStatus::Registered
        }
        (Some(_), _) => ConsumerStatus::Changed,
    };
    let registration = requested.as_ref().or(existing.as_ref());
    let registration = registration.map(|registration| registration.approval.clone());
    let mut next = current.clone();
    match requested {
        Some(requested) => {
            next.consumers.insert(consumer.to_string(), requested);
        }
        None => {
            next.consumers.remove(consumer);
        }
    }
    if next.consumers.len() > MAX_CONSUMERS {
        return Err(HookError::data(
            "consumer-limit",
            format!("at most {MAX_CONSUMERS} consumers can be registered"),
        ));
    }
    let after = next.render()?;
    let plan_digest = digest_serializable(&json!({
        "schema_version": "agent-hook.consumer-setup-plan.v1",
        "product": request.product,
        "operation": if request.action.is_remove() { "remove" } else { "register" },
        "consumer": consumer,
        "before": current.render()?.as_deref().map(digest),
        "after": after.as_deref().map(digest),
    }))?;
    if request
        .expected_plan_digest
        .is_some_and(|expected| expected != plan_digest)
    {
        return Err(HookError::data(
            "setup-plan-digest-mismatch",
            "the consumer registration plan changed after review",
        ));
    }
    let would_change = next != current;
    if !preview && would_change {
        write(&registry::path(&layout.state_root), after.as_deref())?;
    }
    Ok(ConsumerSetupResult {
        schema_version: "agent-hook.consumer-setup-result.v1",
        product: request.product.as_str(),
        action: request.action.as_str(),
        consumer: consumer.to_string(),
        status,
        changed: !preview && would_change,
        would_change,
        apply_allowed: request.expected_plan_digest.is_some(),
        plan_digest,
        registration,
        trust: "apply grants persistent trust: review the command, arguments, executable digest and selector first",
    })
}

fn valid_name(name: &str) -> bool {
    name.len() <= 64
        && name
            .bytes()
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// One prompt must start one dispatcher, or a consumer would run never or twice.
fn require_one_dispatcher(loaded: &LoadedPolicy) -> Result<(), HookError> {
    let dispatchers = policy_groups(loaded, Product::Codex)
        .iter()
        .filter(|group| group.event == EVENT)
        .count();
    if dispatchers == 1 {
        return Ok(());
    }
    Err(HookError::data(
        "consumer-dispatcher-unavailable",
        format!("the selected policy must render exactly one Codex {EVENT} dispatcher"),
    ))
}

fn approval(request: &Request<'_>) -> Result<Approval, HookError> {
    let command = request.command.ok_or_else(|| {
        HookError::usage(
            "consumer-command-required",
            "registration requires --consumer-command and --consumer-select",
        )
    })?;
    let executable_digest = registry::executable_digest(command)?;
    let command = command.to_str().ok_or_else(|| {
        HookError::usage(
            "consumer-command-invalid",
            "the consumer command path must be UTF-8",
        )
    })?;
    if request.args.len() > MAX_ARGS
        || request.args.iter().map(String::len).sum::<usize>() > MAX_ARG_BYTES
        || request
            .args
            .iter()
            .any(|argument| argument.chars().any(char::is_control))
    {
        return Err(HookError::usage(
            "consumer-args-invalid",
            "a consumer takes at most 32 arguments and 8 KiB, without control characters",
        ));
    }
    Ok(Approval {
        event: EVENT.to_string(),
        command: command.to_string(),
        args: request.args.to_vec(),
        executable_digest,
        select: request
            .select
            .and_then(selection)
            .ok_or_else(|| {
                HookError::usage(
                    "consumer-select-invalid",
                    "--consumer-select takes an AGENT_RUNTIME_ launch switch and a non-empty value as KEY=VALUE",
                )
            })?,
    })
}

fn selection(assignment: &str) -> Option<Selection> {
    let (key, value) = assignment.split_once('=')?;
    let valid = key.len() > SELECT_PREFIX.len()
        && key.len() <= 128
        && key.starts_with(SELECT_PREFIX)
        && key
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        && !value.is_empty()
        && value.len() <= MAX_SELECT_VALUE_BYTES
        && !value.chars().any(char::is_control);
    valid.then(|| Selection {
        key: key.to_string(),
        value: value.to_string(),
    })
}

fn write(path: &Path, contents: Option<&[u8]>) -> Result<(), HookError> {
    match contents {
        Some(contents) => write_atomic(path, contents, 0o600).is_ok(),
        None => fs::remove_file(path).is_ok(),
    }
    .then_some(())
    .ok_or_else(|| {
        HookError::runtime(
            "consumer-registry-write-failed",
            "the consumer hook registry could not be written",
        )
    })
}

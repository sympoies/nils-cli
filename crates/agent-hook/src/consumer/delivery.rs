//! Deliver one accepted prompt to the consumers its managed session selected.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use nils_common::coordination_projection::session_launch_env;

use crate::error::HookError;
use crate::evaluator::run_bounded;
use crate::handler_timeout::handler_timeout;
use crate::model::{DecisionAction, NormalizedDecision, NormalizedRequest, Product};
use crate::observe::{Record, Severity};
use crate::paths::agent_session_state_root;

use super::registry::{EVENT, Registration, Registry};

const RECOVERY_REGISTER: &str = "agent-hook setup --product codex --consumer <name>";

/// Run each selected, still approved consumer with the original payload.
///
/// A consumer observes: its output is discarded and its failure is recorded
/// without changing the decision. A blocked prompt is not delivered.
pub(crate) fn deliver(
    state_root: &Path,
    request: &NormalizedRequest,
    raw: &[u8],
    decision: &NormalizedDecision,
) {
    if request.product != Product::Codex
        || request.event != EVENT
        || decision.action == DecisionAction::Block
    {
        return;
    }
    let registry = match Registry::load(state_root) {
        Ok(registry) => registry,
        Err(error) => return record(request, Instant::now(), Err(error)),
    };
    if registry.consumers.is_empty() {
        return;
    }
    let Some(launch_env) = managed_launch_env() else {
        return;
    };
    for (consumer, registration) in &registry.consumers {
        let select = &registration.approval.select;
        if launch_env.get(&select.key) == Some(&select.value) {
            let started = Instant::now();
            record(request, started, run(consumer, registration, raw));
        }
    }
}

/// The switches recorded for this exact Codex runtime. Ambient variables are not
/// consulted: a shared tmux server or a parent session can leak them.
fn managed_launch_env() -> Option<BTreeMap<String, String>> {
    session_launch_env(
        &agent_session_state_root().ok()?,
        &std::env::var("AGENT_SESSION_ID").ok()?,
        &std::env::var("AGENT_SESSION_RUNTIME_ID").ok()?,
        Product::Codex.as_str(),
    )
    .ok()
}

fn run(consumer: &str, registration: &Registration, raw: &[u8]) -> Result<(), HookError> {
    if !registration.is_current(consumer) {
        return Err(HookError::data(
            "consumer-hook-changed",
            "the consumer no longer matches its approval",
        ));
    }
    let mut command = Command::new(&registration.approval.command);
    command
        .args(&registration.approval.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let output = run_bounded(command, raw, handler_timeout(), 0, false)?;
    if !output.status.success() {
        return Err(HookError::runtime(
            "consumer-hook-failed",
            "the consumer returned failure",
        ));
    }
    Ok(())
}

fn record(request: &NormalizedRequest, started: Instant, result: Result<(), HookError>) {
    let (code, severity, disposition) = match &result {
        Ok(()) => ("consumer-hook-delivered", Severity::Info, "allow"),
        Err(error) => (error.code.as_str(), Severity::Warn, "error"),
    };
    let mut record = Record::new("consumer", code, severity)
        .provider(request.product, &request.event)
        .disposition(disposition)
        .duration_ms(started.elapsed().as_millis() as u64);
    if matches!(code, "consumer-hook-changed" | "consumer-registry-invalid") {
        record = record.recovery(RECOVERY_REGISTER);
    }
    record.emit();
}

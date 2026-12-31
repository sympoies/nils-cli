use super::{
    ExecutionBudget, RuleOutcome, activity_helper_error_code, resolve_activity_helper, run_bounded,
    run_session_activity, run_with_budget, simple, terminal_activity_failure_decision,
};
use crate::adapter::hook_deadline;
use crate::error::HookError;
use crate::model::{Capability, DecisionAction, NormalizedRequest, Product};
use crate::observe::{self, Severity};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

pub(super) mod archive;
pub(super) mod display;

const CODEX_CAPTURE_FAILED: &str = "codex-resume-identity-capture-failed";

pub(super) fn evaluate(
    capability: &Capability,
    reason_code: &str,
    request: &NormalizedRequest,
    raw: &[u8],
    execution_budget: &mut ExecutionBudget,
) -> Result<RuleOutcome, HookError> {
    match run_session_activity(request, raw, execution_budget) {
        Ok(()) => Ok(simple(DecisionAction::Allow, reason_code)),
        Err(error) if error.code == CODEX_CAPTURE_FAILED => {
            Ok(simple(DecisionAction::Warn, &error.code))
        }
        Err(error) => {
            match terminal_activity_failure_decision(capability, request.event.as_str()) {
                Some((action, code)) => Ok(simple(action, code)),
                None => Err(error),
            }
        }
    }
}

/// Send the activity event. `None` when the helper admitted it, otherwise its
/// typed cause, if any. A Codex prompt that names another primary thread than
/// the bound one is sent again after the session followed the exact identity.
pub(super) fn send_event(
    request: &NormalizedRequest,
    raw: &[u8],
    session_id: &str,
    event: &[u8],
    metadata: &mut Option<Vec<u8>>,
    execution_budget: &mut ExecutionBudget,
) -> Result<Option<Option<String>>, HookError> {
    let mut send_once = |metadata: &mut Option<Vec<u8>>| {
        let mut command = Command::new(resolve_activity_helper()?);
        command
            .args([
                "activity", "event", "--format", "json", "--stdin", session_id,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let offer =
            display::Offer::prepare(&mut command, request.product, session_id, event, metadata);
        let output = run_with_budget(command, event, execution_budget, offer)?;
        Ok((!output.status.success()).then(|| activity_helper_error_code(&output.stdout)))
    };
    let cause = send_once(metadata)?;
    let followed = request.product == Product::Codex
        && matches!(&cause, Some(Some(code)) if code == "provider-session-id-mismatch")
        && is_in_primary_codex_thread(raw)
        && metadata
            .as_deref()
            .is_some_and(|data| codex_identity_accepted(&send(request, data)));
    if followed {
        send_once(metadata)
    } else {
        Ok(cause)
    }
}

/// Whether Codex can reopen the thread of this prompt. A prompt in a side chat
/// runs the same hook, but the main conversation stays open next to it. Codex
/// writes the session metadata before it runs the hook, and names no transcript
/// for a temporary thread.
fn is_in_primary_codex_thread(raw: &[u8]) -> bool {
    let Ok(input) = serde_json::from_slice::<serde_json::Value>(raw) else {
        return false;
    };
    match (
        input["transcript_path"].as_str(),
        input["session_id"].as_str(),
    ) {
        (Some(path), Some(thread_id)) => {
            nils_provider_resume::codex_rollout_is_primary_thread(Path::new(path), thread_id)
        }
        _ => false,
    }
}

fn codex_identity_accepted(result: &Result<Output, HookError>) -> bool {
    result.as_ref().is_ok_and(|output| {
        output.status.success() && output.stdout == b"codex-resume-identity-accepted\n"
    })
}

fn send(request: &NormalizedRequest, metadata: &[u8]) -> Result<Output, HookError> {
    resolve_activity_helper().and_then(|helper| {
        let mut command = Command::new(helper);
        command
            .args(["activity", "hook", "--agent", request.product.as_str()])
            .stdin(Stdio::piped())
            .stderr(Stdio::null());
        if request.product == Product::Codex {
            command
                .args(["--event", "CodexResumeIdentity"])
                .stdout(Stdio::piped());
            run_bounded(command, metadata, Duration::from_secs(2), 128, false)
        } else {
            command.stdout(Stdio::null());
            run_bounded(command, metadata, hook_deadline(metadata), 0, false)
        }
    })
}

pub(super) fn deliver(request: &NormalizedRequest, metadata: &[u8]) -> Result<(), HookError> {
    let result = send(request, metadata);
    // A fail-open hook can exit zero after a failed write. Require its
    // fixed acknowledgment and never serialize child output into diagnostics.
    if request.product == Product::Codex && !codex_identity_accepted(&result) {
        observe::Record::new("activity", CODEX_CAPTURE_FAILED, Severity::Warn)
            .provider(request.product, &request.event)
            .recovery(observe::RECOVERY_HOOK_DOCTOR)
            .emit();
        return Err(HookError::runtime(
            CODEX_CAPTURE_FAILED,
            "the managed Codex resume identity could not be confirmed",
        ));
    }
    Ok(())
}

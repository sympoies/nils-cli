use super::*;
use agent_hook::tool_call::{ToolCallEvidence, ToolCallPhase};

/// Claude runs one turn at a time and names it with `prompt_id`, but a turn
/// whose `UserPromptSubmit` was never recorded (a lost or refused hook
/// delivery) is never announced. An attention request from another turn
/// therefore proves the open turn is stale rather than that the request is
/// foreign, so it supersedes that turn instead of being refused
/// (sympoies/nils-cli#1962). Other providers keep the exact turn binding.
pub(super) fn claude_attention_supersedes_open_turn(provider: &str) -> bool {
    provider == AgentKind::Claude.as_str()
}

/// A Claude attention request for the most recently closed turn, while a
/// different identified turn is open. Superseding on it would reopen an older
/// turn. In every other case the request is live and is reduced normally:
/// Claude keeps stamping hooks with a prompt that `idle_prompt` already closed
/// while a background subagent is still working under it.
pub(super) fn late_claude_attention_for_closed_turn(
    document: &ActivityDocument,
    event: &TurnEvent,
) -> bool {
    let Some(event_turn) = event.provider_turn_id.as_ref() else {
        return false;
    };
    event.kind == TurnEventKind::AttentionRequested
        && claude_attention_supersedes_open_turn(event.provider.as_str())
        && document
            .state
            .last_turn
            .as_ref()
            .and_then(|turn| turn.provider_turn_id.as_ref())
            == Some(event_turn)
        && document
            .state
            .current_turn
            .as_ref()
            .and_then(|turn| turn.provider_turn_id.as_ref())
            .is_some_and(|open| open != event_turn)
}

// Approval correlation. `PermissionRequest` has no `tool_use_id`, so a request
// is bound to the call it belongs to by turn, tool name and input digest, and
// only when exactly one open call of the turn matches. A bound request is then
// cleared by that call's own `PostToolUse`, `PostToolUseFailure` or
// `PermissionDenied`, or its exact primary error result during continued work.

const MAX_OPEN_TOOL_CALLS: usize = 64;
const MAX_FINISHED_TOOL_CALLS: usize = 64;
const TOOL_CALL_TRACKING_INCOMPLETE: &str = "tool_call_tracking_incomplete";

pub(super) fn tool_call_tracking_incomplete(turn: &CurrentTurn) -> bool {
    turn.extra.get(TOOL_CALL_TRACKING_INCOMPLETE) == Some(&Value::Bool(true))
}

/// Unmatched Claude hook calls and managed Codex command items. Only Claude
/// supplies an input digest or binds a permission to a call.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct OpenToolCalls(Vec<OpenToolCall>);

impl OpenToolCalls {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn oldest_start(&self, turn: &CurrentTurn) -> Option<jiff::Timestamp> {
        let id = turn.provider_turn_id.as_ref()?;
        let began = turn.started_at.parse::<jiff::Timestamp>().ok()?;
        let progress = turn
            .last_progress_at
            .as_ref()?
            .parse::<jiff::Timestamp>()
            .ok()?;
        let mut oldest = None;
        for call in &self.0 {
            let start = call.started_at.as_ref()?.parse::<jiff::Timestamp>().ok()?;
            if &call.turn_id != id || start < began || start > progress {
                return None;
            }
            oldest = Some(oldest.map_or(start, |at: jiff::Timestamp| at.min(start)));
        }
        oldest
    }

    pub(super) fn close_at_turn_end(&mut self) -> bool {
        let closed = !self.0.is_empty();
        self.0.clear();
        closed
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct OpenToolCall {
    turn_id: String,
    call_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_at: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    subagent: bool,
    /// The pending approval bound to this call, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approval_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct FinishedToolCall {
    turn_id: String,
    call_id: String,
    subagent: bool,
}

/// Reject late starts before they can trigger approval reconciliation.
pub(super) fn finished_start(document: &ActivityDocument, event: &TurnEvent) -> bool {
    let (Some(call), Some(turn)) = (&event.tool_call, &event.provider_turn_id) else {
        return false;
    };
    call.phase == ToolCallPhase::Started
        && document.finished_tool_calls.iter().any(|done| {
            &done.turn_id == turn
                && Some(&done.call_id) == call.call_id.as_ref()
                && done.subagent == call.subagent
        })
}

fn remember_finished(history: &mut Vec<FinishedToolCall>, turn: &str, id: &str, subagent: bool) {
    let done = FinishedToolCall {
        turn_id: turn.to_owned(),
        call_id: id.to_owned(),
        subagent,
    };
    if history.contains(&done) {
        return;
    }
    // Expiring replay protection loses no open call or approval binding.
    if history.len() == MAX_FINISHED_TOOL_CALLS {
        history.remove(0);
    }
    history.push(done);
}

fn evidence(event: &TurnEvent) -> Option<(&ToolCallEvidence, &String)> {
    if event.provider != AgentKind::Claude.as_str() || event.source_kind != SourceKind::ProviderHook
    {
        return None;
    }
    Some((event.tool_call.as_ref()?, event.provider_turn_id.as_ref()?))
}

/// Part of the duplicate-suppression key: two tool events of one turn within a
/// second are different events when their call or phase differs.
pub(super) fn semantic_discriminator(event: &TurnEvent) -> String {
    event.tool_call.as_ref().map_or_else(String::new, |call| {
        format!(
            "{:?}\0{}\0{}\0{}",
            call.phase,
            call.subagent,
            call.call_id.as_deref().unwrap_or(""),
            call.input_digest.as_deref().unwrap_or("")
        )
    })
}

/// Record a started call, or settle a finished one and the approval bound to it.
pub(super) fn observe_tool_progress(document: &mut ActivityDocument, event: &TurnEvent, at: &str) {
    let (Some(call), Some(turn)) = (&event.tool_call, &event.provider_turn_id) else {
        return;
    };
    match (call.phase, call.call_id.as_ref()) {
        (ToolCallPhase::Started, Some(call_id)) => {
            let calls = &mut document.open_tool_calls.0;
            // Retries can arrive after semantic deduplication expires. Preserve
            // both the first receipt and any exact permission binding.
            if let Some(previous) = calls.iter_mut().find(|open| {
                &open.turn_id == turn && &open.call_id == call_id && open.subagent == call.subagent
            }) {
                if previous.input_digest != call.input_digest {
                    // Conflicting evidence cannot identify the original input.
                    previous.started_at = None;
                    previous.input_digest = None;
                    let approval = previous.approval_id.take();
                    unbind_approval(document, approval);
                }
                return;
            }
            let mut tracking_incomplete = false;
            calls.retain(|open| {
                let same_turn = &open.turn_id == turn;
                tracking_incomplete |= !same_turn;
                same_turn
            });
            let evicted = if calls.len() >= MAX_OPEN_TOOL_CALLS {
                tracking_incomplete = true;
                calls.remove(0).approval_id
            } else {
                None
            };
            // An unmatched call can be lost by cross-prompt progress or by
            // capacity eviction. Draining the retained calls then cannot
            // prove this turn is idle.
            if tracking_incomplete && let Some(current) = document.state.current_turn.as_mut() {
                current
                    .extra
                    .insert(TOOL_CALL_TRACKING_INCOMPLETE.into(), json!(true));
            }
            calls.push(OpenToolCall {
                turn_id: turn.clone(),
                call_id: call_id.clone(),
                input_digest: call.input_digest.clone(),
                started_at: event.provider_session_id.as_ref().map(|_| at.to_string()),
                subagent: call.subagent,
                approval_id: None,
            });
            unbind_approval(document, evicted);
        }
        (ToolCallPhase::Finished, Some(call_id)) => {
            // The provider can deliver the result before the start.
            remember_finished(
                &mut document.finished_tool_calls,
                turn,
                call_id,
                call.subagent,
            );
            let calls = &mut document.open_tool_calls.0;
            let Some(position) = calls.iter().position(|open| {
                &open.turn_id == turn && &open.call_id == call_id && open.subagent == call.subagent
            }) else {
                return;
            };
            if let Some(approval_id) = calls.remove(position).approval_id {
                document
                    .pending_attention
                    .retain(|pending| pending.id != approval_id);
                refresh_attention(document);
            }
        }
        _ => {}
    }
}

/// Without the originating call, no result can clear this approval exactly.
fn unbind_approval(document: &mut ActivityDocument, approval_id: Option<String>) {
    if let Some(id) = approval_id
        && let Some(pending) = document
            .pending_attention
            .iter_mut()
            .find(|pending| pending.id == id)
    {
        pending.certainty = AttentionCertainty::Conservative;
        refresh_attention(document);
    }
}

/// A later main-thread hook is an opportunity to check for a denial, never
/// proof of one. The transcript can lag the next PreToolUse.
pub(super) fn reconcile_denials(
    record: &SessionRecord,
    document: &mut ActivityDocument,
    event: &TurnEvent,
) {
    let Some((call, turn)) = evidence(event) else {
        return;
    };
    let pending = |open: &OpenToolCall| {
        !open.subagent
            && &open.turn_id == turn
            && open.approval_id.is_some()
            && call.call_id.as_ref() != Some(&open.call_id)
    };
    if event.kind != TurnEventKind::Progress
        || call.subagent
        || !document.open_tool_calls.0.iter().any(pending)
        || provider_session_for_runtime(record, &document.runtime_id)
            .ok()
            .flatten()
            != document.provider_session_id
    {
        return;
    }
    let Some(results) = crate::provider_prompt::claude_error_results(record, turn) else {
        return;
    };
    document.open_tool_calls.0.retain(|open| {
        if pending(open)
            && results.contains(&open.call_id)
            && let Some(id) = &open.approval_id
        {
            remember_finished(
                &mut document.finished_tool_calls,
                turn,
                &open.call_id,
                open.subagent,
            );
            document.pending_attention.retain(|p| &p.id != id);
            return false;
        }
        true
    });
    refresh_attention(document);
}

/// Name the tool on the pending approval this event just recorded and, when it
/// matches exactly one unbound open call of the turn, bind them.
pub(super) fn observe_permission(document: &mut ActivityDocument, event: &TurnEvent) {
    let (Some((call, turn)), Some(attention_id)) = (evidence(event), event.attention_id.as_ref())
    else {
        return;
    };
    if call.phase != ToolCallPhase::Permission {
        return;
    }
    let Some(pending) = document
        .pending_attention
        .iter_mut()
        .find(|pending| &pending.id == attention_id)
    else {
        return;
    };
    if let Some(name) = &call.tool_name {
        pending
            .extra
            .insert("tool_name".to_string(), Value::String(name.clone()));
    }
    let Some(digest) = &call.input_digest else {
        return;
    };
    let mut candidates = document.open_tool_calls.0.iter_mut().filter(|open| {
        &open.turn_id == turn
            && open.input_digest.as_ref() == Some(digest)
            && open.approval_id.is_none()
    });
    if let (Some(open), None) = (candidates.next(), candidates.next())
        && open.subagent == call.subagent
    {
        open.approval_id = Some(attention_id.clone());
        pending.certainty = AttentionCertainty::Exact;
    }
}

/// Run an answer operation while the exact current permission binding is locked.
/// Callers hold the session record lock first, matching activity ingress order.
pub(crate) fn with_permission_call<T>(
    context: &CliContext,
    record: &SessionRecord,
    attention_id: &str,
    operation: impl FnOnce(&str) -> Result<T, CliError>,
) -> Result<T, CliError> {
    let _ingress = pending::probe_lock(context, &record.id)?
        .ok_or_else(|| crate::cli::permission::refusal("permission-event-pending"))?;
    let dir = session_dir(context, &record.id);
    let _lock = acquire_lock(&dir)?;
    let document = read_document(&dir.join(ACTIVITY_FILE))?;
    let runtime = record.runtime.as_ref();
    let turn = document
        .state
        .current_turn
        .as_ref()
        .and_then(|t| t.provider_turn_id.as_ref());
    let pending = document
        .pending_attention
        .iter()
        .find(|p| p.id == attention_id && p.kind == "approval");
    if record.agent != "claude"
        || runtime.is_none_or(|r| {
            r.launch_id != document.runtime_id || r.generation != document.runtime_generation
        })
        || document.runtime_unhealthy_reason.is_some()
        || provider_session_for_runtime(record, &document.runtime_id)?
            != document.provider_session_id
        || pending.is_none_or(|p| {
            p.certainty != AttentionCertainty::Exact
                || matches!(
                    p.extra.get("tool_name").and_then(Value::as_str),
                    Some("AskUserQuestion" | "ExitPlanMode")
                )
        })
    {
        return Err(crate::cli::permission::refusal(
            "permission-request-uncorrelated",
        ));
    }
    let mut calls = document.open_tool_calls.0.iter().filter(|call| {
        call.approval_id.as_deref() == Some(attention_id) && Some(&call.turn_id) == turn
    });
    match (calls.next(), calls.next()) {
        (Some(call), None) => operation(&call.call_id),
        _ => Err(crate::cli::permission::refusal(
            "permission-request-uncorrelated",
        )),
    }
}

/// Public attention summarizes only its first entry. Any approval or overflow
/// in the current runtime must refuse uncorrelated terminal input.
pub(crate) fn has_permission(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<bool, CliError> {
    // The caller holds the record lock and exclusive ingress probe: permission
    // writers cannot enter. Snapshots are atomically replaced, so reading here
    // needs no nested activity lock (native conversation commands hold it).
    let dir = session_dir(context, &record.id);
    let path = dir.join(ACTIVITY_FILE);
    if !path.exists() {
        return Ok(false);
    }
    let document = read_document(&path)?;
    if record.runtime.as_ref().is_none_or(|r| {
        r.launch_id != document.runtime_id || r.generation != document.runtime_generation
    }) {
        return Ok(false);
    }
    Ok(document
        .pending_attention
        .iter()
        .any(|p| p.kind == "approval")
        || document.overflow_attention.is_some())
}

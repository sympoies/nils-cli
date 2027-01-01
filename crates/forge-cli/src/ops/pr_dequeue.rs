//! One GitHub dequeue, fenced by an immediately preceding read and a fresh observation.
use std::time::Duration;

use super::github_write::{self as write, invalid};
use super::merge_policy::graphql_call;
use super::merge_queue::{self, QueueObservation};
use crate::backend::{BackendOutput, BackendRunner};
use crate::cli::{BINARY, GlobalFlags, PrDequeueArgs};
use crate::envelope::emit_success;
use crate::error::ForgeError;
use crate::github_permission;
use nils_common::cli_contract::{OutputFormat, schema_version_for};
use serde_json::{Value, json};

const OP: &str = "pr.dequeue";
// GitHub accepts only the pull request node ID and an optional clientMutationId.
const MUTATION: &str =
    "mutation ForgeDequeue($id:ID!){dequeuePullRequest(input:{id:$id}){mergeQueueEntry{id}}}";

pub fn run(
    global: &GlobalFlags,
    args: PrDequeueArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    run_with(
        &crate::rate_limit::default_runner().without_read_fallback(),
        global,
        args,
        format,
    )
}

fn run_with(
    runner: &impl BackendRunner,
    global: &GlobalFlags,
    args: PrDequeueArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let ctx = write::target(global, OP)?;
    let repo = ctx.repo.as_deref().expect("target repository");
    let (owner, name) = repo.split_once('/').expect("validated GitHub repository");
    let reason = write::validated_reason(OP, &args.reason)?;
    let expected = args.expected_head.to_ascii_lowercase();
    if expected.len() != 40 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(
            OP,
            "invalid_expected_head",
            "expected a full 40-digit hexadecimal PR head SHA",
        ));
    }
    let schema = schema_version_for(BINARY, OP, 1);
    let read = || merge_queue::observe(runner, &ctx, owner, name, args.id);
    let before = read().map_err(|err| match err.kind() {
        github_permission::KIND | "identity_operation_denied" | "backend_unauthenticated" => err,
        _ => ForgeError::unavailable(
            &schema,
            "dequeue_unknown",
            "Unable to verify the queue entry. No mutation sent.",
            None,
        ),
    })?;
    match before.state.as_str() {
        "MERGED" => {
            return Err(invalid(
                OP,
                "pr_merged",
                "The pull request has already merged.",
            ));
        }
        "CLOSED" => return Err(invalid(OP, "pr_closed", "The pull request is closed.")),
        _ => {}
    }
    let entry = before
        .entry
        .as_ref()
        .ok_or_else(|| invalid(OP, "not_queued", "The pull request is not queued."))?;
    if !before.head_sha.eq_ignore_ascii_case(&expected)
        || !entry.head_sha.eq_ignore_ascii_case(&expected)
    {
        return Err(ForgeError::validation_with_details(
            &schema,
            "head_mismatch",
            "The PR or queue entry head differs from --expected-head. No mutation sent.",
            json!({"expected_head":expected,"observed_head":before.head_sha,"entry_head":entry.head_sha}),
        ));
    }

    // Prepare no other provider calls between the guard and this single attempt.
    let after = if global.dry_run {
        None
    } else {
        let call = graphql_call(&ctx, MUTATION, &[("id", &before.id)], &[]).single_attempt();
        let result = runner.run_raw_with_timeout(&call, Some(Duration::from_secs(15)));
        let ack = acknowledgement(result, &entry.id)?;
        let after = read().ok().filter(|p| p.id == before.id);
        if let Some((kind, message)) = unverified(ack, after.as_ref(), &expected) {
            let observed = after.as_ref().map(|p| &p.head_sha);
            return Err(ForgeError::unavailable_with_details(
                &schema,
                kind,
                message,
                json!({"repository":repo,"number":args.id,"reason":reason,"previous_entry":entry,
                    "expected_head":expected,"observed_head":observed,"outcome":kind,
                    "merge_queue":{"queued":after.as_ref().map(|p|p.entry.is_some())},
                    "auto_merge":after.as_ref().map(|p|p.auto_merge)}),
            ));
        }
        after
    };
    let current = after.as_ref().unwrap_or(&before);
    let outcome = if global.dry_run {
        "dry_run"
    } else {
        "dequeued"
    };
    let receipt = json!({
        "provider":"github","repository":repo,"number":args.id,"outcome":outcome,
        "reason":reason,"expected_head":expected,"observed_head":current.head_sha,
        "previous_entry":entry,"state":current.state,"auto_merge":current.auto_merge,
        "merge_queue":{"queued":current.entry.is_some()},
        "checks":{"open":true,"queued_before":true,"head_matches":true}
    });
    Ok(emit_success(schema, receipt, format, |_| {
        println!(
            "{outcome} {repo}#{} entry {} position {} (open, head {} verified, queued={}, auto-merge={}) — {reason}",
            args.id,
            entry.id,
            entry.position,
            current.head_sha,
            current.entry.is_some(),
            current.auto_merge
        );
    }))
}

enum Ack {
    Removed,
    AlreadyGone,
    Unknown,
}

fn acknowledgement(
    result: Result<BackendOutput, ForgeError>,
    entry_id: &str,
) -> Result<Ack, ForgeError> {
    let out = match result {
        Ok(out) => out,
        Err(e)
            if matches!(
                e.kind(),
                "identity_operation_denied" | "backend_unauthenticated"
            ) =>
        {
            return Err(e);
        }
        Err(_) => return Ok(Ack::Unknown),
    };
    match merge_queue::response(&out) {
        Ok(v) if v["data"]["dequeuePullRequest"]["mergeQueueEntry"]["id"] == entry_id => {
            Ok(Ack::Removed)
        }
        Err(e) if e.kind() == github_permission::KIND => Err(e),
        Err(_) if already_gone(&out) => Ok(Ack::AlreadyGone),
        _ => Ok(Ack::Unknown),
    }
}

fn already_gone(out: &BackendOutput) -> bool {
    let absent = |s: &str| {
        let s = s.to_ascii_lowercase();
        s.contains("not in the merge queue") || s.contains("not in a merge queue")
    };
    if let Ok(v) = serde_json::from_str::<Value>(&out.stdout) {
        return v["errors"].as_array().is_some_and(|errors| {
            errors.len() == 1 && errors[0]["message"].as_str().is_some_and(absent)
        });
    }
    !out.status_success && absent(&out.stderr)
}

fn unverified(
    ack: Ack,
    after: Option<&QueueObservation>,
    expected: &str,
) -> Option<(&'static str, String)> {
    let unknown = (
        "dequeue_unknown",
        "Could not verify removal by this command. Inspect the PR before acting again.".to_owned(),
    );
    let Some(pr) = after else {
        return Some(unknown);
    };
    if !pr.head_sha.eq_ignore_ascii_case(expected) {
        return Some((
            "dequeue_head_changed",
            format!(
                "The head changed to {}. A replacement head may have been removed. Inspect the PR before requeueing.",
                pr.head_sha
            ),
        ));
    }
    Some(match pr.state.as_str() {
        "MERGED" => (
            "merged_during_dequeue",
            "The pull request merged during the attempt.".into(),
        ),
        "CLOSED" => (
            "closed_during_dequeue",
            "The pull request closed during the attempt.".into(),
        ),
        _ if pr.entry.is_some() && matches!(ack, Ack::Removed) => (
            "still_queued",
            "The pull request is still queued or has been queued again.".into(),
        ),
        _ if pr.entry.is_some() => unknown,
        _ if matches!(ack, Ack::AlreadyGone) => (
            "queue_entry_gone",
            "The entry left the queue independently before removal.".into(),
        ),
        _ if matches!(ack, Ack::Unknown) => unknown,
        _ if pr.auto_merge => (
            "auto_merge_active",
            "Auto-merge remains active and may queue this pull request again.".into(),
        ),
        _ => return None,
    })
}

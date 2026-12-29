//! One non-replayed GitHub workflow-run cancel, fenced by the PR or merge queue.
mod merge_group;
use super::github_write::{self as write, invalid};
use crate::backend::{BackendRunner, DryRunPayload};
use crate::cli::{BINARY, GlobalFlags, RunCancelArgs};
use crate::envelope::emit_success;
use crate::error::ForgeError;
use crate::provider::ProviderContext;
use nils_common::cli_contract::{OutputFormat, schema_version_for};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, Instant};

const OP: &str = "run.cancel";
const READ_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Deserialize)]
struct Run {
    id: u64,
    head_sha: String,
    event: Option<String>,
    // A deleted fork nulls the run head fields; the fence refuses them as an
    // ownership mismatch, not as an invalid response.
    head_branch: Option<String>,
    status: String,
    conclusion: Option<String>,
    html_url: String,
    head_repository: Option<Repo>,
    pull_requests: Vec<Pr>,
}
#[derive(Deserialize)]
struct Repo {
    full_name: String,
}
#[derive(Deserialize)]
struct Pr {
    number: u64,
}
#[derive(Serialize)]
struct Receipt {
    provider: &'static str,
    repository: String,
    run_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr: Option<u64>,
    run_head_sha: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_head: Option<String>,
    prior_status: String,
    status: String,
    conclusion: Option<String>,
    outcome: &'static str,
    cancel_requested: bool,
    receipt_error: Option<String>,
    url: String,
    // Present only for `--current-head`, so the superseded receipt is unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment_error: Option<String>,
}

pub fn run(
    global: &GlobalFlags,
    args: RunCancelArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let ctx = write::target(global, OP)?;
    if args.run_id == 0
        || args.pr == Some(0)
        || args.pr.is_none() != args.merge_group
        || !matches!(args.expected_head.len(), 40 | 64)
        || !args.expected_head.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(invalid(
            OP,
            "cancel_arguments_invalid",
            "run and PR ids must be positive and expected head must be a full hexadecimal SHA",
        ));
    }
    let repo = ctx.repo.as_deref().expect("target repository");
    let runner = crate::rate_limit::default_runner();
    let run_path = format!("repos/{repo}/actions/runs/{}", args.run_id);
    let schema = schema_version_for(BINARY, OP, 1);
    let before: Run = super::run_rerun::read(&runner, &ctx, &run_path, READ_TIMEOUT, OP)?;
    // The last read before the write fences the PR or the entire queue.
    // Neither read is atomic with the cancel request.
    let (current_head, reason) = if let Some(number) = args.pr {
        let pr: Value = super::run_rerun::read(
            &runner,
            &ctx,
            &format!("repos/{repo}/pulls/{number}"),
            READ_TIMEOUT,
            OP,
        )?;
        let reason = validated_reason(&args)?;
        fence(&before, &pr, &args, number)?;
        (
            Some(pr["head"]["sha"].as_str().unwrap_or_default().to_owned()),
            reason,
        )
    } else {
        merge_group::fence(&runner, &ctx, repo, &before, &args)?;
        (None, None)
    };
    if args.current_head && before.status != "completed" {
        refuse_uncancellable_status(&before.status, args.force_running)?;
    }
    let text = |p: &Receipt| {
        println!(
            "run {}: {} ({}/{})",
            p.run_id,
            p.outcome,
            p.status,
            p.conclusion.as_deref().unwrap_or("none")
        );
        if p.pr.is_none() {
            println!("group commit {}", p.run_head_sha);
        }
        println!("{}", p.url);
    };
    if before.status == "completed" {
        // The fenced run finished before the cancel could matter: report it
        // without a write.
        let receipt = Receipt {
            provider: "github",
            repository: repo.to_owned(),
            run_id: args.run_id,
            pr: args.pr,
            run_head_sha: before.head_sha,
            current_head,
            prior_status: before.status.clone(),
            status: before.status,
            conclusion: before.conclusion,
            outcome: "already_completed",
            cancel_requested: false,
            receipt_error: None,
            url: before.html_url,
            reason: None,
            comment_url: None,
            comment_error: None,
        };
        return Ok(emit_success(schema, receipt, format, text));
    }
    let mutation = super::run_rerun::call(&ctx, &format!("{run_path}/cancel"), true);
    if global.dry_run {
        return Ok(emit_success(
            schema,
            DryRunPayload::new(ctx.provider, &mutation),
            format,
            |p| println!("would run: {}", p.plan.join(" ")),
        ));
    }
    // REST writes are not replayed by the GraphQL rate-limit decorator. Even
    // ambiguous provider failures are returned without a second write.
    runner.run_with_timeout(&mutation, Some(READ_TIMEOUT))?;
    let mut receipt = Receipt {
        provider: "github",
        repository: repo.to_owned(),
        run_id: args.run_id,
        pr: args.pr,
        run_head_sha: before.head_sha,
        current_head,
        prior_status: before.status.clone(),
        status: before.status,
        conclusion: before.conclusion,
        outcome: "pending",
        cancel_requested: true,
        receipt_error: None,
        url: before.html_url,
        reason: reason.clone(),
        comment_url: None,
        comment_error: None,
    };
    observe(&runner, &ctx, &run_path, &args, &mut receipt);
    if let (Some(reason), Some(number)) = (&reason, args.pr) {
        // The cancel already happened; a failed or skipped comment is reported
        // in the receipt and never replays the cancel. Only a confirmed cancel
        // is announced to the PR.
        match receipt.outcome {
            "cancelled" => match post_comment(&runner, &ctx, repo, number, reason) {
                Ok(url) => receipt.comment_url = Some(url),
                Err(error) => receipt.comment_error = Some(error.kind().to_owned()),
            },
            "pending" => receipt.comment_error = Some("cancel_pending".to_owned()),
            _ => receipt.comment_error = Some("run_not_cancelled".to_owned()),
        }
    }
    Ok(emit_success(schema, receipt, format, text))
}

fn fence(run: &Run, pr: &Value, args: &RunCancelArgs, number: u64) -> Result<(), ForgeError> {
    let pr_head = pr["head"]["sha"].as_str().unwrap_or("");
    let pr_repo = pr["head"]["repo"]["full_name"].as_str().unwrap_or("");
    let pr_ref = pr["head"]["ref"].as_str().unwrap_or("");
    if pr["number"].as_u64() != Some(number) || !pr_head.eq_ignore_ascii_case(&args.expected_head) {
        return Err(invalid(
            OP,
            "pr_head_mismatch",
            "pull request does not match the expected current head",
        ));
    }
    if run.id != args.run_id
        || run.event.as_deref() == Some("merge_group")
        || pr_repo.is_empty()
        || !run
            .head_repository
            .as_ref()
            .is_some_and(|repo| repo.full_name.eq_ignore_ascii_case(pr_repo))
        || run.head_branch.as_deref() != Some(pr_ref)
        || (!run.pull_requests.is_empty() && !run.pull_requests.iter().any(|p| p.number == number))
    {
        return Err(invalid(
            OP,
            "run_pr_mismatch",
            "run does not belong to the requested pull request",
        ));
    }
    let at_current_head = run.head_sha.eq_ignore_ascii_case(&args.expected_head);
    if args.current_head && !at_current_head {
        return Err(invalid(
            OP,
            "run_not_current_head",
            "--current-head requires a run at the expected head",
        ));
    }
    if !args.current_head && at_current_head {
        return Err(invalid(
            OP,
            "run_is_current_head",
            "only a superseded run can be cancelled",
        ));
    }
    Ok(())
}

fn refuse_uncancellable_status(status: &str, force_running: bool) -> Result<(), ForgeError> {
    match status {
        "queued" | "waiting" => Ok(()),
        "in_progress" if force_running => Ok(()),
        "in_progress" => Err(invalid(
            OP,
            "run_in_progress",
            "a current-head run in progress needs --force-running",
        )),
        _ => Err(invalid(
            OP,
            "run_status_not_cancellable",
            "a current-head run can be cancelled only while queued or waiting",
        )),
    }
}

/// The reason for a current-head cancel, checked after the reads and before any write.
fn validated_reason(args: &RunCancelArgs) -> Result<Option<String>, ForgeError> {
    let Some(reason) = args.reason.as_deref() else {
        return Ok(None);
    };
    let reason = reason.trim();
    if reason.is_empty() || reason.len() > 2000 {
        return Err(invalid(
            OP,
            "reason_invalid",
            "reason must contain 1 to 2000 bytes",
        ));
    }
    if crate::backend::redact_tokens(reason) != reason {
        return Err(invalid(
            OP,
            "reason_invalid",
            "reason must not contain credentials",
        ));
    }
    write::guard_text(reason, "reason")?;
    Ok(Some(reason.to_owned()))
}

fn post_comment(
    runner: &impl BackendRunner,
    ctx: &ProviderContext,
    repo: &str,
    pr: u64,
    reason: &str,
) -> Result<String, ForgeError> {
    let mut argv: Vec<std::ffi::OsString> = vec!["api".into()];
    ctx.push_github_api_hostname(&mut argv);
    argv.extend([
        format!("repos/{repo}/issues/{pr}/comments").into(),
        "--method".into(),
        "POST".into(),
        "--raw-field".into(),
        format!("body=Cancelled a workflow run on the current head; rerun it when ready. Reason: {reason}").into(),
        "--jq".into(),
        ".html_url".into(),
    ]);
    let call = crate::backend::BackendCall::new(crate::backend::BackendProgram::Gh, argv);
    let out = runner.run_with_timeout(&call, Some(READ_TIMEOUT))?;
    Ok(out.stdout.trim().to_owned())
}

fn observe(
    runner: &impl BackendRunner,
    ctx: &ProviderContext,
    path: &str,
    args: &RunCancelArgs,
    receipt: &mut Receipt,
) {
    let deadline = Instant::now()
        + Duration::from_secs(if args.receipt_timeout_secs == 0 {
            15
        } else {
            args.receipt_timeout_secs
        });
    loop {
        let result = observe_once(runner, ctx, path, receipt, deadline);
        if let Err(error) = result {
            // The write already succeeded. Preserve that fact and never turn
            // a receipt read failure into an invitation to cancel again.
            receipt.receipt_error = Some(error.kind().to_owned());
            return;
        }
        if receipt.outcome != "pending"
            || args.receipt_timeout_secs == 0
            || Instant::now() >= deadline
        {
            return;
        }
        std::thread::sleep(
            Duration::from_millis(250).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

fn observe_once(
    runner: &impl BackendRunner,
    ctx: &ProviderContext,
    path: &str,
    receipt: &mut Receipt,
    deadline: Instant,
) -> Result<(), ForgeError> {
    let remaining = || {
        deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1))
            .min(READ_TIMEOUT)
    };
    let after: Run = super::run_rerun::read(runner, ctx, path, remaining(), OP)?;
    if after.id != receipt.run_id
        || (receipt.pr.is_none() && !after.head_sha.eq_ignore_ascii_case(&receipt.run_head_sha))
    {
        return Err(invalid(
            OP,
            "cancel_receipt_mismatch",
            "receipt does not match the requested run",
        ));
    }
    let resolved = after.status == "completed";
    let cancelled = after.conclusion.as_deref() == Some("cancelled");
    receipt.status = after.status;
    receipt.conclusion = after.conclusion;
    if resolved {
        receipt.outcome = if cancelled { "cancelled" } else { "completed" };
    }
    Ok(())
}

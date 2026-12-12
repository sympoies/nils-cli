//! One non-replayed GitHub workflow-run cancel, fenced by the PR and current head.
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
    pr: u64,
    run_head_sha: String,
    current_head: String,
    prior_status: String,
    status: String,
    conclusion: Option<String>,
    outcome: &'static str,
    cancel_requested: bool,
    receipt_error: Option<String>,
    url: String,
}

pub fn run(
    global: &GlobalFlags,
    args: RunCancelArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let ctx = write::target(global, OP)?;
    if args.run_id == 0
        || args.pr == 0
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
    // Read the PR after the run and immediately before the write. The fence
    // is not atomic with the cancel request; see the spec for the race note.
    let pr: Value = super::run_rerun::read(
        &runner,
        &ctx,
        &format!("repos/{repo}/pulls/{}", args.pr),
        READ_TIMEOUT,
        OP,
    )?;
    fence(&before, &pr, &args)?;
    let text = |p: &Receipt| {
        println!(
            "run {}: {} ({}/{})",
            p.run_id,
            p.outcome,
            p.status,
            p.conclusion.as_deref().unwrap_or("none")
        );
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
            current_head: pr["head"]["sha"].as_str().unwrap_or("").to_owned(),
            prior_status: before.status.clone(),
            status: before.status,
            conclusion: before.conclusion,
            outcome: "already_completed",
            cancel_requested: false,
            receipt_error: None,
            url: before.html_url,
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
        current_head: pr["head"]["sha"].as_str().unwrap_or("").to_owned(),
        prior_status: before.status.clone(),
        status: before.status,
        conclusion: before.conclusion,
        outcome: "pending",
        cancel_requested: true,
        receipt_error: None,
        url: before.html_url,
    };
    observe(&runner, &ctx, &run_path, &args, &mut receipt);
    Ok(emit_success(schema, receipt, format, text))
}

fn fence(run: &Run, pr: &Value, args: &RunCancelArgs) -> Result<(), ForgeError> {
    let pr_head = pr["head"]["sha"].as_str().unwrap_or("");
    let pr_repo = pr["head"]["repo"]["full_name"].as_str().unwrap_or("");
    let pr_ref = pr["head"]["ref"].as_str().unwrap_or("");
    if pr["number"].as_u64() != Some(args.pr) || !pr_head.eq_ignore_ascii_case(&args.expected_head)
    {
        return Err(invalid(
            OP,
            "pr_head_mismatch",
            "pull request does not match the expected current head",
        ));
    }
    if run.id != args.run_id
        || pr_repo.is_empty()
        || !run
            .head_repository
            .as_ref()
            .is_some_and(|repo| repo.full_name.eq_ignore_ascii_case(pr_repo))
        || run.head_branch.as_deref() != Some(pr_ref)
        || (!run.pull_requests.is_empty() && !run.pull_requests.iter().any(|p| p.number == args.pr))
    {
        return Err(invalid(
            OP,
            "run_pr_mismatch",
            "run does not belong to the requested pull request",
        ));
    }
    if run.head_sha.eq_ignore_ascii_case(&args.expected_head) {
        return Err(invalid(
            OP,
            "run_is_current_head",
            "only a superseded run can be cancelled",
        ));
    }
    Ok(())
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
    if after.id != receipt.run_id {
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

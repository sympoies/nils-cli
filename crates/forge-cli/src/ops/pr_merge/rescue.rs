//! GitHub queue rescue. No delivery macro or configuration selects this path.
use super::*;
use crate::ops::{github_write, pr_checks::github_gate, pr_reviews, review_state};
use serde_json::{Value, json};
use std::io::Read;

fn refuse(kind: &'static str, message: &str) -> ForgeError {
    ForgeError::validation(schema_err(), kind, message, None)
}

pub(super) fn changed() -> ForgeError {
    refuse(
        "rescue_subject_changed",
        "the PR or queue policy changed during rescue admission",
    )
}

fn approval_required() -> ForgeError {
    refuse(
        "rescue_approval_required",
        "rescue requires approval on the exact head from a reviewer with push access and no outstanding changes requested",
    )
}

pub(super) fn validate(ctx: &ProviderContext, args: &PrMergeArgs) -> Result<String, ForgeError> {
    if ctx.provider != Provider::GitHub || ctx.repo.is_none() {
        return Err(ForgeError::provider_unsupported(
            schema_err(),
            "rescue requires a resolved GitHub repository",
            None,
        ));
    }
    if args.id == 0
        || args
            .expected_head_sha
            .as_deref()
            .is_none_or(|sha| sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()))
        || args
            .expected_base
            .as_deref()
            .is_none_or(|base| base.trim().is_empty())
    {
        return Err(refuse(
            "invalid_rescue_target",
            "supply a positive PR number, full 40-digit head SHA and exact base branch",
        ));
    }
    let invalid = || {
        refuse(
            "reason_invalid",
            "supply a readable UTF-8 reason file of at most 2000 bytes",
        )
    };
    let file = std::fs::File::open(args.reason_file.as_ref().ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    let mut text = String::new();
    if !file.metadata().is_ok_and(|m| m.is_file())
        || file
            .take(2002)
            .read_to_string(&mut text)
            .map_err(|_| invalid())?
            > 2001
    {
        return Err(invalid());
    }
    let reason = github_write::validated_reason(SCHEMA, &text).map_err(|_| invalid())?;
    Ok(review_state::sha256_digest(reason.as_bytes()))
}

pub(super) fn ensure_subject(
    ctx: &ProviderContext,
    id: u64,
    pr: &pr_view::PrViewPayload,
    raw: &str,
) -> Result<(), ForgeError> {
    let invalid = || {
        refuse(
            "rescue_not_mergeable",
            "rescue requires an open, mergeable pull request with complete metadata",
        )
    };
    let value: Value = serde_json::from_str(raw).map_err(|_| invalid())?;
    let repo = ctx.repo.as_deref().ok_or_else(invalid)?;
    if pr.number != id
        || !pr
            .url
            .eq_ignore_ascii_case(&format!("https://{}/{repo}/pull/{id}", ctx.host))
        || pr.state != "open"
        || pr.mergeable != "yes"
        || !value["isDraft"].is_boolean()
        || !value["body"].is_string()
        || pr.head_repository.is_none()
        || pr.head.is_empty()
    {
        return Err(invalid());
    }
    if value["reviewDecision"] != "APPROVED" {
        return Err(approval_required());
    }
    Ok(())
}

pub(super) fn verify(
    runner: &impl BackendRunner,
    ctx: &ProviderContext,
    pr: &PrView,
    repo: &RepoViewPayload,
    policy: Option<&merge_policy::MergePolicy>,
    names: &[String],
) -> Result<(), ForgeError> {
    let method = policy
        .and_then(|p| p.queue.as_ref()?.method)
        .ok_or_else(|| {
            refuse(
                "rescue_queue_required",
                "rescue requires an applicable queue with a known merge method",
            )
        })?;
    if !ctx
        .repo
        .as_deref()
        .is_some_and(|target| target.eq_ignore_ascii_case(&format!("{}/{}", repo.owner, repo.name)))
        || !repo.merge_methods_allowed.contains(&method.as_str())
    {
        return Err(changed());
    }
    let head = pr.head_sha.as_deref().ok_or_else(changed)?;
    let reviews = pr_reviews::compute_for_pr(runner, ctx, pr.number, &pr.url)
        .map_err(|_| approval_required())?;
    if reviews.head_sha != head {
        return Err(approval_required());
    }
    let submitted = reviews
        .current_head_reviews
        .iter()
        .chain(&reviews.stale_reviews);
    if submitted.clone().any(|review| {
        review.author.trim().is_empty()
            || review.database_id.is_none()
            || review.submitted_at.parse::<jiff::Timestamp>().is_err()
    }) {
        return Err(approval_required());
    }
    let mut approved = false;
    for review in review_convergence::effective_opinions(submitted) {
        if review.state == "CHANGES_REQUESTED" {
            return Err(approval_required());
        }
        if review.approves(head) {
            approved |= reviews
                .review_push_access
                .get(&review.id)
                .copied()
                .flatten()
                .ok_or_else(approval_required)?;
        }
    }
    if !approved {
        return Err(approval_required());
    }
    github_gate::verify_rescue(
        runner,
        ctx,
        pr.number,
        github_gate::MergeChecks {
            names,
            sha: Some(head),
            base: &pr.base,
        },
        method,
    )
}

pub(super) fn finish(
    runner: &impl BackendRunner,
    ctx: &ProviderContext,
    global: &GlobalFlags,
    format: OutputFormat,
    admission: MergeAdmission,
    digest: String,
) -> Result<i32, ForgeError> {
    let pr = admission.pr;
    let method = admission.method.as_str();
    let repo = format!("{}/{}", admission.repo.owner, admission.repo.name);
    let head = pr.head_sha.as_deref().ok_or_else(changed)?;
    if !global.dry_run {
        return execute(runner, ctx, &pr, admission.method, &digest, format);
    }
    let checks = json!({"head":"passed","base":"passed","mergeability":"passed","approval":"passed",
        "checks":"passed","authority":"passed","review_policy":"passed","holds":"passed","freeze":"passed",
        "threads":"passed","tasks":"passed","branch_dependencies":"passed","queue_method":"passed"});
    let payload = json!({"provider":"github","repository":repo,"number":pr.number,"head_sha":head,
        "base":pr.base,"method":method,"reason_digest":digest,"outcome":"dry_run","checks":checks});
    Ok(emit_success(
        schema_version_for(BINARY, SCHEMA, SCHEMA_VERSION),
        payload,
        format,
        |_| {
            println!(
                "Rescue preview {repo}#{} at {head} into {} via {method}",
                pr.number, pr.base
            );
            for gate in checks.as_object().expect("check object").keys() {
                println!("{gate} passed");
            }
        },
    ))
}

const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

fn execute(
    runner: &impl BackendRunner,
    ctx: &ProviderContext,
    pr: &PrView,
    method: MergeMethod,
    digest: &str,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let repo = ctx.repo.as_deref().ok_or_else(changed)?;
    let head = pr.head_sha.as_deref().ok_or_else(changed)?;
    let mut call = build_live_merge_call(ctx, pr.number, pr, method, false)?.single_attempt();
    call.argv.push("--admin".into());

    // Admission has settled. Neither a timeout nor throttling can authorize a
    // second attempt. A lost acknowledgement is resolved only by fresh state.
    runner.release_call_budget();
    let acknowledged = runner
        .run_raw_with_timeout(&call, Some(TIMEOUT))
        .is_ok_and(|result| result.status_success);
    let merged = read_back(runner, ctx, pr, head);
    let mut receipt = json!({
        "provider":"github","repository":repo,"number":pr.number,"head_sha":head,
        "base":pr.base,"method":method.as_str(),"reason_digest":digest,
        "timestamp":jiff::Timestamp::now().to_string(),"acknowledged":acknowledged,
        "merge_sha":merged,"outcome":if merged.is_some() {"merged"} else {"unknown"}
    });
    if merged.is_none() {
        let message = "Rescue outcome unknown. Stop and inspect the PR and target branch before any further attempt.";
        let message = match format {
            OutputFormat::Json => message.to_owned(),
            OutputFormat::Text => format!("{message}\n{receipt}"),
        };
        return Err(ForgeError::unavailable_with_details(
            schema_err(),
            "rescue_outcome_unknown",
            message,
            receipt,
        ));
    }
    let base = if pr
        .base
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b))
    {
        pr.base.clone()
    } else {
        format!("'{}'", pr.base.replace('\'', "'\\''"))
    };
    let follow_up = format!("forge-cli workflow dispatch <workflow> --ref {base}");
    receipt["follow_up"] = json!(follow_up);
    Ok(emit_success(
        schema_version_for(BINARY, SCHEMA, SCHEMA_VERSION),
        receipt,
        format,
        |data| println!("{data}"),
    ))
}

fn read_back(
    runner: &impl BackendRunner,
    ctx: &ProviderContext,
    pr: &PrView,
    head: &str,
) -> Option<String> {
    let mut argv = vec![
        "pr".into(),
        "view".into(),
        pr.number.to_string().into(),
        "--json".into(),
        "number,url,state,headRefOid,baseRefName,mergeCommit".into(),
    ];
    ctx.push_repo_override(&mut argv);
    let output = runner
        .run_with_timeout(
            &BackendCall::new(BackendProgram::Gh, argv).single_attempt(),
            Some(TIMEOUT),
        )
        .ok()?;
    let view: Value = serde_json::from_str(&output.stdout).ok()?;
    let sha = view["mergeCommit"]["oid"].as_str()?;
    (view["number"] == pr.number
        && view["url"] == pr.url
        && view["state"] == "MERGED"
        && view["headRefOid"] == head
        && view["baseRefName"] == pr.base
        && sha.len() == 40
        && sha.bytes().all(|b| b.is_ascii_hexdigit()))
    .then(|| sha.to_owned())
}

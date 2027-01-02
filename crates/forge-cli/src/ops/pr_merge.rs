//! `pr merge` atom — the heaviest single atom in the v1 surface.
//!
//! Spec / ops: `cli.forge-cli.pr.merge.v1`. Layers nine lock-down policy
//! rules on top of a backend invocation:
//!
//! | Rule                                | Triggered when                                              | Error kind                | Exit       |
//! | ----------------------------------- | ----------------------------------------------------------- | ------------------------- | ---------- |
//! | 4 — worktree_clean                  | local repo has uncommitted changes                          | `dirty_worktree`          | DATA 65    |
//! | 6 — default_branch_protected        | PR base ≠ repo default branch, `--allow-non-default-base=0` | `default_branch_protected`| DATA 65    |
//! | 7 — draft_merge_refused             | `pr view` returns `draft=true`                              | `draft_merge_refused`     | DATA 65    |
//! | 8 — required_checks_green (TTL=0)   | fresh `pr.checks --required-only` not all green             | `checks_pending`/`failed` | DATA / RT  |
//! | 8 — checks_registered (TTL=0)       | no required checks *and* no visible rows, no `--allow-no-checks` / `[checks] none` | `checks_not_registered` | DATA 65 |
//! | 9 — merge_method_supported          | resolved method not in `repo.view.merge_methods_allowed`    | `merge_method_unsupported`| DATA 65    |
//! | 20 — branch_dependencies           | source branch has open dependents or cannot be read        | branch-specific kind      | DATA / UNAV |
//! | 10 — keep_branch_conflict           | `--keep-branch` set while `[merge].delete_branch=true`      | `keep_branch_conflict`    | DATA 65    |
//! | 12 — review_convergence             | enabled native-review policy has not converged              | review-specific kind       | DATA / UNAV |
//! | 13 — review_threads_resolved        | unresolved review threads, `--allow-unresolved-threads=0`   | `unresolved_review_threads`| DATA 65   |
//! | 14 — tasklist_complete              | unchecked task-list items, `--allow-unchecked-tasks=0`      | `unchecked_task_items`    | DATA 65    |
//!
//! Backend argv (per ops YAML):
//! - GitHub: `gh pr merge <id> --{method} [--delete-branch]`
//! - GitLab: `glab mr merge <id> [--squash] [--remove-source-branch]`
//!
//! Post-merge: re-fetches `pr.view` with `mergeCommit` / `merge_commit_sha`
//! included so the envelope can surface `data.merge_sha`.

use std::ffi::OsString;
use std::path::PathBuf;

use nils_common::cli_contract::{OutputFormat, schema_version_for};
use serde::Serialize;

use crate::backend::{BackendCall, BackendProgram, BackendRunner, BackendSuccess, DryRunPayload};
use crate::cli::{BINARY, GlobalFlags, PrMergeArgs};
use crate::config::{ForgeConfig, MergeMethod, ReviewConvergencePolicy};
use crate::envelope::emit_success;
use crate::error::ForgeError;
use crate::ops::gitlab_api;
use crate::ops::merge_policy;
use crate::ops::pr_hold;
use crate::ops::pr_review_loop::ReviewLoopMergeGate;
use crate::ops::pr_review_threads;
use crate::ops::pr_tasks;
use crate::ops::pr_view;
use crate::ops::pr_wait_checks::{Clock, SystemClock};
use crate::ops::repo_view::{self, RepoViewPayload};
use crate::ops::required_check_gate::{CheckPresence, ensure_required_checks_green};
use crate::ops::review_convergence::{self, ReviewConvergenceSnapshot};
use crate::provider::{Provider, ProviderContext, detect, git_remote_url};
use crate::rate_limit::{call_budget, default_runner};
use crate::validations::{delivery_base_matches, git_status_porcelain, worktree_clean};

mod rescue;

pub const SCHEMA: &str = "pr.merge";
pub const SCHEMA_VERSION: u32 = 1;

/// Envelope payload for `cli.forge-cli.pr.merge.v1`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PrMergePayload {
    pub provider: &'static str,
    pub number: u64,
    pub url: String,
    pub merge_sha: String,
    pub method: &'static str,
    pub deleted_branch: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_cleanup: Option<super::stacked_branch::BranchCleanup>,
    /// True when the base branch required a merge queue and the PR landed
    /// through it instead of the direct merge API.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub merge_queue: bool,
    /// Recorded `--allow-merge-freeze` bypass: the freeze issues it named and
    /// the reason; absent when no freeze was active.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_freeze_override: Option<merge_policy::FreezeOverride>,
    pub base: String,
    pub head: String,
    /// Recorded `--allow-unchecked-tasks-reason` when the task-list gate
    /// (rule 14) was explicitly bypassed; absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unchecked_tasks_override_reason: Option<String>,
    /// Recorded `--allow-unresolved-threads-reason` when the unresolved-threads
    /// gate (rule 13) was explicitly bypassed; absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unresolved_threads_override_reason: Option<String>,
    /// Recorded `--allow-no-checks-reason` (or the base branch's
    /// `[checks].none_reason`) when the head merged with no required checks
    /// registered (rule 8); absent otherwise. This is the only
    /// durable record that a merge happened without CI evidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_checks_override_reason: Option<String>,
    /// Outdated unresolved review threads mechanically dispositioned `stale`
    /// at rule 13 (the anchored diff hunk changed) so they no longer block;
    /// recorded for auditability. Empty/absent when none were dispositioned.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stale_thread_dispositions: Vec<pr_review_threads::StaleThreadDisposition>,
    /// Present only when the default-off review convergence policy resolves
    /// enabled for this invocation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_convergence: Option<ReviewConvergenceSnapshot>,
    /// Present when this PR has a durable review-loop ledger. The exact tip is
    /// re-read immediately before the provider merge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_loop: Option<ReviewLoopMergeGate>,
}

pub fn run(
    global: &GlobalFlags,
    args: PrMergeArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    // The merge gate reads the whole pull request through the designated
    // review, so it carries the provider call budget (sympoies/nils-cli#4568).
    let runner = default_runner().with_call_budget();
    let runner = if args.bypass_queue {
        runner.without_read_fallback()
    } else {
        runner
    };
    let workdir = std::env::current_dir().map_err(|e| {
        ForgeError::software(
            schema_err(),
            "could not resolve current dir",
            Some(e.to_string()),
        )
    })?;
    let outcome = run_with(&runner, global, &args, format, &workdir, git_remote_url);
    call_budget::settle(&runner, outcome)
}

pub fn run_with<R: BackendRunner, F: Fn(&str) -> Option<String>>(
    runner: &R,
    global: &GlobalFlags,
    args: &PrMergeArgs,
    format: OutputFormat,
    workdir: &std::path::Path,
    remote_url_lookup: F,
) -> Result<i32, ForgeError> {
    if args.bypass_queue != args.reason_file.is_some()
        || (args.bypass_queue && (args.expected_head_sha.is_none() || args.expected_base.is_none()))
    {
        return Err(ForgeError::validation(
            schema_err(),
            "rescue_arguments_required",
            "rescue requires --bypass-queue, --reason-file, --expected-head and --expected-base together",
            None,
        ));
    }
    let ctx = detect(
        global.provider_hint(),
        &global.remote,
        global.repo.as_deref(),
        remote_url_lookup,
    )?;

    super::pr_review_handoff::ensure_provider(&ctx)?;

    // Load layered config (global ~/.config/forge-cli + per-repo
    // .forge-cli.toml) so the method default + delete_branch default flow from
    // either layer when no explicit flag is set. `repo_delete_branch` keeps the
    // repo-layer `delete_branch` value alone for the rule-10 conflict check.
    let (cfg, repo_delete_branch) = load_merge_config(workdir);
    let method = cfg.resolve_merge_method(args.method.map(|m| m.into_method()));
    let cfg_delete = cfg.resolve_delete_branch(None);
    // --keep-branch flips the implicit-true default off; explicit conflict
    // (rule 10) fires only when the user paired --keep-branch with an explicit
    // [merge].delete_branch = true config in the same repo.
    enforce_keep_branch_conflict(args.keep_branch, repo_delete_branch)?;
    let delete_branch = if args.keep_branch { false } else { cfg_delete };
    pr_hold::validate_config(&cfg)?;
    let policy = resolve_review_convergence_policy(&cfg, args.review_convergence)?;
    ensure_review_convergence_provider(ctx.provider, &policy)?;

    if args.bypass_queue {
        let digest = rescue::validate(&ctx, args)?;
        let admission = admit(
            runner,
            &SystemClock,
            global,
            &ctx,
            args,
            workdir,
            ResolvedMergeSettings {
                method,
                delete_branch: false,
                review_policy: &policy,
                hold_labels: &cfg.resolve_hold_labels(),
            },
            None,
        );
        let admission = call_budget::settle(runner, admission)?;
        return rescue::finish(runner, &ctx, global, format, admission, digest);
    }

    if global.dry_run {
        if std::env::var("AGENT_REVIEWER_SESSION").is_ok_and(|v| !v.is_empty()) {
            let view = pr_view::compute(runner, &ctx, args.id)?;
            let head = view.head_sha.as_deref().ok_or_else(|| {
                ForgeError::validation(
                    schema_err(),
                    "awaiting_designated_review",
                    "assigned merge requires a provider head",
                    None,
                )
            })?;
            super::pr_merge_review::ensure_merge_ready(
                runner,
                &ctx,
                &view.url,
                args.id,
                head,
                true,
                args.review_convergence,
                &mut None,
            )?;
        }
        call_budget::settle(runner, Ok(()))?;
        let call = build_dry_run_merge_call(&ctx, args.id, method, delete_branch);
        let payload = DryRunPayload::new(ctx.provider, &call).with_review_convergence(&policy);
        return Ok(emit_success(
            schema_version_for(BINARY, SCHEMA, SCHEMA_VERSION),
            payload,
            format,
            |p| println!("would run: {plan}", plan = p.plan.join(" ")),
        ));
    }

    let clock = SystemClock;
    let payload = run_lockdown_chain(
        runner,
        &clock,
        global,
        &ctx,
        args,
        workdir,
        ResolvedMergeSettings {
            method,
            delete_branch,
            review_policy: &policy,
            hold_labels: &cfg.resolve_hold_labels(),
        },
        None,
    );
    let payload = call_budget::settle(runner, payload)?;
    Ok(emit_success(
        schema_version_for(BINARY, SCHEMA, SCHEMA_VERSION),
        payload,
        format,
        render_text,
    ))
}

/// Macro-facing entry point: run the entire lock-down chain + merge +
/// post-merge fetch and return the typed payload without emitting an
/// envelope. The macro is responsible for surfacing the result through the
/// composite `data.steps[]` envelope.
pub fn compute<R: BackendRunner>(
    runner: &R,
    global: &GlobalFlags,
    args: &PrMergeArgs,
    workdir: &std::path::Path,
) -> Result<PrMergePayload, ForgeError> {
    let clock = SystemClock;
    compute_with_clock(runner, &clock, global, args, workdir, None)
}

/// Clock-injected merge entry point used by `pr deliver` so its test clock
/// also drives the review quiet window deterministically. `carried` seeds the
/// review gate with the test-change comparison `pr deliver`'s delivery gate
/// already admitted, so the merge reuses it instead of recomputing it.
pub fn compute_with_clock<R: BackendRunner, C: Clock>(
    runner: &R,
    clock: &C,
    global: &GlobalFlags,
    args: &PrMergeArgs,
    workdir: &std::path::Path,
    carried: Option<super::pr_review_handoff::test_integrity::Comparison>,
) -> Result<PrMergePayload, ForgeError> {
    let ctx = detect(
        global.provider_hint(),
        &global.remote,
        global.repo.as_deref(),
        git_remote_url,
    )?;
    let (cfg, repo_delete_branch) = load_merge_config(workdir);
    let method = cfg.resolve_merge_method(args.method.map(|m| m.into_method()));
    let cfg_delete = cfg.resolve_delete_branch(None);
    enforce_keep_branch_conflict(args.keep_branch, repo_delete_branch)?;
    let delete_branch = if args.keep_branch { false } else { cfg_delete };
    pr_hold::validate_config(&cfg)?;
    let policy = resolve_review_convergence_policy(&cfg, args.review_convergence)?;
    ensure_review_convergence_provider(ctx.provider, &policy)?;
    run_lockdown_chain(
        runner,
        clock,
        global,
        &ctx,
        args,
        workdir,
        ResolvedMergeSettings {
            method,
            delete_branch,
            review_policy: &policy,
            hold_labels: &cfg.resolve_hold_labels(),
        },
        carried,
    )
}

/// Load the layered merge config and, alongside the merged view, surface the
/// repo-layer `[merge].delete_branch` value on its own.
///
/// Rule 10 (`keep_branch_conflict`) must check only an explicit *repo*
/// `.forge-cli.toml` opt-in: an explicit `--keep-branch` outranks a global
/// default in the precedence chain (`explicit flag > repo > global > spec
/// default`), so a global `delete_branch = true` must not collide with it.
/// The merged `cfg` is still used for every other resolution (method, the
/// effective `delete_branch` default when `--keep-branch` is absent).
fn load_merge_config(workdir: &std::path::Path) -> (ForgeConfig, Option<bool>) {
    let repo = ForgeConfig::load_from(workdir, find_git_toplevel(workdir).as_deref());
    let repo_delete_branch = repo.merge_delete_branch;
    (
        ForgeConfig::load_global().overlaid_by(repo),
        repo_delete_branch,
    )
}

pub(crate) fn resolve_review_convergence_for_workdir(
    workdir: &std::path::Path,
    explicit_required: Option<bool>,
    provider: Provider,
) -> Result<crate::config::ReviewConvergencePolicy, ForgeError> {
    let (cfg, _) = load_merge_config(workdir);
    let policy = resolve_review_convergence_policy(&cfg, explicit_required)?;
    ensure_review_convergence_provider(provider, &policy)?;
    Ok(policy)
}

/// `owner/name` of `remote` in the checkout at `workdir`, or `None` when the
/// remote is missing or not slug-shaped.
fn remote_slug(workdir: &std::path::Path, remote: &str) -> Option<String> {
    let output = std::process::Command::new("git")
        .current_dir(workdir)
        .args(["remote", "get-url", remote])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    crate::provider::parse_slug(String::from_utf8_lossy(&output.stdout).trim())
}

fn resolve_review_convergence_policy(
    cfg: &ForgeConfig,
    explicit_required: Option<bool>,
) -> Result<crate::config::ReviewConvergencePolicy, ForgeError> {
    let policy = cfg.resolve_review_convergence(explicit_required);
    ensure_review_convergence_config_valid(cfg, &policy)?;
    Ok(policy)
}

fn ensure_review_convergence_config_valid(
    cfg: &ForgeConfig,
    policy: &crate::config::ReviewConvergencePolicy,
) -> Result<(), ForgeError> {
    let invalid = cfg.invalid_review_convergence_warnings();
    if !policy.require || invalid.is_empty() {
        return Ok(());
    }
    Err(ForgeError::validation(
        schema_err(),
        "invalid_review_convergence_config",
        "enabled review convergence has invalid configuration",
        Some(invalid.join(",")),
    ))
}

fn ensure_review_convergence_provider(
    provider: Provider,
    policy: &ReviewConvergencePolicy,
) -> Result<(), ForgeError> {
    if !policy.require || matches!(provider, Provider::GitHub) {
        return Ok(());
    }
    Err(ForgeError::provider_unsupported(
        schema_err(),
        format!(
            "review convergence is GitHub-only in v1 (provider: {})",
            provider.as_str()
        ),
        None,
    ))
}

struct ResolvedMergeSettings<'a> {
    method: MergeMethod,
    delete_branch: bool,
    review_policy: &'a crate::config::ReviewConvergencePolicy,
    hold_labels: &'a [String],
}

/// Whether rule 8 may pass a head with no registered checks, and the reason
/// recorded when it does. An explicit `--allow-no-checks` wins; otherwise a
/// `[checks] none = true` declaration supplies its `none_reason`.
struct NoChecksAllowance {
    allowed: bool,
    reason: Option<String>,
}

impl NoChecksAllowance {
    fn resolve(
        args: &PrMergeArgs,
        ctx: &ProviderContext,
        workdir: &std::path::Path,
        remote: &str,
        base: &str,
    ) -> Self {
        if args.allow_no_checks {
            return Self {
                allowed: true,
                reason: args.allow_no_checks_reason.clone(),
            };
        }
        let reason = declared_no_checks_reason_on_base(workdir, ctx.repo.as_deref(), remote, base);
        Self {
            allowed: reason.is_some(),
            reason,
        }
    }
}

/// The `[checks].none_reason` declared by the global config layered with the
/// repo `.forge-cli.toml` **as committed on the base branch**
/// (`refs/remotes/<remote>/<base>`), not the working tree.
///
/// `[checks] none` loosens the fail-closed rule 8, and the working tree may be
/// the unmerged PR head: a PR that deletes its CI and adds the declaration
/// must not waive its own gate. The base branch holds only what already
/// merged, so a repository opts out by landing the declaration first.
///
/// The declaration also speaks only for its own repository: when the PR is
/// addressed as `target_repo` (e.g. through `--repo`) and that is not the
/// checkout's `<remote>` repository, it is ignored.
pub(crate) fn declared_no_checks_reason_on_base(
    workdir: &std::path::Path,
    target_repo: Option<&str>,
    remote: &str,
    base: &str,
) -> Option<String> {
    let remote_repo = remote_slug(workdir, remote)?;
    if target_repo.is_some_and(|target| !target.eq_ignore_ascii_case(&remote_repo)) {
        return None;
    }
    let toplevel = find_git_toplevel(workdir)?;
    let base_ref = format!("refs/remotes/{remote}/{base}");
    ForgeConfig::load_global()
        .overlaid_by(ForgeConfig::load_from_git_ref(
            workdir, &toplevel, &base_ref,
        ))
        .declared_no_checks_reason()
        .map(str::to_string)
}

/// Read-only gate result. Only the mutation path may release the call budget.
struct MergeAdmission {
    pr: PrView,
    repo: RepoViewPayload,
    policy: Option<merge_policy::MergePolicy>,
    method: MergeMethod,
    merge_freeze_override: Option<merge_policy::FreezeOverride>,
    no_checks: NoChecksAllowance,
    review_loop: Option<super::pr_merge_review::MergeReviewGate>,
    review_snapshot: Option<ReviewConvergenceSnapshot>,
    stale_thread_dispositions: Vec<pr_review_threads::StaleThreadDisposition>,
    branch_cleanup: Option<super::stacked_branch::BranchCleanup>,
    delete_branch: bool,
}

#[allow(clippy::too_many_arguments)]
fn admit<R: BackendRunner, C: Clock>(
    runner: &R,
    clock: &C,
    global: &GlobalFlags,
    ctx: &ProviderContext,
    args: &PrMergeArgs,
    workdir: &std::path::Path,
    settings: ResolvedMergeSettings<'_>,
    carried: Option<super::pr_review_handoff::test_integrity::Comparison>,
) -> Result<MergeAdmission, ForgeError> {
    // Rule 4 — clean worktree.
    worktree_clean(workdir, git_status_porcelain)?;

    // Rule 7 + base discovery — fetch pr.view once and reuse.
    let pr = fetch_pr_view(runner, ctx, args.id, args.bypass_queue)?;
    if let Some(expected_base) = args.expected_base.as_deref() {
        delivery_base_matches(expected_base, &pr.base)?;
    }
    if let Some(expected) = args.expected_head_sha.as_deref()
        && pr.head_sha.as_deref() != Some(expected)
    {
        return Err(ForgeError::validation(
            schema_err(),
            "test_first_evidence_provider_head_mismatch",
            "the provider PR/MR head changed after subject verification",
            Some(format!(
                "attested_head={expected} provider_head={}",
                pr.head_sha.as_deref().unwrap_or("<missing>")
            )),
        ));
    }
    let convergence_head = if settings.review_policy.require {
        Some(
            pr.head_sha
                .as_deref()
                .filter(|head| !head.is_empty())
                .ok_or_else(|| {
                    ForgeError::validation(
                        schema_err(),
                        "review_convergence_head_missing",
                        "enabled review convergence requires a non-empty initial provider head",
                        Some(format!("pr={}; url={}", pr.number, pr.url)),
                    )
                })?,
        )
    } else {
        pr.head_sha.as_deref()
    };
    if pr.draft {
        return Err(ForgeError::validation(
            schema_err(),
            "draft_merge_refused",
            "PR is still a draft; mark ready before merging",
            None,
        ));
    }

    let named_checks = pr_hold::ensure_clear(runner, ctx, args.id, &pr.base, settings.hold_labels)?;

    // Rule 6 — default branch protection (unless explicitly overridden).
    let repo = fetch_repo_view(runner, ctx)?;
    if !args.allow_non_default_base && pr.base != repo.default_branch {
        return Err(ForgeError::validation(
            schema_err(),
            "default_branch_protected",
            format!(
                "PR base {base:?} differs from repo default {default:?}; pass --allow-non-default-base to override",
                base = pr.base,
                default = repo.default_branch,
            ),
            None,
        ));
    }

    // Rule 18 — GitHub merge policy: an active repository merge freeze blocks
    // the merge before any provider mutation, and a required merge queue
    // replaces the direct merge API and decides the merge method.
    let (initial_policy, _, method) =
        apply_merge_policy(runner, ctx, &repo, &pr, args, settings.method)?;

    let no_checks = NoChecksAllowance::resolve(args, ctx, workdir, &global.remote, &pr.base);

    // Rule 9 — method must be in the repo's allowed list.
    enforce_method_supported(method, &repo)?;

    // Rule 8 — TTL-zero required-check re-check. An empty gating set fails
    // closed here: absence of checks is not evidence the head passed any.
    if args.bypass_queue {
        rescue::verify(
            runner,
            ctx,
            &pr,
            &repo,
            initial_policy.as_ref(),
            &named_checks,
        )?;
    } else if named_checks.is_empty() {
        ensure_required_checks_green(
            runner,
            global,
            ctx,
            &args.id.to_string(),
            CheckPresence::from_allow_no_checks(no_checks.allowed),
        )?;
    } else {
        super::required_check_gate::ensure_named_checks_green(
            runner,
            ctx,
            args.id,
            super::pr_checks::github_gate::MergeChecks {
                names: &named_checks,
                sha: pr.head_sha.as_deref(),
                base: &pr.base,
            },
        )?;
    }

    // Durable review-loop gate. Existing ledgers are never bypassed by the
    // independent quiet-convergence flag. Enforced convergence additionally
    // requires an explicit genesis observation before merge.
    // The test-change comparison the gate admitted; the pre-merge recheck
    // reuses it once the PR subject is confirmed unchanged (#4568). `pr
    // deliver` seeds it with the comparison its delivery gate already
    // admitted, so the merge does not run the comparison a second time.
    let mut admitted = carried;
    if ctx.provider == Provider::GitHub && pr.head_sha.is_none() && !settings.review_policy.require
    {
        let repo = super::pr_comments::github_repo_slug_from_url(&pr.url)
            .ok_or_else(|| super::review_risk::invalid("repository missing in review admission"))?;
        let mut scoped = ctx.clone();
        scoped.repo = Some(repo.clone());
        if super::pr_review_handoff::no_review::is_active(runner, &scoped, &repo)? {
            return Err(super::review_risk::invalid(
                "tier admission needs an exact provider head",
            ));
        }
    }
    let mut review_loop = if ctx.provider == Provider::GitHub
        && (pr.head_sha.is_some() || settings.review_policy.require)
    {
        let head = pr.head_sha.as_deref().ok_or_else(|| {
            ForgeError::validation(
                schema_err(),
                "review_state_conflict",
                "a bounded GitHub merge requires a provider head for review-loop CAS",
                None,
            )
        })?;
        super::pr_merge_review::ensure_merge_ready(
            runner,
            ctx,
            &pr.url,
            args.id,
            head,
            settings.review_policy.require,
            args.review_convergence,
            &mut admitted,
        )?
    } else {
        None
    };

    // Rule 12 — optional native-review convergence. The first v1 mode is
    // absence-tolerant `observed`: configured bots do not become required, but
    // any current-head activity that already exists must settle for the quiet
    // window and native CHANGES_REQUESTED blocks mechanically.
    let mut review_snapshot = if settings.review_policy.require {
        Some(review_convergence::converge(
            runner,
            clock,
            ctx,
            args.id,
            &pr.url,
            convergence_head,
            settings.review_policy,
        )?)
    } else {
        None
    };

    // Rule 13 — unresolved review threads. Outdated threads (their anchored
    // diff hunk changed) are mechanically dispositioned `stale` and recorded
    // rather than blocking; only non-outdated unresolved threads block. One
    // thread read serves the gate, the recorded stale dispositions, and (when
    // convergence is enabled) the structured convergence snapshot.
    // Read threads only when the gate or the convergence snapshot consumes the
    // result. When the bypass is set and convergence is off, skip the read
    // entirely so a transient thread-read failure cannot block a merge the
    // caller explicitly bypassed the thread gate for (preserving the
    // pre-change escape-hatch contract).
    let mut stale_thread_dispositions = Vec::new();
    if review_snapshot.is_some() || !args.allow_unresolved_threads {
        let thread_payload = pr_review_threads::compute_for_pr(runner, ctx, &pr.url, args.id)?;
        if let Some(snapshot) = review_snapshot.as_mut() {
            snapshot.unresolved_threads = thread_payload.unresolved;
        }
        stale_thread_dispositions = pr_review_threads::stale_dispositions(&thread_payload);
        if !args.allow_unresolved_threads {
            pr_review_threads::ensure_payload_resolved(&thread_payload)?;
        }
    }

    // Rule 14 — unchecked task-list items in the description block the
    // merge. The description is the delivery contract: every `- [ ]` must be
    // checked off or rewritten as dispositioned before merge, unless
    // explicitly bypassed with a recorded reason.
    if !args.allow_unchecked_tasks {
        pr_tasks::ensure_tasklist_complete(&pr.body)?;
    }

    // Close the thread/task TOCTOU window with one final complete native-review
    // read. Provider-side branch protection remains the atomic enforcement
    // layer for activity racing this final read and the merge mutation.
    if let Some(previous) = review_snapshot.as_ref() {
        let final_snapshot = review_convergence::recheck_before_merge_with_thread_override(
            runner,
            ctx,
            args.id,
            &pr.url,
            convergence_head,
            settings.review_policy,
            previous,
            args.allow_unresolved_threads,
        )?;
        review_snapshot = Some(final_snapshot);
    }

    // Rule 18 recheck — a freeze started or a queue enabled while the gates
    // above ran must still decide this merge, so the policy is read once more
    // before the merge or enqueue mutation.
    let (policy, merge_freeze_override, method) =
        apply_merge_policy(runner, ctx, &repo, &pr, args, settings.method)?;
    enforce_method_supported(method, &repo)?;

    // Fresh, complete label read after the other gates, shared by direct merge
    // and queue enqueue. A new head never clears a provider hold.
    let fresh_checks = pr_hold::ensure_clear(runner, ctx, args.id, &pr.base, settings.hold_labels)?;
    if fresh_checks != named_checks {
        return Err(ForgeError::validation(
            schema_err(),
            "checks_snapshot_incomplete",
            "base check requirements changed during merge, retry with the current policy",
            None,
        ));
    }

    let target_repository = format!("{}/{}", repo.owner, repo.name);
    let github_auto_delete = ctx.provider == Provider::GitHub
        && pr
            .head_repository
            .as_deref()
            .is_none_or(|source| source.eq_ignore_ascii_case(&target_repository));
    let branch_cleanup = if settings.delete_branch || github_auto_delete {
        super::stacked_branch::check(
            runner,
            ctx,
            &target_repository,
            pr.head_repository.as_deref(),
            &pr.head,
            args.id,
            args.delete_branch_even_if_stacked,
        )?
    } else {
        None
    };
    let delete_branch = settings.delete_branch
        && branch_cleanup
            .as_ref()
            .is_none_or(|cleanup| cleanup.overridden);

    if args.bypass_queue {
        let fresh = fetch_pr_view(runner, ctx, args.id, true).map_err(|_| rescue::changed())?;
        if pr != fresh || initial_policy != policy || fetch_repo_view(runner, ctx)? != repo {
            return Err(rescue::changed());
        }
        rescue::verify(runner, ctx, &fresh, &repo, policy.as_ref(), &fresh_checks)?;
    }

    // Make the review-chain CAS the last provider read after policy, holds,
    // and stacked-branch inspection, shared by merge and queue enqueue.
    if let Some(previous) = review_loop.as_ref() {
        review_loop = Some(super::pr_merge_review::recheck_merge_ready(
            runner,
            ctx,
            &pr.url,
            args.id,
            pr.head_sha.as_deref().ok_or_else(|| {
                ForgeError::validation(
                    schema_err(),
                    "review_state_conflict",
                    "the provider head disappeared before review-loop recheck",
                    None,
                )
            })?,
            previous,
            &mut admitted,
        )?);
    } else if args.bypass_queue
        && super::pr_merge_review::ensure_merge_ready(
            runner,
            ctx,
            &pr.url,
            args.id,
            pr.head_sha.as_deref().ok_or_else(rescue::changed)?,
            settings.review_policy.require,
            args.review_convergence,
            &mut admitted,
        )?
        .is_some()
    {
        // A ledger may have appeared while the other gates ran.
        return Err(rescue::changed());
    }

    Ok(MergeAdmission {
        pr,
        repo,
        policy,
        method,
        merge_freeze_override,
        no_checks,
        review_loop,
        review_snapshot,
        stale_thread_dispositions,
        branch_cleanup,
        delete_branch,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_lockdown_chain<R: BackendRunner, C: Clock>(
    runner: &R,
    clock: &C,
    global: &GlobalFlags,
    ctx: &ProviderContext,
    args: &PrMergeArgs,
    workdir: &std::path::Path,
    settings: ResolvedMergeSettings<'_>,
    carried: Option<super::pr_review_handoff::test_integrity::Comparison>,
) -> Result<PrMergePayload, ForgeError> {
    super::pr_review_handoff::ensure_provider(ctx)?;
    if args.bypass_queue {
        return Err(ForgeError::validation(
            schema_err(),
            "rescue_direct_only",
            "only pr merge can request queue rescue",
            None,
        ));
    }
    if global.dry_run {
        return Err(ForgeError::software(
            schema_err(),
            "merge compute invoked with --dry-run; caller must use the preview path",
            None,
        ));
    }

    let MergeAdmission {
        pr,
        repo,
        policy,
        method,
        merge_freeze_override,
        no_checks,
        review_loop,
        review_snapshot,
        stale_thread_dispositions,
        branch_cleanup,
        delete_branch,
    } = admit(runner, clock, global, ctx, args, workdir, settings, carried)?;
    let queue = policy.as_ref().and_then(|policy| policy.queue.as_ref());

    // All gates clear — invoke the backend, or hand the verified head to the
    // required merge queue and wait for it to land. The call budget bounded
    // the gates; a refusal before this point still blocks the mutation, but
    // the mutation and the reads that report it are no longer counted, so a
    // sent merge is never reported as refused.
    runner.release_call_budget();
    let merge_sha = if let (Some(policy), Some(_)) = (policy.as_ref(), queue) {
        let head = pr
            .head_sha
            .as_deref()
            .filter(|head| !head.is_empty())
            .ok_or_else(|| {
                ForgeError::validation(
                    schema_err(),
                    "review_state_conflict",
                    "a merge-queue merge requires a provider head to enqueue",
                    None,
                )
            })?;
        // A retried merge may find the queue already merged or still holding the
        // PR; only a PR in neither state is enqueued.
        if !policy.in_queue && !policy.merged {
            let node_id = policy.pr_node_id.as_deref().ok_or_else(|| {
                ForgeError::unavailable(
                    schema_err(),
                    "merge_policy_unavailable",
                    "the merge policy read did not return the pull request id",
                    None,
                )
            })?;
            merge_policy::enqueue(runner, ctx, node_id, head)?;
        }
        let timeout = args.queue_timeout.map_or(
            merge_policy::DEFAULT_QUEUE_TIMEOUT,
            std::time::Duration::from_secs,
        );
        match merge_policy::wait_for_merge(
            runner,
            clock,
            ctx,
            &repo.owner,
            &repo.name,
            args.id,
            timeout,
        )? {
            Some(sha) => sha,
            None => fetch_merge_sha(runner, ctx, args.id)?,
        }
    } else {
        let merge_call = build_live_merge_call(ctx, args.id, &pr, method, delete_branch)?;
        invoke_merge_with_idempotency_check(
            runner,
            ctx,
            args.id,
            &merge_call,
            pr.head_sha.as_deref(),
        )?;
        // Post-merge re-fetch for merge_sha.
        fetch_merge_sha(runner, ctx, args.id)?
    };

    Ok(PrMergePayload {
        provider: ctx.provider.as_str(),
        number: pr.number,
        url: pr.url,
        merge_sha,
        method: method.as_str(),
        // The queue applies the repository's own head-branch deletion setting.
        deleted_branch: queue.is_none() && delete_branch,
        branch_cleanup,
        merge_queue: queue.is_some(),
        merge_freeze_override,
        base: pr.base,
        head: pr.head,
        unchecked_tasks_override_reason: if args.allow_unchecked_tasks {
            args.allow_unchecked_tasks_reason.clone()
        } else {
            None
        },
        unresolved_threads_override_reason: if args.allow_unresolved_threads {
            args.allow_unresolved_threads_reason.clone()
        } else {
            None
        },
        no_checks_override_reason: no_checks.reason,
        stale_thread_dispositions,
        review_convergence: review_snapshot,
        review_loop: review_loop
            .and_then(super::pr_merge_review::MergeReviewGate::into_observation),
    })
}

/// Rule 18: read the GitHub merge policy, refuse an active freeze the caller
/// does not hold, and resolve the merge method a required queue imposes.
/// Other providers have no policy and keep the configured method.
fn apply_merge_policy<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &RepoViewPayload,
    pr: &PrView,
    args: &PrMergeArgs,
    configured: MergeMethod,
) -> Result<
    (
        Option<merge_policy::MergePolicy>,
        Option<merge_policy::FreezeOverride>,
        MergeMethod,
    ),
    ForgeError,
> {
    if ctx.provider != Provider::GitHub {
        return Ok((None, None, configured));
    }
    let policy = merge_policy::read_for_merge(
        runner,
        ctx,
        &repo.owner,
        &repo.name,
        &pr.base,
        args.id,
        args.bypass_queue,
    )?;
    let freeze_override = merge_policy::enforce_freeze(
        &policy.freezes,
        &args.allow_merge_freeze,
        args.allow_merge_freeze_reason.as_deref(),
    )?;
    let method = match policy.queue.as_ref() {
        Some(queue) => merge_policy::resolve_queue_method(
            queue,
            args.method.map(|method| method.into_method()),
            configured,
        )?,
        None => configured,
    };
    if args.bypass_queue && policy.in_queue {
        return Err(ForgeError::validation(
            schema_err(),
            "rescue_pr_queued",
            "PR is already queued. Use forge-cli pr dequeue <id> --expected-head <sha> --reason <text> and verify removal before rescue.",
            None,
        ));
    }
    Ok((Some(policy), freeze_override, method))
}

/// Build the backend merge invocation.
pub fn build_merge_call(
    ctx: &ProviderContext,
    id: u64,
    method: MergeMethod,
    delete_branch: bool,
) -> BackendCall {
    let program = BackendProgram::for_provider(ctx.provider);
    let id_str = id.to_string();
    let mut argv: Vec<OsString> = match ctx.provider {
        Provider::GitHub | Provider::Local => {
            let mut v = vec![
                OsString::from("pr"),
                OsString::from("merge"),
                OsString::from(id_str),
                OsString::from(format!("--{}", method.as_str())),
            ];
            if delete_branch {
                v.push(OsString::from("--delete-branch"));
            }
            v
        }
        Provider::GitLab => {
            let mut v = vec![
                OsString::from("mr"),
                OsString::from("merge"),
                OsString::from(id_str),
            ];
            if matches!(method, MergeMethod::Squash) {
                v.push(OsString::from("--squash"));
            }
            // glab does not have a dedicated `--rebase` boolean on the merge
            // command in the pinned minor; rebase is achieved via repo-level
            // merge method setup. We still surface `merge_method_unsupported`
            // for unsupported choices at validation time (rule 9), so the
            // argv here only diverges between squash and the default merge.
            if delete_branch {
                v.push(OsString::from("--remove-source-branch"));
            }
            v
        }
    };
    ctx.push_repo_override(&mut argv);
    BackendCall::new(program, argv)
}

pub(crate) fn build_dry_run_merge_call(
    ctx: &ProviderContext,
    id: u64,
    method: MergeMethod,
    delete_branch: bool,
) -> BackendCall {
    if matches!(ctx.provider, Provider::GitLab)
        && let Some(project) = gitlab_api::project_path_from_ctx(ctx)
    {
        return build_gitlab_api_merge_call(&ctx.host, project, id, method, delete_branch, None);
    }
    build_merge_call(ctx, id, method, delete_branch)
}

fn build_live_merge_call(
    ctx: &ProviderContext,
    id: u64,
    pr: &PrView,
    method: MergeMethod,
    delete_branch: bool,
) -> Result<BackendCall, ForgeError> {
    if !matches!(ctx.provider, Provider::GitLab) {
        let mut call = build_merge_call(ctx, id, method, delete_branch);
        if let Some(sha) = pr.head_sha.as_deref().filter(|sha| !sha.is_empty()) {
            call.argv.push(OsString::from("--match-head-commit"));
            call.argv.push(OsString::from(sha));
        }
        return Ok(call);
    }
    let host = gitlab_api::host_from_url(&pr.url).unwrap_or_else(|| ctx.host.clone());
    let project = gitlab_api::project_path_from_mr_url(&pr.url)
        .or_else(|| gitlab_api::project_path_from_ctx(ctx).map(str::to_string))
        .ok_or_else(|| {
            ForgeError::software(
                schema_err(),
                "unable to derive GitLab project path for merge API",
                Some(format!("url={}", pr.url)),
            )
        })?;
    Ok(build_gitlab_api_merge_call(
        &host,
        &project,
        id,
        method,
        delete_branch,
        pr.head_sha.as_deref(),
    ))
}

fn build_gitlab_api_merge_call(
    host: &str,
    project: &str,
    id: u64,
    method: MergeMethod,
    delete_branch: bool,
    head_sha: Option<&str>,
) -> BackendCall {
    let encoded_project = gitlab_api::encode_project_path(project);
    let path = format!("projects/{encoded_project}/merge_requests/{id}/merge");
    let mut fields = vec![
        ("squash", matches!(method, MergeMethod::Squash).to_string()),
        ("should_remove_source_branch", delete_branch.to_string()),
    ];
    if let Some(sha) = head_sha.filter(|sha| !sha.is_empty()) {
        fields.push(("sha", sha.to_string()));
    }
    gitlab_api::api_call_with_method_fields(host, "PUT", path, &fields)
}

fn fetch_pr_view<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    id: u64,
    rescue: bool,
) -> Result<PrView, ForgeError> {
    let call = pr_view_call(ctx, id, rescue);
    let output = runner.run(&call)?;
    let payload = pr_view::parse_view_output(ctx, &output)?;
    if rescue {
        rescue::ensure_subject(ctx, id, &payload, &output.stdout)?;
    }
    let head_sha = payload.head_sha.clone();
    let body = extract_body(ctx, &output);
    Ok(PrView {
        number: payload.number,
        url: payload.url,
        draft: payload.draft,
        base: payload.base,
        head: payload.head,
        state: payload.state.to_string(),
        head_sha,
        head_repository: payload.head_repository,
        body,
    })
}

fn pr_view_call(ctx: &ProviderContext, id: u64, rescue: bool) -> BackendCall {
    let program = BackendProgram::for_provider(ctx.provider);
    let id_str = id.to_string();
    let mut argv: Vec<OsString> = match ctx.provider {
        Provider::GitHub | Provider::Local => vec![
            OsString::from("pr"),
            OsString::from("view"),
            OsString::from(id_str),
            OsString::from("--json"),
            // Diverges from `pr_view::GH_JSON_FIELDS` on purpose: the merge
            // chain needs `body` for the rule-14 task-list gate and fetches
            // `mergeCommit` separately post-merge via `merge_sha_call`.
            if rescue {
                format!("{},reviewDecision", pr_view::GH_JSON_FIELDS).into()
            } else {
                pr_view::GH_JSON_FIELDS.into()
            },
        ],
        Provider::GitLab => vec![
            OsString::from("mr"),
            OsString::from("view"),
            OsString::from(id_str),
            OsString::from("-F"),
            OsString::from("json"),
        ],
    };
    ctx.push_repo_override(&mut argv);
    BackendCall::new(program, argv)
}

fn fetch_repo_view<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
) -> Result<RepoViewPayload, ForgeError> {
    let call = repo_view::build_call_for_default_branch(ctx);
    let output = runner.run(&call)?;
    repo_view::parse_backend_output(ctx, &output)
}

/// Run the backend merge call, then verify the PR state if the backend
/// exits non-zero. `gh` sometimes returns exit 1 after the actual merge
/// API call succeeds — typically when a post-merge branch cleanup races
/// the repo's `delete_branch_on_merge` setting, or when `gh` treats a
/// non-fatal stderr warning as a failure. Treat the call as success only
/// when GitHub / GitLab actually reports the PR as merged; otherwise
/// propagate the original [`ForgeError::BackendError`] so a real merge
/// failure stays loud.
fn invoke_merge_with_idempotency_check<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    pr_id: u64,
    merge_call: &BackendCall,
    expected_head_sha: Option<&str>,
) -> Result<(), ForgeError> {
    match runner.run(merge_call) {
        Ok(_) => Ok(()),
        Err(err) => {
            if !matches!(err, ForgeError::BackendError { .. }) {
                // Software / validation / unavailable errors short-circuit
                // without consulting the live PR state.
                return Err(err);
            }
            match fetch_pr_view(runner, ctx, pr_id, false) {
                Ok(post)
                    if post.state.eq_ignore_ascii_case("merged")
                        && expected_head_sha
                            .is_none_or(|expected| post.head_sha.as_deref() == Some(expected)) =>
                {
                    Ok(())
                }
                Ok(post) if post.state.eq_ignore_ascii_case("merged") => {
                    Err(ForgeError::validation(
                        schema_err(),
                        "test_first_evidence_provider_head_mismatch",
                        "the provider merged a different head after the guarded merge failed",
                        Some(format!(
                            "expected_head={} provider_head={}",
                            expected_head_sha.unwrap_or("<missing>"),
                            post.head_sha.as_deref().unwrap_or("<missing>")
                        )),
                    ))
                }
                _ => Err(err),
            }
        }
    }
}

fn fetch_merge_sha<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    id: u64,
) -> Result<String, ForgeError> {
    let call = merge_sha_call(ctx, id);
    let output = runner.run(&call)?;
    extract_merge_sha(ctx, &output)
}

fn merge_sha_call(ctx: &ProviderContext, id: u64) -> BackendCall {
    let program = BackendProgram::for_provider(ctx.provider);
    let id_str = id.to_string();
    let mut argv: Vec<OsString> = match ctx.provider {
        Provider::GitHub | Provider::Local => vec![
            OsString::from("pr"),
            OsString::from("view"),
            OsString::from(id_str),
            OsString::from("--json"),
            OsString::from("mergeCommit"),
        ],
        Provider::GitLab => vec![
            OsString::from("mr"),
            OsString::from("view"),
            OsString::from(id_str),
            OsString::from("-F"),
            OsString::from("json"),
        ],
    };
    ctx.push_repo_override(&mut argv);
    BackendCall::new(program, argv)
}

fn extract_merge_sha(ctx: &ProviderContext, output: &BackendSuccess) -> Result<String, ForgeError> {
    let value: serde_json::Value = serde_json::from_str(output.stdout.trim()).map_err(|e| {
        ForgeError::software(
            schema_err(),
            "post-merge view returned invalid JSON",
            Some(e.to_string()),
        )
    })?;
    let sha = match ctx.provider {
        Provider::GitHub | Provider::Local => value
            .get("mergeCommit")
            .and_then(|v| v.get("oid"))
            .and_then(|v| v.as_str())
            .map(str::to_string),
        Provider::GitLab => value
            .get("merge_commit_sha")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .filter(|s| !s.is_empty()),
    };
    sha.ok_or_else(|| {
        ForgeError::software(
            schema_err(),
            "merge succeeded but merge_sha was missing from post-merge view",
            Some(format!("stdout={:?}", output.stdout)),
        )
    })
}

/// Pull the PR/MR description out of the raw view output for the rule-14
/// task-list gate: `body` on GitHub, `description` on GitLab. Providers
/// without a body model (local) yield the empty string, which passes the
/// gate trivially.
fn extract_body(ctx: &ProviderContext, output: &BackendSuccess) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(output.stdout.trim()) else {
        return String::new();
    };
    let key = match ctx.provider {
        Provider::GitHub | Provider::Local => "body",
        Provider::GitLab => "description",
    };
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn enforce_keep_branch_conflict(
    keep_branch: bool,
    repo_delete_branch: Option<bool>,
) -> Result<(), ForgeError> {
    // Conflict surfaces when the user asks to keep the source branch AND the
    // *repo* `.forge-cli.toml` explicitly opts into branch deletion. The
    // implicit default (`delete_branch=true` when nothing is set) and a
    // lower-precedence global default are both silently overridden by
    // `--keep-branch`; only an explicit same-repo collision is an error.
    if keep_branch && matches!(repo_delete_branch, Some(true)) {
        return Err(ForgeError::validation(
            schema_err(),
            "keep_branch_conflict",
            "--keep-branch conflicts with [merge].delete_branch = true in .forge-cli.toml",
            None,
        ));
    }
    Ok(())
}

fn enforce_method_supported(method: MergeMethod, repo: &RepoViewPayload) -> Result<(), ForgeError> {
    if repo.merge_methods_allowed.is_empty() {
        // repo view returned no info — pass through; the backend will fail
        // loudly if the method really is unsupported.
        return Ok(());
    }
    let wanted = method.as_str();
    if repo.merge_methods_allowed.contains(&wanted) {
        Ok(())
    } else {
        Err(ForgeError::validation(
            schema_err(),
            "merge_method_unsupported",
            format!(
                "merge method {wanted:?} is not enabled on the repo (allowed: {allowed:?})",
                allowed = repo.merge_methods_allowed,
            ),
            None,
        ))
    }
}

fn find_git_toplevel(start: &std::path::Path) -> Option<PathBuf> {
    let mut cursor = Some(start.to_path_buf());
    while let Some(dir) = cursor {
        if dir.join(".git").exists() {
            return Some(dir);
        }
        cursor = dir.parent().map(std::path::Path::to_path_buf);
    }
    None
}

fn schema_err() -> String {
    schema_version_for(BINARY, "error", 1)
}

fn render_text(payload: &PrMergePayload) {
    if let Some(cleanup) = &payload.branch_cleanup {
        println!("{}", cleanup.message);
    }
    println!(
        "merged #{number} via {method} → {sha}{deleted}\n  {url}",
        number = payload.number,
        method = payload.method,
        sha = payload.merge_sha,
        deleted = if payload.deleted_branch {
            " (branch deleted)"
        } else {
            ""
        },
        url = payload.url,
    );
}

/// Minimal post-pr.view projection used internally to wire base/draft into the
/// lock-down chain without re-deriving every field.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PrView {
    number: u64,
    url: String,
    draft: bool,
    base: String,
    head: String,
    state: String,
    head_sha: Option<String>,
    head_repository: Option<String>,
    /// PR/MR description used by the rule-14 task-list gate; empty when the
    /// provider has no body model.
    body: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::ProviderFlag;
    use crate::provider::DetectionSource;
    use pretty_assertions::assert_eq;

    struct ForbiddenRunner;

    impl BackendRunner for ForbiddenRunner {
        fn run(&self, _call: &BackendCall) -> Result<BackendSuccess, ForgeError> {
            panic!("dry-run reached the provider backend")
        }
    }

    fn ctx(provider: Provider) -> ProviderContext {
        ProviderContext {
            provider,
            host: "github.com".into(),
            source: DetectionSource::Flag,
            repo: None,
        }
    }

    fn repo_with(default: &str, methods: Vec<&'static str>) -> RepoViewPayload {
        RepoViewPayload {
            default_branch_head_sha: None,
            provider: "github",
            owner: "acme".into(),
            name: "widgets".into(),
            url: "https://github.com/acme/widgets".into(),
            default_branch: default.into(),
            merge_methods_allowed: methods,
        }
    }

    #[test]
    fn merge_compute_refuses_dry_run_before_provider_calls() {
        let repo = nils_test_support::git::init_repo_main_with_initial_commit();
        let global = GlobalFlags {
            format: None,
            remote: "origin".into(),
            provider: Some(ProviderFlag::Github),
            host: None,
            repo: Some("acme/widgets".into()),
            store_root: None,
            dry_run: true,
        };
        let args = PrMergeArgs {
            bypass_queue: false,
            reason_file: None,
            id: 7,
            expected_head_sha: None,
            expected_base: None,
            method: None,
            keep_branch: false,
            delete_branch_even_if_stacked: false,
            allow_non_default_base: false,
            allow_unresolved_threads: false,
            allow_unresolved_threads_reason: None,
            review_convergence: None,
            allow_unchecked_tasks: false,
            allow_unchecked_tasks_reason: None,
            allow_no_checks: false,
            allow_no_checks_reason: None,
            allow_merge_freeze: Vec::new(),
            allow_merge_freeze_reason: None,
            queue_timeout: None,
        };

        let err = compute(&ForbiddenRunner, &global, &args, repo.path())
            .expect_err("dry-run must fail closed at the live merge boundary");

        assert_eq!(err.kind(), "software_error");
        assert_eq!(
            err.to_string(),
            "merge compute invoked with --dry-run; caller must use the preview path"
        );
    }

    #[test]
    fn merge_call_gh_includes_method_flag_and_delete_branch() {
        let call = build_merge_call(&ctx(Provider::GitHub), 7, MergeMethod::Squash, true);
        let plan = call.plan_argv();
        assert_eq!(plan[1..3], ["pr".to_string(), "merge".to_string()]);
        assert!(plan.iter().any(|s| s == "--squash"));
        assert!(plan.iter().any(|s| s == "--delete-branch"));
    }

    #[test]
    fn merge_call_gh_drops_delete_branch_when_disabled() {
        let call = build_merge_call(&ctx(Provider::GitHub), 7, MergeMethod::Merge, false);
        let plan = call.plan_argv();
        assert!(plan.iter().any(|s| s == "--merge"));
        assert!(!plan.iter().any(|s| s == "--delete-branch"));
    }

    #[test]
    fn live_github_merge_uses_provider_head_as_compare_and_swap() {
        let pr = PrView {
            number: 7,
            url: "https://github.com/acme/widgets/pull/7".into(),
            draft: false,
            base: "main".into(),
            head: "feat/subject".into(),
            state: "open".into(),
            head_sha: Some("abc123".into()),
            head_repository: None,
            body: String::new(),
        };
        let call =
            build_live_merge_call(&ctx(Provider::GitHub), 7, &pr, MergeMethod::Squash, false)
                .expect("merge call");
        let plan = call.plan_argv();
        let index = plan
            .iter()
            .position(|item| item == "--match-head-commit")
            .expect("CAS flag");
        assert_eq!(plan[index + 1], "abc123");
    }

    #[test]
    fn merge_call_glab_includes_squash_and_remove_branch() {
        let call = build_merge_call(&ctx(Provider::GitLab), 9, MergeMethod::Squash, true);
        let plan = call.plan_argv();
        assert_eq!(plan[1..3], ["mr".to_string(), "merge".to_string()]);
        assert!(plan.iter().any(|s| s == "--squash"));
        assert!(plan.iter().any(|s| s == "--remove-source-branch"));
    }

    #[test]
    fn gitlab_api_merge_call_uses_put_endpoint_and_head_sha() {
        let call = build_gitlab_api_merge_call(
            "gitlab.example.com",
            "group/sub/project",
            9,
            MergeMethod::Squash,
            true,
            Some("abc123"),
        );
        let plan = call.plan_argv();
        assert!(plan.iter().any(|s| s == "--method"));
        assert!(plan.iter().any(|s| s == "PUT"));
        assert!(
            plan.iter()
                .any(|s| s == "projects/group%2Fsub%2Fproject/merge_requests/9/merge")
        );
        assert!(plan.iter().any(|s| s == "squash=true"));
        assert!(plan.iter().any(|s| s == "should_remove_source_branch=true"));
        assert!(plan.iter().any(|s| s == "sha=abc123"));
    }

    #[test]
    fn merge_call_glab_merge_method_omits_squash_flag() {
        let call = build_merge_call(&ctx(Provider::GitLab), 9, MergeMethod::Merge, false);
        let plan = call.plan_argv();
        assert!(!plan.iter().any(|s| s == "--squash"));
        assert!(!plan.iter().any(|s| s == "--remove-source-branch"));
    }

    #[test]
    fn keep_branch_conflict_fires_only_on_explicit_config_collision() {
        // Implicit default (None) — no conflict.
        assert!(enforce_keep_branch_conflict(true, None).is_ok());
        // Explicit repo delete_branch = false — no conflict.
        assert!(enforce_keep_branch_conflict(true, Some(false)).is_ok());
        // Explicit repo delete_branch = true — conflict.
        let err = enforce_keep_branch_conflict(true, Some(true)).expect_err("must fail");
        assert_eq!(err.kind(), "keep_branch_conflict");
        assert_eq!(err.exit_code(), 65);
        // Without --keep-branch, no collision regardless of config.
        assert!(enforce_keep_branch_conflict(false, Some(true)).is_ok());
    }

    #[test]
    fn keep_branch_ignores_global_layer_delete_branch() {
        // Regression for the layered-config edge case: a *global*
        // `[merge] delete_branch = true` with no repo override must not collide
        // with an explicit `--keep-branch` (explicit flag > repo > global).
        let global = ForgeConfig {
            merge_delete_branch: Some(true),
            ..ForgeConfig::default()
        };
        let repo = ForgeConfig::default();
        let merged = global.overlaid_by(repo.clone());

        // The merged view carries the global default (so passing it to the
        // conflict check — the old bug — would wrongly error)...
        assert_eq!(merged.merge_delete_branch, Some(true));
        // ...but the conflict check sees only the repo layer, so no conflict.
        assert!(enforce_keep_branch_conflict(true, repo.merge_delete_branch).is_ok());
        // The merged default still drives the actual deletion when --keep-branch
        // is absent.
        assert!(merged.resolve_delete_branch(None));
    }

    #[test]
    fn method_supported_passes_through_when_repo_methods_unknown() {
        let repo = repo_with("main", vec![]);
        assert!(enforce_method_supported(MergeMethod::Rebase, &repo).is_ok());
    }

    #[test]
    fn method_supported_accepts_listed_method() {
        let repo = repo_with("main", vec!["squash", "merge"]);
        assert!(enforce_method_supported(MergeMethod::Squash, &repo).is_ok());
    }

    #[test]
    fn method_supported_rejects_unlisted_method_with_data_65() {
        let repo = repo_with("main", vec!["merge"]);
        let err = enforce_method_supported(MergeMethod::Rebase, &repo).expect_err("must fail");
        assert_eq!(err.kind(), "merge_method_unsupported");
        assert_eq!(err.exit_code(), 65);
    }

    #[test]
    fn extract_merge_sha_github_pulls_oid() {
        let output = BackendSuccess {
            stdout: r#"{"mergeCommit":{"oid":"abc123"}}"#.into(),
            stderr: String::new(),
        };
        assert_eq!(
            extract_merge_sha(&ctx(Provider::GitHub), &output).unwrap(),
            "abc123"
        );
    }

    #[test]
    fn extract_merge_sha_gitlab_pulls_merge_commit_sha() {
        let output = BackendSuccess {
            stdout: r#"{"merge_commit_sha":"def456"}"#.into(),
            stderr: String::new(),
        };
        assert_eq!(
            extract_merge_sha(&ctx(Provider::GitLab), &output).unwrap(),
            "def456"
        );
    }

    #[test]
    fn extract_merge_sha_errors_software_when_missing() {
        let output = BackendSuccess {
            stdout: r#"{}"#.into(),
            stderr: String::new(),
        };
        let err = extract_merge_sha(&ctx(Provider::GitHub), &output).expect_err("must fail");
        assert_eq!(err.kind(), "software_error");
    }

    #[test]
    fn extract_body_github_reads_body_field() {
        let output = BackendSuccess {
            stdout: r#"{"number":7,"body":"- [ ] item"}"#.into(),
            stderr: String::new(),
        };
        assert_eq!(extract_body(&ctx(Provider::GitHub), &output), "- [ ] item");
    }

    #[test]
    fn extract_body_gitlab_reads_description_field() {
        let output = BackendSuccess {
            stdout: r#"{"iid":9,"description":"- [x] item"}"#.into(),
            stderr: String::new(),
        };
        assert_eq!(extract_body(&ctx(Provider::GitLab), &output), "- [x] item");
    }

    #[test]
    fn extract_body_defaults_empty_on_missing_or_invalid() {
        let missing = BackendSuccess {
            stdout: r#"{"number":7}"#.into(),
            stderr: String::new(),
        };
        assert_eq!(extract_body(&ctx(Provider::GitHub), &missing), "");
        let invalid = BackendSuccess {
            stdout: "not json".into(),
            stderr: String::new(),
        };
        assert_eq!(extract_body(&ctx(Provider::GitHub), &invalid), "");
    }

    #[test]
    fn extract_merge_sha_errors_on_empty_gitlab_sha() {
        let output = BackendSuccess {
            stdout: r#"{"merge_commit_sha":""}"#.into(),
            stderr: String::new(),
        };
        let err = extract_merge_sha(&ctx(Provider::GitLab), &output).expect_err("must fail");
        assert_eq!(err.kind(), "software_error");
    }
}

//! `repo archive` / `repo unarchive` / `repo delete` atoms.
//!
//! Spec parity rows for `repo.archive`, `repo.unarchive`, `repo.delete`; ops
//! YAML `operations.repo.archive` / `.unarchive` / `.delete`. Schema literals:
//! `cli.forge-cli.repo.archive.v1`, `cli.forge-cli.repo.unarchive.v1`,
//! `cli.forge-cli.repo.delete.v1`.
//!
//! GitHub: `PATCH /repos/{owner}/{repo}` with `archived=true|false` toggles
//! the archive flag; `DELETE /repos/{owner}/{repo}` removes the repository
//! (admin access; OAuth apps and classic tokens need the `delete_repo`
//! scope). GitLab: `POST /projects/:id/archive` and `/unarchive` are
//! idempotent; `DELETE /projects/:id` marks the project for deletion and the
//! provider removes it at the end of its retention period (GitLab.com: 30
//! days; self-managed: instance setting).
//!
//! Deletion safeguards (never interactive): `repo delete` requires
//! `--confirm <exact owner/repo or group/path>` equal to the resolved target,
//! refuses a non-archived repository unless `--allow-unarchived` is given,
//! and its `--dry-run` reports the open issue / merge request counts that the
//! deletion will discard. Every write reads the repository back and reports
//! the observed state (archive flag, 404, or scheduled-deletion date).

use std::ffi::OsString;

use nils_common::cli_contract::{OutputFormat, schema_version_for};
use serde::Serialize;

use crate::backend::{BackendCall, BackendProgram, BackendRunner, BackendSuccess, DryRunPayload};
use crate::cli::{BINARY, GlobalFlags, RepoCommand};
use crate::envelope::emit_success;
use crate::error::ForgeError;
use crate::ops::gitlab_api;
use crate::provider::{Provider, ProviderContext, detect, git_remote_url};
use crate::rate_limit::default_runner;

/// Which lifecycle mutation the invocation asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Archive,
    Unarchive,
    Delete,
}

impl Action {
    fn as_str(self) -> &'static str {
        match self {
            Action::Archive => "archive",
            Action::Unarchive => "unarchive",
            Action::Delete => "delete",
        }
    }

    fn schema(self) -> &'static str {
        match self {
            Action::Archive => "repo.archive",
            Action::Unarchive => "repo.unarchive",
            Action::Delete => "repo.delete",
        }
    }

    /// `error.code` discriminator for a provider permission refusal on the mutation.
    fn forbidden_code(self) -> &'static str {
        match self {
            Action::Archive => "repo_archive_forbidden",
            Action::Unarchive => "repo_unarchive_forbidden",
            Action::Delete => "repo_delete_forbidden",
        }
    }
}

/// Normalized payload emitted by the envelope's `data` field.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RepoLifecyclePayload {
    pub provider: &'static str,
    pub host: String,
    pub repo: String,
    pub action: &'static str,
    /// Archive flag observed before the mutation; `null` for a delete whose
    /// read-back found the repository gone.
    pub archived_before: Option<bool>,
    /// Archive flag observed on read-back; `null` when the repository is gone.
    pub archived_after: Option<bool>,
    /// `false` when the request was a noop (state already matched).
    pub changed: bool,
    /// Delete only: `true` when read-back confirmed the repository is gone.
    pub deleted: Option<bool>,
    /// Delete only: `true` when the provider scheduled a delayed deletion.
    pub deletion_scheduled: Option<bool>,
    /// Delete only: provider-reported scheduled deletion date (GitLab).
    pub marked_for_deletion_on: Option<String>,
}

#[derive(Debug, Serialize)]
struct RepoLifecycleDryRun {
    #[serde(flatten)]
    metadata: DryRunPayload,
    action: &'static str,
    repo: String,
    /// Archive flag from the dry-run state read (delete only; `null` when the
    /// read failed or the provider did not report it).
    #[serde(skip_serializing_if = "Option::is_none")]
    archived_before: Option<bool>,
    /// What the deletion will discard (delete dry-run only).
    #[serde(skip_serializing_if = "Option::is_none")]
    will_lose: Option<WillLose>,
    warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
struct WillLose {
    open_issues_count: Option<u64>,
    open_merge_requests_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    counts_note: Option<String>,
}

/// Observed repository lifecycle state from a provider read.
#[derive(Debug, Clone)]
struct RepoState {
    archived: bool,
    /// GitHub `open_issues_count` (includes open pull requests).
    open_issues_count: Option<u64>,
    /// GitLab `marked_for_deletion_on` when a delayed deletion is scheduled.
    marked_for_deletion_on: Option<String>,
}

/// CLI entry point.
pub fn dispatch(
    global: &GlobalFlags,
    command: &RepoCommand,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    match command {
        RepoCommand::Archive(args) => run(
            global,
            args.target.as_deref(),
            Action::Archive,
            None,
            false,
            format,
        ),
        RepoCommand::Unarchive(args) => run(
            global,
            args.target.as_deref(),
            Action::Unarchive,
            None,
            false,
            format,
        ),
        RepoCommand::Delete(args) => run(
            global,
            args.target.as_deref(),
            Action::Delete,
            args.confirm.as_deref(),
            args.allow_unarchived,
            format,
        ),
        _ => Err(ForgeError::provider_unsupported(
            schema_version_for(BINARY, "error", 1),
            "not a repository lifecycle command",
            None,
        )),
    }
}

fn run(
    global: &GlobalFlags,
    positional_repo: Option<&str>,
    action: Action,
    confirm: Option<&str>,
    allow_unarchived: bool,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    // The positional target and `--repo` must agree: silently preferring one
    // over the other would act on a repository the operator did not name.
    if let (Some(positional), Some(flag)) = (positional_repo, global.repo.as_deref())
        && positional != flag
    {
        return Err(ForgeError::validation(
            schema_version_for(BINARY, action.schema(), 1),
            "repo_target_conflict",
            "the positional repository and --repo disagree; pass exactly one target",
            Some(format!("positional={positional}; --repo={flag}")),
        ));
    }
    let ctx = detect(
        global.provider_hint(),
        &global.remote,
        positional_repo.or(global.repo.as_deref()),
        git_remote_url,
    )?;
    if ctx.provider == Provider::Local {
        return Err(ForgeError::provider_unsupported(
            schema_version_for(BINARY, action.schema(), 1),
            "repository lifecycle operations require GitHub or GitLab",
            None,
        ));
    }
    let repo = ctx
        .repo
        .as_deref()
        .filter(|repo| !repo.trim().is_empty())
        .ok_or_else(|| {
            invalid(
                action,
                "repository_required",
                "a resolved repository is required (pass <repo> or --repo)",
            )
        })?
        .to_string();

    // Delete safeguards run before any backend call: the confirmation guard
    // is a pure string comparison and deletion is never prompted.
    if action == Action::Delete {
        match confirm {
            None => {
                return Err(invalid(
                    action,
                    "repo_delete_confirm_required",
                    "repo delete requires --confirm <exact owner/repo or group/path>; deletion is never prompted interactively",
                ));
            }
            Some(value) if value != repo => {
                return Err(ForgeError::validation(
                    schema_version_for(BINARY, action.schema(), 1),
                    "repo_delete_confirm_mismatch",
                    "--confirm must equal the resolved repository exactly",
                    Some(format!("expected={repo}; actual={value}")),
                ));
            }
            Some(_) => {}
        }
    }

    let runner = default_runner();
    let state_call = state_call(&ctx, &repo);
    let mutation_call = mutation_call(&ctx, &repo, action);

    if global.dry_run {
        return dry_run(
            &runner,
            &ctx,
            action,
            &repo,
            &state_call,
            &mutation_call,
            format,
        );
    }

    let state = match read_state(&runner, &state_call)? {
        Some(state) => state,
        None => {
            return Err(invalid(
                action,
                "repo_not_found",
                "the resolved repository does not exist or is not accessible",
            ));
        }
    };

    // Already-archived archive / not-archived unarchive requests are noops.
    let desired = action == Action::Archive;
    if action != Action::Delete && state.archived == desired {
        return emit(
            action,
            &repo,
            &RepoLifecyclePayload {
                provider: ctx.provider.as_str(),
                host: ctx.host.clone(),
                repo: repo.clone(),
                action: action.as_str(),
                archived_before: Some(state.archived),
                archived_after: Some(state.archived),
                changed: false,
                deleted: None,
                deletion_scheduled: None,
                marked_for_deletion_on: None,
            },
            format,
        );
    }
    if action == Action::Delete && !state.archived && !allow_unarchived {
        return Err(invalid(
            action,
            "repo_not_archived",
            "the repository is not archived; refusing to delete it without --allow-unarchived",
        ));
    }

    runner
        .run(&mutation_call)
        .map_err(|error| map_mutation_error(error, action, ctx.provider))?;

    // Read back and report the observed state.
    match action {
        Action::Delete => delete_read_back(&runner, &ctx, action, &repo, &state_call, format),
        _ => archive_read_back(&runner, &ctx, action, &repo, &state_call, desired, format),
    }
}

fn dry_run<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    action: Action,
    repo: &str,
    state_call: &BackendCall,
    mutation_call: &BackendCall,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let mut plan: Vec<String> = Vec::new();
    let mut archived_before = None;
    let mut will_lose = None;
    let mut warnings = vec![match action {
        Action::Delete => {
            "no backend is invoked for the mutation in dry-run; the live delete requires --confirm"
                .to_string()
        }
        Action::Archive | Action::Unarchive => {
            "no backend is invoked for the mutation in dry-run".to_string()
        }
    }];

    if action == Action::Delete {
        plan.extend(state_call.plan_argv());
        // Reads are allowed in dry-run: report what the deletion discards.
        match read_state(runner, state_call)? {
            Some(state) => {
                archived_before = Some(state.archived);
                if !state.archived {
                    warnings.push(
                        "the repository is not archived; the live delete requires --allow-unarchived"
                            .to_string(),
                    );
                }
                let mut counts = WillLose {
                    open_issues_count: None,
                    open_merge_requests_count: None,
                    counts_note: None,
                };
                match ctx.provider {
                    Provider::GitHub => {
                        counts.open_issues_count = state.open_issues_count;
                        counts.counts_note = Some(
                            "GitHub open_issues_count includes open pull requests".to_string(),
                        );
                    }
                    Provider::GitLab => {
                        let issues = counts_call(
                            ctx,
                            &format!(
                                "projects/{}/issues?state=opened&per_page=100",
                                encoded(repo)
                            ),
                        );
                        let merge_requests = counts_call(
                            ctx,
                            &format!(
                                "projects/{}/merge_requests?state=opened&per_page=100",
                                encoded(repo)
                            ),
                        );
                        plan.extend(issues.plan_argv());
                        plan.extend(merge_requests.plan_argv());
                        let (open_issues, open_mrs, note) =
                            gitlab_counts(runner, &issues, &merge_requests);
                        counts.open_issues_count = open_issues;
                        counts.open_merge_requests_count = open_mrs;
                        counts.counts_note = Some(note);
                    }
                    Provider::Local => unreachable!("local provider rejected above"),
                }
                will_lose = Some(counts);
            }
            None => {
                warnings.push(
                    "the repository does not exist or is not accessible; the live delete will fail"
                        .to_string(),
                );
            }
        }
    } else {
        plan.extend(state_call.plan_argv());
    }
    plan.extend(mutation_call.plan_argv());

    let payload = RepoLifecycleDryRun {
        metadata: DryRunPayload {
            provider: ctx.provider.as_str(),
            plan,
            review_convergence: None,
        },
        action: action.as_str(),
        repo: repo.to_string(),
        archived_before,
        will_lose,
        warnings,
    };
    Ok(emit_success(
        schema_version_for(BINARY, action.schema(), 1),
        payload,
        format,
        |payload| {
            println!("would run: {}", payload.metadata.plan.join(" "));
            for warning in &payload.warnings {
                println!("warning: {warning}");
            }
            if let Some(lost) = &payload.will_lose {
                println!(
                    "will lose: open_issues={}, open_merge_requests={}{}",
                    optional_u64(lost.open_issues_count),
                    optional_u64(lost.open_merge_requests_count),
                    lost.counts_note
                        .as_ref()
                        .map(|note| format!(" ({note})"))
                        .unwrap_or_default(),
                );
            }
        },
    ))
}

/// GitLab does not expose open issue / MR counts on the project object; the
/// two bounded list calls are best-effort and reported as unavailable when
/// they fail or hit the page cap.
fn gitlab_counts<R: BackendRunner>(
    runner: &R,
    issues_call: &BackendCall,
    merge_requests_call: &BackendCall,
) -> (Option<u64>, Option<u64>, String) {
    let mut note = String::new();
    let open_issues = count_list(runner, issues_call).or_else(|| {
        note = "counts unavailable: issue list call failed".to_string();
        None
    });
    let open_mrs = count_list(runner, merge_requests_call).or_else(|| {
        if note.is_empty() {
            note = "counts unavailable: merge request list call failed".to_string();
        }
        None
    });
    if note.is_empty() && (open_issues == Some(100) || open_mrs == Some(100)) {
        note = "counts capped at the 100-item page".to_string();
    }
    (open_issues, open_mrs, note)
}

fn count_list<R: BackendRunner>(runner: &R, call: &BackendCall) -> Option<u64> {
    let output = runner.run(call).ok()?;
    let value: serde_json::Value = serde_json::from_str(output.stdout.trim()).ok()?;
    value.as_array().map(|items| items.len() as u64)
}

fn archive_read_back<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    action: Action,
    repo: &str,
    state_call: &BackendCall,
    desired: bool,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    match read_state(runner, state_call) {
        Ok(Some(state)) if state.archived == desired => emit(
            action,
            repo,
            &RepoLifecyclePayload {
                provider: ctx.provider.as_str(),
                host: ctx.host.clone(),
                repo: repo.to_string(),
                action: action.as_str(),
                archived_before: Some(!desired),
                archived_after: Some(state.archived),
                changed: true,
                deleted: None,
                deletion_scheduled: None,
                marked_for_deletion_on: None,
            },
            format,
        ),
        Ok(Some(_)) => Err(invalid(
            action,
            "repo_lifecycle_state_mismatch",
            "the read-back archive flag does not match the requested state",
        )),
        Ok(None) => Err(invalid(
            action,
            "repo_not_found",
            "the repository disappeared during the lifecycle operation",
        )),
        // The mutation was accepted by the provider; only the verification
        // read failed, so the outcome must not read as "nothing happened".
        Err(error) => Err(ForgeError::runtime_failure(
            schema_version_for(BINARY, action.schema(), 1),
            "repo_readback_unverified",
            "the mutation succeeded but its read-back failed; verify the archived state before retrying",
            Some(format!("{}: {}", error.kind(), error.message())),
        )),
    }
}

fn delete_read_back<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    action: Action,
    repo: &str,
    state_call: &BackendCall,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    match read_state(runner, state_call) {
        // GitHub deletes immediately (404 on read-back); GitLab marks for
        // deletion and reports `marked_for_deletion_on`.
        Ok(None) => emit(
            action,
            repo,
            &RepoLifecyclePayload {
                provider: ctx.provider.as_str(),
                host: ctx.host.clone(),
                repo: repo.to_string(),
                action: action.as_str(),
                archived_before: None,
                archived_after: None,
                changed: true,
                deleted: Some(true),
                deletion_scheduled: Some(false),
                marked_for_deletion_on: None,
            },
            format,
        ),
        Ok(Some(state)) if state.marked_for_deletion_on.is_some() => emit(
            action,
            repo,
            &RepoLifecyclePayload {
                provider: ctx.provider.as_str(),
                host: ctx.host.clone(),
                repo: repo.to_string(),
                action: action.as_str(),
                archived_before: Some(state.archived),
                archived_after: Some(state.archived),
                changed: true,
                deleted: Some(false),
                deletion_scheduled: Some(true),
                marked_for_deletion_on: state.marked_for_deletion_on,
            },
            format,
        ),
        Ok(Some(_)) => Err(invalid(
            action,
            "repo_delete_readback_mismatch",
            "the delete request succeeded but the repository still exists and no deletion is scheduled",
        )),
        // The delete was accepted by the provider; only the verification read
        // failed, so the outcome must not read as "nothing happened".
        Err(error) => Err(ForgeError::runtime_failure(
            schema_version_for(BINARY, action.schema(), 1),
            "repo_delete_readback_unverified",
            "the delete succeeded but its read-back failed; the repository may be gone — verify before retrying",
            Some(format!("{}: {}", error.kind(), error.message())),
        )),
    }
}

fn emit(
    action: Action,
    repo: &str,
    payload: &RepoLifecyclePayload,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let repo = repo.to_string();
    Ok(emit_success(
        schema_version_for(BINARY, action.schema(), 1),
        payload,
        format,
        move |payload| render_text(payload, &repo),
    ))
}

fn render_text(payload: &RepoLifecyclePayload, repo: &str) {
    match payload.action {
        "delete" => {
            if payload.deleted == Some(true) {
                println!("{repo}: deleted (read-back: gone)");
            } else if let Some(date) = &payload.marked_for_deletion_on {
                println!(
                    "{repo}: marked for deletion on {date} (provider retention applies; not immediate)"
                );
            } else {
                println!("{repo}: delete completed");
            }
        }
        "archive" => {
            if payload.changed {
                println!("{repo}: archived (read-back: archived=true)");
            } else {
                println!("{repo}: already archived (no change)");
            }
        }
        _ => {
            if payload.changed {
                println!("{repo}: unarchived (read-back: archived=false)");
            } else {
                println!("{repo}: not archived (no change)");
            }
        }
    }
}

fn state_call(ctx: &ProviderContext, repo: &str) -> BackendCall {
    match ctx.provider {
        Provider::GitHub => {
            let mut argv = vec![OsString::from("api")];
            ctx.push_github_api_hostname(&mut argv);
            argv.push(OsString::from(format!("repos/{repo}")));
            BackendCall::new(BackendProgram::Gh, argv).with_host(ctx.provider, &ctx.host)
        }
        Provider::GitLab => gitlab_api::api_call(&ctx.host, format!("projects/{}", encoded(repo))),
        Provider::Local => unreachable!("local provider rejected above"),
    }
}

fn mutation_call(ctx: &ProviderContext, repo: &str, action: Action) -> BackendCall {
    match (ctx.provider, action) {
        (Provider::GitHub, Action::Delete) => {
            let mut argv = vec![OsString::from("api")];
            ctx.push_github_api_hostname(&mut argv);
            argv.push(OsString::from("-X"));
            argv.push(OsString::from("DELETE"));
            argv.push(OsString::from(format!("repos/{repo}")));
            BackendCall::new(BackendProgram::Gh, argv).with_host(ctx.provider, &ctx.host)
        }
        (Provider::GitHub, other) => {
            let flag = if other == Action::Archive {
                "true"
            } else {
                "false"
            };
            let mut argv = vec![OsString::from("api")];
            ctx.push_github_api_hostname(&mut argv);
            argv.push(OsString::from("-X"));
            argv.push(OsString::from("PATCH"));
            argv.push(OsString::from(format!("repos/{repo}")));
            // `-F` sends the archive flag as a JSON boolean; `-f` would send
            // it as a string (the repo-wide boolean convention is `-F`).
            argv.push(OsString::from("-F"));
            argv.push(OsString::from(format!("archived={flag}")));
            BackendCall::new(BackendProgram::Gh, argv).with_host(ctx.provider, &ctx.host)
        }
        (Provider::GitLab, Action::Delete) => gitlab_api::api_call_with_method_fields(
            &ctx.host,
            "DELETE",
            format!("projects/{}", encoded(repo)),
            &[],
        ),
        (Provider::GitLab, other) => {
            let endpoint = if other == Action::Archive {
                "archive"
            } else {
                "unarchive"
            };
            gitlab_api::api_call_with_method_fields(
                &ctx.host,
                "POST",
                format!("projects/{}/{}", encoded(repo), endpoint),
                &[],
            )
        }
        (Provider::Local, _) => unreachable!("local provider rejected above"),
    }
}

fn counts_call(ctx: &ProviderContext, path: &str) -> BackendCall {
    gitlab_api::api_call(&ctx.host, path.to_string())
}

/// Read the repository lifecycle state. `Ok(None)` means the provider
/// answered 404 (repository gone or inaccessible).
fn read_state<R: BackendRunner>(
    runner: &R,
    call: &BackendCall,
) -> Result<Option<RepoState>, ForgeError> {
    let output = match runner.run(call) {
        Ok(output) => output,
        Err(error) => {
            if is_not_found(&error) {
                return Ok(None);
            }
            return Err(error);
        }
    };
    Ok(Some(parse_state(&output)?))
}

fn parse_state(output: &BackendSuccess) -> Result<RepoState, ForgeError> {
    let value: serde_json::Value = serde_json::from_str(output.stdout.trim()).map_err(|error| {
        ForgeError::software(
            schema_version_for(BINARY, "error", 1),
            "repository lifecycle read-back is not valid JSON",
            Some(error.to_string()),
        )
    })?;
    let archived = value
        .get("archived")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| missing_field("archived"))?;
    let open_issues_count = value
        .get("open_issues_count")
        .and_then(serde_json::Value::as_u64);
    let marked_for_deletion_on = value
        .get("marked_for_deletion_on")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    Ok(RepoState {
        archived,
        open_issues_count,
        marked_for_deletion_on,
    })
}

/// Map a backend failure on a mutation call onto the op's stable error codes.
fn map_mutation_error(error: ForgeError, action: Action, provider: Provider) -> ForgeError {
    if error.kind() != "backend_error" {
        return error;
    }
    let detail = error.detail().unwrap_or_default();
    if is_not_found_detail(detail) {
        // Only reached after read_state succeeded. Delete verification has
        // its own 404 handling after an accepted mutation.
        if provider == Provider::GitHub {
            return invalid(
                action,
                action.forbidden_code(),
                "the repository was readable but GitHub refused the write; check repository admin rights",
            );
        }
        return invalid(
            action,
            "repo_not_found",
            "the repository does not exist or is not accessible",
        );
    }
    if detail.contains("HTTP 403")
        || detail.contains("HTTP 401")
        || detail.contains("403 Forbidden")
    {
        return ForgeError::validation(
            schema_version_for(BINARY, action.schema(), 1),
            action.forbidden_code(),
            "the provider denied the request; check repository admin rights and token scopes",
            Some(detail.to_string()),
        );
    }
    // The request was sent and the provider did not refuse it up front (404
    // and 401/403 are mapped above): a 5xx, network failure, or timeout leaves
    // the outcome unknown — the mutation may have been applied.
    ForgeError::runtime_failure(
        schema_version_for(BINARY, action.schema(), 1),
        "repo_mutation_outcome_unknown",
        "the mutation request failed; the change may have been applied — verify the repository state before retrying",
        Some(detail.to_string()),
    )
}

fn is_not_found(error: &ForgeError) -> bool {
    error.kind() == "backend_error" && is_not_found_detail(error.detail().unwrap_or_default())
}

fn is_not_found_detail(detail: &str) -> bool {
    detail.contains("HTTP 404") || detail.contains("404 Not Found") || detail.contains("\"404 ")
}

fn invalid(action: Action, code: &'static str, message: &str) -> ForgeError {
    ForgeError::validation(
        schema_version_for(BINARY, action.schema(), 1),
        code,
        message,
        None,
    )
}

fn missing_field(field: &str) -> ForgeError {
    ForgeError::software(
        schema_version_for(BINARY, "error", 1),
        format!("repository lifecycle JSON missing required field: {field}"),
        None,
    )
}

fn encoded(repo: &str) -> String {
    gitlab_api::encode_project_path(repo)
}

fn optional_u64(value: Option<u64>) -> String {
    value
        .map(|v| v.to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

use crate::commit_shared::{
    ensure_remote_head_cached, git_output, git_status_success, git_stdout_trimmed_optional,
};
use anyhow::Context;
use nils_common::cli_contract::{Envelope, EnvelopeError, OutputFormat, exit, schema_version_for};
use nils_common::git::PrKind;
use nils_common::shell::quote_posix_single;
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

mod build_dir;
mod cargo_layout;
pub mod dirty_checkout_adoption;
mod existing;
mod removal;
mod running_executable;

const BINARY: &str = "git-cli";

pub fn dispatch(cmd: &str, args: &[String]) -> Option<i32> {
    match cmd {
        "add" => Some(run_add(args)),
        "adopt-dirty" => Some(dirty_checkout_adoption::run_adopt_dirty(args)),
        "dirty-snapshot" => Some(dirty_checkout_adoption::run_dirty_snapshot(args)),
        "list" => Some(run_list(args)),
        "remove" => Some(run_remove(args)),
        "restore" => Some(run_restore(args)),
        "backup" => Some(run_backup(args)),
        "revoke-dirty" => Some(dirty_checkout_adoption::run_revoke_dirty(args)),
        "prune" => Some(run_prune(args)),
        "go" => Some(run_go(args)),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct LinkedWorktree {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub bare: bool,
    pub detached: bool,
    pub prunable: Option<String>,
}

#[derive(Debug)]
struct WorktreeLayout {
    agent_home: PathBuf,
    worktree_root: PathBuf,
    repo_root: PathBuf,
    repo_key: String,
}

#[derive(Debug)]
struct AddArgs {
    slug: String,
    from: Option<String>,
    existing: Option<String>,
    kind: PrKind,
    format: OutputFormat,
}

#[derive(Debug)]
struct ListArgs {
    format: OutputFormat,
}

#[derive(Debug)]
struct RemoveArgs {
    forge_delivery: bool,
    eligibility: removal::eligibility::Predicates,
    target: String,
    acknowledge_backup_omissions: bool,
    format: OutputFormat,
}

#[derive(Debug)]
struct PruneArgs {
    format: OutputFormat,
}

#[derive(Debug)]
struct GoArgs {
    target: String,
    shell: bool,
    build: bool,
    format: OutputFormat,
}

#[derive(Debug, Clone)]
pub(crate) struct CliError {
    pub(crate) code: &'static str,
    message: Box<str>,
    hint: Option<Box<str>>,
    exit_code: i32,
    details: Option<Box<serde_json::Value>>,
}

#[derive(Debug, Serialize)]
struct AddOutput {
    agent_home: String,
    worktree_root: String,
    repo_root: String,
    repo_key: String,
    slug: String,
    kind: String,
    branch: String,
    base_ref: String,
    path: String,
    build_dir: String,
    build_env: String,
}

#[derive(Debug, Serialize)]
struct ListOutput {
    agent_home: String,
    worktree_root: String,
    repo_root: String,
    repo_key: String,
    entries: Vec<WorktreeEntryOutput>,
}

#[derive(Debug, Serialize)]
struct WorktreeEntryOutput {
    path: String,
    head: Option<String>,
    branch: Option<String>,
    bare: bool,
    detached: bool,
    prunable: Option<String>,
    managed: bool,
}

#[derive(Debug, Serialize)]
struct RemoveOutput {
    repo_root: String,
    removed_path: String,
    removed_branch: Option<String>,
    removed_head: String,
    backup_ref: Option<String>,
    backup_reasons: Vec<String>,
    backup_retention: String,
    backup_bytes: u64,
    backup_max_bytes: u64,
    backup_omitted_bytes: u64,
    backup_omissions: Vec<removal::backup::Omission>,
    backup_ignored_files: Vec<removal::backup::Omission>,
    backup_ignored_bytes: u64,
    backup_ignored_file_count: u64,
    backup_ignored_files_truncated: bool,
    delivered: bool,
    delivery_proof: Option<removal::DeliveryProof>,
    build_dir: Option<String>,
    build_dir_removed: bool,
    warnings: Vec<String>,
    pruned: bool,
}

#[derive(Debug, Serialize)]
struct PruneOutput {
    pruned: bool,
}

#[derive(Debug, Serialize)]
struct GoOutput {
    path: String,
    slug: String,
    branch: Option<String>,
    managed: bool,
    shell_command: String,
    build_dir: Option<String>,
    build_env: Option<String>,
}

impl CliError {
    pub(crate) fn usage(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into().into_boxed_str(),
            hint: None,
            exit_code: exit::USAGE,
            details: None,
        }
    }

    pub(crate) fn runtime(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into().into_boxed_str(),
            hint: None,
            exit_code: exit::RUNTIME,
            details: None,
        }
    }

    pub(crate) fn data(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into().into_boxed_str(),
            hint: None,
            exit_code: exit::DATA,
            details: None,
        }
    }

    pub(crate) fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into().into_boxed_str());
        self
    }

    pub(crate) fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(Box::new(details));
        self
    }
}

fn run_add(args: &[String]) -> i32 {
    let requested_format = detect_format(args);
    let parsed = match parse_add_args(args) {
        Ok(parsed) => parsed,
        Err(err) => return emit_error("worktree.add", requested_format, err),
    };

    match add_worktree(&parsed) {
        Ok(output) => emit_success("worktree.add", parsed.format, &output, || {
            format!(
                "Created worktree {}\nBranch: {}\nBase: {}\nBuild: {}\n{}",
                output.path, output.branch, output.base_ref, output.build_dir, output.build_env
            )
        }),
        Err(err) => emit_error("worktree.add", parsed.format, err),
    }
}

fn run_list(args: &[String]) -> i32 {
    let requested_format = detect_format(args);
    let parsed = match parse_list_args(args) {
        Ok(parsed) => parsed,
        Err(err) => return emit_error("worktree.list", requested_format, err),
    };

    match list_worktrees() {
        Ok(output) => emit_success("worktree.list", parsed.format, &output, || {
            render_list_text(&output)
        }),
        Err(err) => emit_error("worktree.list", parsed.format, err),
    }
}

fn run_remove(args: &[String]) -> i32 {
    let requested_format = detect_format(args);
    let parsed = match parse_remove_args(args) {
        Ok(parsed) => parsed,
        Err(err) => return emit_error("worktree.remove", requested_format, err),
    };

    match remove_worktree(&parsed) {
        Ok(output) => emit_success("worktree.remove", parsed.format, &output, || {
            render_removal(&output)
        }),
        Err(err) => emit_error("worktree.remove", parsed.format, err),
    }
}

fn render_removal(output: &RemoveOutput) -> String {
    let mut text = format!(
        "Removed worktree {}\nRepository: {}\nPruned stale worktree metadata",
        output.removed_path, output.repo_root
    );
    if let Some(reference) = &output.backup_ref {
        text.push_str(&format!(
            "\nBackup: {reference} ({} bytes; retention: {})",
            output.backup_bytes, output.backup_retention
        ));
    }
    for omission in &output.backup_omissions {
        text.push_str(&format!(
            "\nOmitted: {} ({} bytes)",
            omission.path, omission.bytes
        ));
    }
    if output.backup_ignored_file_count > 0 {
        text.push_str(&format!(
            "\nListed only (ignored, not backed up): {} files, {} bytes{}",
            output.backup_ignored_file_count,
            output.backup_ignored_bytes,
            if output.backup_ignored_files_truncated {
                " (listing truncated)"
            } else {
                ""
            }
        ));
    }
    if output.build_dir_removed
        && let Some(dir) = &output.build_dir
    {
        text.push_str(&format!("\nReclaimed build dir: {dir}"));
    }
    for warning in &output.warnings {
        text.push_str(&format!("\nWarning: {warning}"));
    }
    text
}

fn run_restore(args: &[String]) -> i32 {
    let requested = detect_format(args);
    let result = (|| {
        let mut args = args.to_vec();
        let format = take_format(&mut args)?;
        if take_help(&args) {
            println!(
                "Usage: git-cli worktree restore <backup-ref> [--path <dir>] [--format text|json]"
            );
            return Err(CliError::usage("help", "help requested"));
        }
        let path = if let Some(index) = args.iter().position(|arg| arg == "--path") {
            args.remove(index);
            if index >= args.len() {
                return Err(CliError::usage(
                    "missing-path",
                    "--path requires a directory",
                ));
            }
            Some(args.remove(index))
        } else {
            None
        };
        reject_unknown_flags(&args)?;
        if args.len() != 1 {
            return Err(CliError::usage(
                "invalid-target-count",
                "restore accepts exactly one backup ref",
            ));
        }
        let layout = resolve_layout()?;
        let path = path
            .as_deref()
            .map(Path::new)
            .map(absolute_path)
            .transpose()?;
        let output = removal::backup::restore(&layout.repo_root, &args[0], path.as_deref())?;
        Ok((format, output))
    })();
    match result {
        Ok((format, output)) => emit_success("worktree.restore", format, &output, || {
            format!(
                "Restored worktree {}\nBackup: {}",
                output.path, output.backup_ref
            )
        }),
        Err(error) => emit_error("worktree.restore", requested, error),
    }
}

fn run_backup(args: &[String]) -> i32 {
    let requested = detect_format(args);
    if args
        .first()
        .is_some_and(|arg| matches!(arg.as_str(), "--help" | "-h" | "help"))
    {
        println!("Usage: git-cli worktree backup <list|prune> [--format text|json]");
        return 0;
    }
    let Some((command, rest)) = args.split_first() else {
        println!("Usage: git-cli worktree backup <list|prune> [--format text|json]");
        return 0;
    };
    let name = match command.as_str() {
        "list" => "worktree.backup.list",
        "prune" => "worktree.backup.prune",
        _ => {
            return emit_error(
                "worktree.backup",
                requested,
                CliError::usage("unknown-command", "backup accepts list or prune"),
            );
        }
    };
    let mut args = rest.to_vec();
    let format = match take_format(&mut args) {
        Ok(format) => format,
        Err(error) => return emit_error(name, requested, error),
    };
    if take_help(&args) {
        println!("Usage: git-cli worktree backup {command} [--format text|json]");
        if command == "prune" {
            println!(
                "  [--older-than <dur>] [--dry-run]; default retention: worktree.backupRetention (30d)"
            );
        }
        return 0;
    }
    let result = (|| {
        let layout = resolve_layout()?;
        if command == "list" {
            reject_extra_args("worktree backup list", &args)?;
            let output = removal::backup::list(&layout.repo_root)?;
            let text = output.render_text();
            return Ok(emit_success(name, format, &output, || text));
        }
        let dry_run = args.iter().any(|arg| arg == "--dry-run");
        args.retain(|arg| arg != "--dry-run");
        let older_than = if let Some(index) = args.iter().position(|arg| arg == "--older-than") {
            args.remove(index);
            if index >= args.len() {
                return Err(CliError::usage(
                    "missing-duration",
                    "--older-than requires a duration",
                ));
            }
            Some(args.remove(index))
        } else {
            None
        };
        reject_extra_args("worktree backup prune", &args)?;
        let output = removal::backup::expire(&layout.repo_root, dry_run, older_than.as_deref())?;
        Ok(emit_success(name, format, &output, || output.render_text()))
    })();
    result.unwrap_or_else(|error| emit_error(name, format, error))
}

fn run_prune(args: &[String]) -> i32 {
    let requested_format = detect_format(args);
    let parsed = match parse_prune_args(args) {
        Ok(parsed) => parsed,
        Err(err) => return emit_error("worktree.prune", requested_format, err),
    };

    match prune_worktrees() {
        Ok(output) => emit_success("worktree.prune", parsed.format, &output, || {
            "Pruned stale worktree metadata".to_string()
        }),
        Err(err) => emit_error("worktree.prune", parsed.format, err),
    }
}

fn run_go(args: &[String]) -> i32 {
    let requested_format = detect_format(args);
    let parsed = match parse_go_args(args) {
        Ok(parsed) => parsed,
        Err(err) => return emit_error("worktree.go", requested_format, err),
    };

    match resolve_go(&parsed) {
        Ok(output) => {
            // Shell mode short-circuits the standard text rendering and prints a
            // single evaluable `cd -- <path>` command (mirroring
            // `git-cli utils root --shell`) so a shell wrapper can `eval` it.
            // An explicit `--format json` still wins for machine consumers.
            if parsed.build && !matches!(parsed.format, OutputFormat::Json) {
                // Build mode prints the build class path, or its evaluable
                // `CARGO_TARGET_DIR` export with `--shell`.
                let Some(dir) = &output.build_dir else {
                    return emit_error(
                        "worktree.go",
                        parsed.format,
                        CliError::data(
                            "no-build-dir",
                            format!("{} is not a managed worktree", output.path),
                        ),
                    );
                };
                match (&output.build_env, parsed.shell) {
                    (Some(export), true) => println!("{export}"),
                    _ => println!("{dir}"),
                }
                return exit::SUCCESS;
            }
            if parsed.shell && !matches!(parsed.format, OutputFormat::Json) {
                println!("{}", output.shell_command);
                return exit::SUCCESS;
            }
            emit_success("worktree.go", parsed.format, &output, || {
                output.path.clone()
            })
        }
        Err(err) => emit_error("worktree.go", parsed.format, err),
    }
}

fn resolve_go(args: &GoArgs) -> Result<GoOutput, CliError> {
    let layout = resolve_layout()?;
    let entries = list_linked_worktrees()
        .map_err(|err| CliError::runtime("git-worktree-list-failed", err.to_string()))?;
    let entry = resolve_go_target(&args.target, &layout, &entries)?;

    let path = canonical_or_raw(&entry.path);
    let path_text = display_path(&path);
    let slug = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(args.target.as_str())
        .to_string();
    let shell_command = format!("cd -- {}", quote_posix_single(&path_text));
    let build = build_dir::path_for_worktree(&entry.path, &layout);
    Ok(GoOutput {
        path: path_text,
        slug,
        branch: entry.branch.clone(),
        managed: is_managed_worktree(&entry.path, &layout),
        shell_command,
        build_dir: build.as_deref().map(display_path),
        build_env: build.as_deref().map(build_dir::export_command),
    })
}

/// Resolve a `worktree go` target to a single linked worktree. Accepts, in
/// priority order: an exact branch name, an explicit worktree path, a managed
/// slug, or any worktree directory's basename. Resolution is driven entirely by
/// the live `git worktree list`, so it works identically from the primary
/// checkout or from inside any linked worktree.
fn resolve_go_target<'a>(
    target: &str,
    layout: &WorktreeLayout,
    entries: &'a [LinkedWorktree],
) -> Result<&'a LinkedWorktree, CliError> {
    // 1. Exact branch name (e.g. `feat/topic`).
    if let Some(entry) = entries
        .iter()
        .find(|entry| entry.branch.as_deref() == Some(target))
    {
        return Ok(entry);
    }

    // 2. Explicit path (absolute or multi-component) naming a known worktree.
    let candidate = Path::new(target);
    if candidate.is_absolute() || path_has_multiple_components(candidate) {
        let target_key = path_key(candidate);
        if let Some(entry) = entries
            .iter()
            .find(|entry| path_key(&entry.path) == target_key)
        {
            return Ok(entry);
        }
    }

    // 3. Managed slug -> managed worktree path, then the slug as a basename.
    if let Ok(slug) = normalize_slug(target) {
        let managed_key = path_key(&layout.worktree_root.join(&layout.repo_key).join(&slug));
        if let Some(entry) = entries
            .iter()
            .find(|entry| path_key(&entry.path) == managed_key)
        {
            return Ok(entry);
        }
        if let Some(entry) = entries
            .iter()
            .find(|entry| basename(&entry.path) == Some(slug.as_str()))
        {
            return Ok(entry);
        }
    }

    // 4. Raw basename match (external worktrees whose dir name is not a slug).
    if let Some(entry) = entries
        .iter()
        .find(|entry| basename(&entry.path) == Some(target))
    {
        return Ok(entry);
    }

    let mut err = CliError::data(
        "worktree-not-found",
        format!("no worktree found for {target}"),
    )
    .with_details(json!({ "target": target }));
    if let Some(hint) = go_candidate_hint(entries) {
        err = err.with_hint(hint);
    }
    Err(err)
}

fn basename(path: &Path) -> Option<&str> {
    path.file_name().and_then(|name| name.to_str())
}

fn go_candidate_hint(entries: &[LinkedWorktree]) -> Option<String> {
    let mut names: Vec<String> = entries
        .iter()
        .filter_map(|entry| basename(&entry.path).map(str::to_string))
        .collect();
    if names.is_empty() {
        return None;
    }
    names.sort();
    names.dedup();
    Some(format!("available worktrees: {}", names.join(", ")))
}

fn add_worktree(args: &AddArgs) -> Result<AddOutput, CliError> {
    let layout = resolve_layout()?;
    let branch_slug = normalize_slug(&args.slug)?;
    let branch = format!("{}/{branch_slug}", args.kind.branch_prefix());
    let path = layout
        .worktree_root
        .join(&layout.repo_key)
        .join(&branch_slug);
    let (base_ref, expected) = if let Some(value) = &args.existing {
        let expected = existing::check(&branch, value)?;
        (value.clone(), Some(expected))
    } else {
        let base_ref = args.from.clone().unwrap_or_else(|| {
            ensure_remote_head_cached("origin");
            resolve_default_base_ref()
        });
        let branch_ref = format!("refs/heads/{branch}");
        if git_status_success(&["show-ref", "--verify", "--quiet", &branch_ref]) {
            return Err(
                CliError::data("branch-exists", format!("branch {branch} already exists"))
                    .with_hint(format!(
                        "to open it, use git-cli worktree add {branch_slug} --kind {} --existing <commit-or-remote-branch>",
                        args.kind.as_str()
                    )),
            );
        }
        (base_ref, None)
    };

    if path.exists() && !is_empty_dir(&path).unwrap_or(false) {
        return Err(CliError::data(
            "worktree-path-exists",
            format!(
                "managed worktree path already exists: {}",
                display_path(&path)
            ),
        )
        .with_details(json!({ "path": display_path(&path) })));
    }

    let parent = path.parent().ok_or_else(|| {
        CliError::runtime(
            "invalid-worktree-path",
            format!("unable to resolve parent for {}", display_path(&path)),
        )
    })?;
    fs::create_dir_all(parent).map_err(|err| {
        CliError::runtime(
            "create-worktree-parent-failed",
            format!("failed to create {}: {err}", display_path(parent)),
        )
    })?;

    let path_arg = display_path(&path);
    if expected.is_some() {
        git_output(&["worktree", "add", "--no-guess-remote", &path_arg, &branch])
    } else {
        // A new branch must not inherit the default remote branch as upstream.
        git_output(&[
            "worktree",
            "add",
            "--no-track",
            "-b",
            &branch,
            &path_arg,
            &base_ref,
        ])
    }
    .map_err(|err| {
        CliError::runtime(
            "git-worktree-add-failed",
            summarize_git_error(&err.to_string()),
        )
    })?;

    if let Some(expected) = expected {
        existing::verify_checkout(&path_arg, &branch, &expected)?;
    }

    let build = build_dir::path(&layout, &branch_slug);
    Ok(AddOutput {
        agent_home: display_path(&layout.agent_home),
        worktree_root: display_path(&layout.worktree_root),
        repo_root: display_path(&layout.repo_root),
        repo_key: layout.repo_key,
        slug: branch_slug,
        kind: args.kind.as_str().to_string(),
        branch,
        base_ref,
        path: path_arg,
        build_dir: display_path(&build),
        build_env: build_dir::export_command(&build),
    })
}

fn list_worktrees() -> Result<ListOutput, CliError> {
    let layout = resolve_layout()?;
    let entries = list_linked_worktrees()
        .map_err(|err| CliError::runtime("git-worktree-list-failed", err.to_string()))?
        .into_iter()
        .map(|entry| {
            let managed = is_managed_worktree(&entry.path, &layout);
            WorktreeEntryOutput {
                path: display_path(&entry.path),
                head: entry.head,
                branch: entry.branch,
                bare: entry.bare,
                detached: entry.detached,
                prunable: entry.prunable,
                managed,
            }
        })
        .collect();

    Ok(ListOutput {
        agent_home: display_path(&layout.agent_home),
        worktree_root: display_path(&layout.worktree_root),
        repo_root: display_path(&layout.repo_root),
        repo_key: layout.repo_key,
        entries,
    })
}

fn remove_worktree(args: &RemoveArgs) -> Result<RemoveOutput, CliError> {
    let layout = resolve_remove_layout(&args.target)?;
    let target = resolve_remove_target(&args.target, &layout)?;
    let target_key = path_key(&target);
    let repo_root_key = path_key(&layout.repo_root);

    if target_key == repo_root_key {
        return Err(CliError::data(
            "refuse-primary-worktree",
            "refusing to remove the primary repository worktree",
        )
        .with_details(json!({ "path": display_path(&target) })));
    }

    let entries = list_linked_worktrees_in(&layout.repo_root)
        .map_err(|err| CliError::runtime("git-worktree-list-failed", err.to_string()))?;
    let known = entries
        .iter()
        .any(|entry| path_key(&entry.path) == target_key);
    if !known {
        let mut err = CliError::data(
            "worktree-not-found",
            format!("no linked worktree found for {}", args.target),
        )
        .with_details(json!({ "target": args.target }));
        if let Some(hint) = branch_name_hint(&args.target, &entries) {
            err = err.with_hint(hint);
        }
        return Err(err);
    }

    let target_arg = display_path(&target);
    let mut fence = removal::fence(
        &target,
        &layout,
        args.forge_delivery,
        args.eligibility.active(),
    )
    .map_err(|error| removal::in_phase(error, "fence", "none"))?;
    let backup = removal::backup::capture(
        &target,
        &mut fence,
        args.acknowledge_backup_omissions,
        &args.eligibility,
    )
    .map_err(|error| removal::in_phase(error, "backup", "none"))?;
    fence
        .release_own_lease()
        .map_err(|error| removal::in_phase(error, "fence", "none"))?;
    let build = build_dir::path_for_worktree(&target, &layout);
    let recovery = removal::recovery::plan(&target, &fence, &backup)?;
    removal::recovery::remove(&target, &layout.repo_root, &recovery)?;
    let mut warnings = fence.warnings;
    let build_dir_removed = match build.as_deref().map(build_dir::reclaim) {
        Some(Ok(removed)) => removed,
        Some(Err(warning)) => {
            warnings.push(warning);
            false
        }
        None => false,
    };

    Ok(RemoveOutput {
        repo_root: display_path(&layout.repo_root),
        removed_path: target_arg,
        removed_branch: fence.removed_branch,
        removed_head: fence.removed_head,
        backup_ref: backup.reference,
        backup_reasons: backup.reasons,
        backup_retention: backup.retention,
        backup_bytes: backup.bytes,
        backup_max_bytes: backup.max_bytes,
        backup_omitted_bytes: backup.omitted_bytes,
        backup_omissions: backup.omissions,
        backup_ignored_files: backup.ignored_files,
        backup_ignored_bytes: backup.ignored_bytes,
        backup_ignored_file_count: backup.ignored_file_count,
        backup_ignored_files_truncated: backup.ignored_files_truncated,
        delivered: fence.delivered,
        delivery_proof: fence.delivery_proof,
        build_dir: build.as_deref().map(display_path),
        build_dir_removed,
        warnings: warnings.into_iter().chain(backup.warnings).collect(),
        pruned: true,
    })
}

pub(crate) fn remove_managed_path(path: &str) -> anyhow::Result<()> {
    remove_worktree(&RemoveArgs {
        target: path.to_string(),
        forge_delivery: false,
        eligibility: Default::default(),
        acknowledge_backup_omissions: false,
        format: OutputFormat::Text,
    })
    .map(|output| {
        println!("{}", render_removal(&output));
    })
    .map_err(|error| anyhow::anyhow!("{}: {}", error.code, error.message))
}

fn prune_worktrees() -> Result<PruneOutput, CliError> {
    ensure_inside_git_repo()?;
    run_git_worktree_prune()?;
    Ok(PruneOutput { pruned: true })
}

/// When a `remove` target resolves to no managed path or slug but exactly
/// matches a linked worktree's branch name, the caller most likely passed the
/// branch (e.g. `docs/foo`) instead of the slug (`foo`) — and the leading
/// `docs/` made the path heuristic treat it as a relative path. Point them at
/// the slug (the managed path's final segment) and the full path so they can
/// retry without guessing. Matching against live branch names keeps this free
/// of any hard-coded prefix list.
fn branch_name_hint(target: &str, entries: &[LinkedWorktree]) -> Option<String> {
    let entry = entries
        .iter()
        .find(|entry| entry.branch.as_deref() == Some(target))?;
    let slug = entry
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(target);
    Some(format!(
        "'{target}' is a branch name; remove by slug '{slug}' or path '{}'",
        display_path(&entry.path)
    ))
}

pub(crate) fn linked_worktrees_by_branch() -> anyhow::Result<HashMap<String, String>> {
    let entries = list_linked_worktrees()?;
    Ok(entries
        .into_iter()
        .filter_map(|entry| {
            let branch = entry.branch?;
            Some((branch, display_path(&entry.path)))
        })
        .collect())
}

/// Completion candidates for the `worktree go`/`worktree remove` target arg:
/// managed worktree slugs (path basenames) plus their branch names, sorted and
/// deduped. Fails soft to an empty list when `git worktree list` is unavailable
/// (e.g. outside a repository) so completion never errors.
pub(crate) fn go_target_candidates() -> Vec<String> {
    let Ok(entries) = list_linked_worktrees() else {
        return Vec::new();
    };
    worktree_candidates_from_entries(&entries)
}

fn worktree_candidates_from_entries(entries: &[LinkedWorktree]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in entries {
        if let Some(slug) = entry.path.file_name().and_then(|name| name.to_str()) {
            out.push(slug.to_string());
        }
        if let Some(branch) = entry.branch.as_deref() {
            out.push(branch.to_string());
        }
    }
    out.sort();
    out.dedup();
    out
}

fn list_linked_worktrees() -> anyhow::Result<Vec<LinkedWorktree>> {
    let output = git_output(&["worktree", "list", "--porcelain"])?;
    let stdout = String::from_utf8(output.stdout).context("git worktree output was not UTF-8")?;
    Ok(parse_worktree_porcelain(&stdout))
}

fn list_linked_worktrees_in(cwd: &Path) -> anyhow::Result<Vec<LinkedWorktree>> {
    let output = nils_common::git::run_output_in(cwd, &["worktree", "list", "--porcelain"])
        .context("spawn git worktree list")?;
    anyhow::ensure!(
        output.status.success(),
        "git worktree list failed: {}",
        summarize_git_error(&String::from_utf8_lossy(&output.stderr))
    );
    let stdout = String::from_utf8(output.stdout).context("git worktree output was not UTF-8")?;
    Ok(parse_worktree_porcelain(&stdout))
}

fn parse_worktree_porcelain(stdout: &str) -> Vec<LinkedWorktree> {
    let mut entries = Vec::new();
    let mut current: Option<LinkedWorktree> = None;

    for line in stdout.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(previous) = current.take() {
                entries.push(previous);
            }
            current = Some(LinkedWorktree {
                path: PathBuf::from(path.trim()),
                head: None,
                branch: None,
                bare: false,
                detached: false,
                prunable: None,
            });
            continue;
        }

        if line.trim().is_empty() {
            if let Some(previous) = current.take() {
                entries.push(previous);
            }
            continue;
        }

        let Some(entry) = current.as_mut() else {
            continue;
        };

        if let Some(head) = line.strip_prefix("HEAD ") {
            entry.head = Some(head.trim().to_string());
        } else if let Some(branch) = line.strip_prefix("branch ") {
            entry.branch = Some(branch.trim().trim_start_matches("refs/heads/").to_string());
        } else if line.trim() == "bare" {
            entry.bare = true;
        } else if line.trim() == "detached" {
            entry.detached = true;
        } else if let Some(reason) = line.strip_prefix("prunable ") {
            entry.prunable = Some(reason.trim().to_string());
        }
    }

    if let Some(previous) = current {
        entries.push(previous);
    }

    entries
}

fn parse_add_args(args: &[String]) -> Result<AddArgs, CliError> {
    let mut args = args.to_vec();
    let format = take_format(&mut args)?;
    if take_help(&args) {
        print_add_help();
        return Err(CliError::usage("help", "help requested"));
    }

    let mut slug: Option<String> = None;
    let mut from: Option<String> = None;
    let mut existing = None;
    let mut kind_raw: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            flag if flag == "--existing" || flag.starts_with("--existing=") => {
                let value = if let Some(value) = flag.strip_prefix("--existing=") {
                    value
                } else {
                    i += 1;
                    args.get(i).ok_or_else(|| {
                        CliError::usage(
                            "missing-existing",
                            "--existing requires a full commit ID or remote branch",
                        )
                    })?
                };
                if existing.replace(value.to_owned()).is_some() {
                    return Err(CliError::usage(
                        "duplicate-argument",
                        "--existing can be given only once",
                    ));
                }
                i += 1;
            }
            "--from" => {
                let Some(value) = args.get(i + 1) else {
                    return Err(CliError::usage("missing-from", "--from requires a value"));
                };
                from = Some(value.to_string());
                i += 2;
            }
            value if value.starts_with("--from=") => {
                from = Some(value.trim_start_matches("--from=").to_string());
                i += 1;
            }
            "--kind" => {
                let Some(value) = args.get(i + 1) else {
                    return Err(CliError::usage("missing-kind", "--kind requires a value"));
                };
                kind_raw = Some(value.to_string());
                i += 2;
            }
            value if value.starts_with("--kind=") => {
                kind_raw = Some(value.trim_start_matches("--kind=").to_string());
                i += 1;
            }
            value if value.starts_with('-') => {
                return Err(CliError::usage(
                    "unknown-argument",
                    format!("unknown argument: {value}"),
                ));
            }
            value => {
                if slug.is_some() {
                    return Err(CliError::usage(
                        "too-many-arguments",
                        "worktree add accepts exactly one slug",
                    ));
                }
                slug = Some(value.to_string());
                i += 1;
            }
        }
    }

    let slug = slug.ok_or_else(|| CliError::usage("missing-slug", "missing worktree slug"))?;
    if existing.is_some() {
        if from.is_some() {
            return Err(CliError::usage(
                "conflicting-arguments",
                "--existing cannot be combined with --from",
            ));
        }
        if slug.contains('/') {
            return Err(CliError::usage(
                "invalid-slug",
                "pass the slug without a branch prefix and select a built-in prefix with --kind",
            ));
        }
    }
    // Default to `feature` (branch prefix `feat/`) so the prior behavior is
    // unchanged; any other kind selects forge-cli's matching branch prefix.
    let kind = match kind_raw {
        Some(value) => PrKind::parse(&value).ok_or_else(|| {
            CliError::usage(
                "invalid-kind",
                format!(
                    "unknown --kind '{value}' (expected one of: feature, bug, chore, docs, ci, refactor, test)"
                ),
            )
        })?,
        None => PrKind::Feature,
    };
    Ok(AddArgs {
        slug,
        from,
        existing,
        kind,
        format,
    })
}

fn parse_list_args(args: &[String]) -> Result<ListArgs, CliError> {
    let mut args = args.to_vec();
    let format = take_format(&mut args)?;
    if take_help(&args) {
        print_list_help();
        return Err(CliError::usage("help", "help requested"));
    }
    reject_extra_args("worktree list", &args)?;
    Ok(ListArgs { format })
}

fn parse_remove_args(args: &[String]) -> Result<RemoveArgs, CliError> {
    let mut args = args.to_vec();
    let format = take_format(&mut args)?;
    if take_help(&args) {
        print_remove_help();
        return Err(CliError::usage("help", "help requested"));
    }

    let mut forge_delivery = false;
    let mut acknowledge_backup_omissions = false;
    let mut eligibility = removal::eligibility::Predicates::default();
    let mut target = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--safe" => {}
            "--forge-delivery" => forge_delivery = true,
            "--acknowledge-backup-omissions" => acknowledge_backup_omissions = true,
            "--require-clean" => eligibility.require_clean = true,
            "--expect-head" | "--ancestor-of" => {
                let value = args
                    .next()
                    .filter(|value| !value.starts_with('-'))
                    .ok_or_else(|| {
                        CliError::usage("missing-argument-value", format!("{arg} requires a value"))
                    })?;
                eligibility.set(&arg, value)?;
            }
            value if value.starts_with("--expect-head=") || value.starts_with("--ancestor-of=") => {
                let (flag, value) = value.split_once('=').expect("matched an option with '='");
                eligibility.set(flag, value.to_owned())?;
            }
            value if value.starts_with('-') => reject_unknown_flags(&[arg])?,
            _ if target.is_none() => target = Some(arg),
            _ => return Err(remove_target_count()),
        }
    }
    Ok(RemoveArgs {
        forge_delivery,
        target: target.ok_or_else(remove_target_count)?,
        eligibility,
        acknowledge_backup_omissions,
        format,
    })
}

fn remove_target_count() -> CliError {
    CliError::usage(
        "invalid-target-count",
        "worktree remove accepts exactly one slug or path",
    )
}

fn parse_prune_args(args: &[String]) -> Result<PruneArgs, CliError> {
    let mut args = args.to_vec();
    let format = take_format(&mut args)?;
    if take_help(&args) {
        print_prune_help();
        return Err(CliError::usage("help", "help requested"));
    }
    reject_extra_args("worktree prune", &args)?;
    Ok(PruneArgs { format })
}

fn parse_go_args(args: &[String]) -> Result<GoArgs, CliError> {
    let mut args = args.to_vec();
    let format = take_format(&mut args)?;
    if take_help(&args) {
        print_go_help();
        return Err(CliError::usage("help", "help requested"));
    }

    let mut shell = false;
    let mut build = false;
    let mut target: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--shell" => {
                shell = true;
                i += 1;
            }
            "--build" => {
                build = true;
                i += 1;
            }
            value if value.starts_with('-') => {
                return Err(CliError::usage(
                    "unknown-argument",
                    format!("unknown argument: {value}"),
                ));
            }
            value => {
                if target.is_some() {
                    return Err(CliError::usage(
                        "too-many-arguments",
                        "worktree go accepts exactly one slug, branch, or path",
                    ));
                }
                target = Some(value.to_string());
                i += 1;
            }
        }
    }

    let target = target.ok_or_else(|| {
        CliError::usage("missing-target", "missing worktree slug, branch, or path")
    })?;
    Ok(GoArgs {
        target,
        shell,
        build,
        format,
    })
}

pub(crate) fn take_format(args: &mut Vec<String>) -> Result<OutputFormat, CliError> {
    let mut format = OutputFormat::Text;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--format" => {
                let Some(value) = args.get(i + 1) else {
                    return Err(CliError::usage(
                        "missing-format",
                        "--format requires text or json",
                    ));
                };
                format = parse_format_value(value)?;
                args.drain(i..=i + 1);
            }
            value if value.starts_with("--format=") => {
                let value = value.trim_start_matches("--format=");
                format = parse_format_value(value)?;
                args.remove(i);
            }
            _ => i += 1,
        }
    }
    Ok(format)
}

fn parse_format_value(value: &str) -> Result<OutputFormat, CliError> {
    match value {
        "text" => Ok(OutputFormat::Text),
        "json" => Ok(OutputFormat::Json),
        other => Err(CliError::usage(
            "invalid-format",
            format!("unsupported output format: {other}"),
        )),
    }
}

pub(crate) fn detect_format(args: &[String]) -> OutputFormat {
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--format" if args.get(i + 1).is_some_and(|value| value == "json") => {
                return OutputFormat::Json;
            }
            "--format" => i += 2,
            "--format=json" => return OutputFormat::Json,
            _ => i += 1,
        }
    }
    OutputFormat::Text
}

pub(crate) fn take_help(args: &[String]) -> bool {
    args.iter()
        .any(|arg| matches!(arg.as_str(), "-h" | "--help"))
}

fn reject_unknown_flags(args: &[String]) -> Result<(), CliError> {
    if let Some(flag) = args.iter().find(|arg| arg.starts_with('-')) {
        return Err(CliError::usage(
            "unknown-argument",
            format!("unknown argument: {flag}"),
        ));
    }
    Ok(())
}

fn reject_extra_args(command: &str, args: &[String]) -> Result<(), CliError> {
    reject_unknown_flags(args)?;
    if !args.is_empty() {
        return Err(CliError::usage(
            "too-many-arguments",
            format!("{command} does not accept positional arguments"),
        ));
    }
    Ok(())
}

fn print_add_help() {
    println!(
        "Usage: git-cli worktree add <slug> [--from <ref> | --existing <commit-or-remote-branch>] [--kind <feature|bug|chore|docs|ci|refactor|test>] [--format text|json]"
    );
    println!(
        "  --existing opens the local branch selected by --kind and slug only if it matches a full commit ID or cached remote branch (e.g. origin/feat/topic). No fetch or upstream change."
    );
    println!(
        "  --kind selects the branch prefix (feature->feat/, bug->fix/, chore->chore/, docs->docs/, ci->ci/, refactor->refactor/, test->test/); default: feature"
    );
    println!(
        "  The record names the worktree's build directory (AGENT_HOME/build/<repo-key>/<slug>) and a CARGO_TARGET_DIR export for it; `worktree remove` reclaims it."
    );
}

fn print_list_help() {
    println!("Usage: git-cli worktree list [--format text|json]");
}

fn print_remove_help() {
    println!(
        "Usage: git-cli worktree remove <slug-or-path> [--expect-head <oid>] [--require-clean] [--ancestor-of <ref>] [--safe] [--forge-delivery] [--acknowledge-backup-omissions] [--format text|json]"
    );
    println!(
        "Removal blocks known foreign holders and fresh Git locks, preserves unsaved work, and uses no network unless --forge-delivery requests merged PR evidence. --safe is a compatibility no-op."
    );
    println!("  --expect-head <oid>  Require the target's full HEAD object ID.");
    println!(
        "  --require-clean      Require no staged, unstaged, or non-ignored untracked changes and no Git operation in progress."
    );
    println!(
        "  --ancestor-of <ref>  Require HEAD to be an ancestor of a fully qualified local ref (for example, refs/heads/main)."
    );
    println!("  Conditional checks run under the removal fences using local Git data.");
}

fn print_prune_help() {
    println!("Usage: git-cli worktree prune [--format text|json]");
}

fn print_go_help() {
    println!(
        "Usage: git-cli worktree go <slug-or-branch-or-path> [--shell] [--build] [--format text|json]"
    );
    println!("  Resolve a worktree and print its path (default), so you can `cd` into it.");
    println!("  --shell  Print an evaluable `cd -- <path>` command instead of the bare path");
    println!(
        "  --build  Print the worktree's build directory under AGENT_HOME/build; with --shell, print an evaluable `export CARGO_TARGET_DIR=...`"
    );
}

fn resolve_layout() -> Result<WorktreeLayout, CliError> {
    layout_for_repo_root(require_repo_root()?)
}

/// `remove` layout: an absolute target that lives in a git worktree selects the
/// repository owning that worktree, so a caller rooted in another repository can
/// remove it. Any other target keeps resolving the repository from the caller's
/// working directory, and the usual managed-root and known-worktree checks then
/// run against the resolved repository.
fn resolve_remove_layout(target: &str) -> Result<WorktreeLayout, CliError> {
    let candidate = Path::new(target);
    if candidate.is_absolute()
        && let Some(repo_root) = owning_repo_root(candidate)
    {
        return layout_for_repo_root(repo_root);
    }
    resolve_layout()
}

fn owning_repo_root(path: &Path) -> Option<PathBuf> {
    let primary = list_linked_worktrees_in(path).ok()?.into_iter().next()?;
    absolute_existing_path(&primary.path).ok()
}

fn layout_for_repo_root(repo_root: PathBuf) -> Result<WorktreeLayout, CliError> {
    let agent_home = resolve_agent_home()?;
    let worktree_root = agent_home.join("worktrees");
    let repo_key = repo_key_for_path(&repo_root);
    Ok(WorktreeLayout {
        agent_home,
        worktree_root,
        repo_root,
        repo_key,
    })
}

pub(crate) fn ensure_inside_git_repo() -> Result<(), CliError> {
    if git_status_success(&["rev-parse", "--is-inside-work-tree"]) {
        Ok(())
    } else {
        Err(CliError::runtime(
            "not-git-repository",
            "not in a git repository",
        ))
    }
}

fn require_repo_root() -> Result<PathBuf, CliError> {
    ensure_inside_git_repo()?;
    let root = primary_worktree_root()?;
    absolute_existing_path(&root)
}

/// Resolve the repository's *primary* worktree, independent of the worktree the
/// command is invoked from. `git rev-parse --show-toplevel` returns the current
/// linked worktree, which would make the managed layout (`repo_key`, the
/// managed/external classification, and slug-based add/remove paths) diverge
/// when an agent runs from inside a linked worktree. `git worktree list` always
/// emits the primary worktree first, so its first entry is the stable anchor
/// for the managed layout from anywhere in the repository.
fn primary_worktree_root() -> Result<PathBuf, CliError> {
    let entries = list_linked_worktrees()
        .map_err(|err| CliError::runtime("git-worktree-list-failed", err.to_string()))?;
    let first = entries.into_iter().next().ok_or_else(|| {
        CliError::runtime(
            "repo-root-unavailable",
            "unable to resolve git repository root",
        )
    })?;
    Ok(first.path)
}

fn resolve_agent_home() -> Result<PathBuf, CliError> {
    if let Some(value) = env_non_empty("AGENT_HOME") {
        return absolute_or_existing_path(Path::new(&value));
    }
    if let Some(value) = env_non_empty("XDG_STATE_HOME") {
        return absolute_or_existing_path(&Path::new(&value).join("agent-runtime-kit"));
    }
    if let Some(value) = env_non_empty("HOME") {
        return absolute_or_existing_path(
            &Path::new(&value).join(".local/state/agent-runtime-kit"),
        );
    }
    Ok(env::temp_dir().join("agent-runtime-kit"))
}

fn env_non_empty(key: &str) -> Option<String> {
    env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string_lossy().to_string())
}

fn absolute_path(path: &Path) -> Result<PathBuf, CliError> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    let cwd = env::current_dir().map_err(|err| {
        CliError::runtime(
            "current-dir-failed",
            format!("failed to read current dir: {err}"),
        )
    })?;
    Ok(cwd.join(path))
}

fn absolute_or_existing_path(path: &Path) -> Result<PathBuf, CliError> {
    if path.exists() {
        return absolute_existing_path(path);
    }
    absolute_path(path)
}

fn absolute_existing_path(path: &Path) -> Result<PathBuf, CliError> {
    fs::canonicalize(path).map_err(|err| {
        CliError::runtime(
            "canonicalize-path-failed",
            format!("failed to canonicalize {}: {err}", display_path(path)),
        )
    })
}

fn repo_key_for_path(repo_root: &Path) -> String {
    let basename = repo_root
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("repo");
    let slug = sanitize_segment(basename, "repo");
    let hash = stable_short_hash(&display_path(repo_root));
    format!("{slug}-{hash}")
}

fn normalize_slug(value: &str) -> Result<String, CliError> {
    let slug = sanitize_segment(value, "");
    if slug.is_empty() {
        return Err(CliError::usage(
            "invalid-slug",
            "slug must contain at least one ASCII letter or digit",
        ));
    }
    Ok(slug)
}

fn sanitize_segment(value: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if matches!(ch, '-' | '_' | '.') {
            out.push(ch);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }

    let trimmed = out.trim_matches(['-', '_', '.']);
    let mut sanitized: String = trimmed.chars().take(80).collect();
    sanitized = sanitized.trim_matches(['-', '_', '.']).to_string();

    if sanitized.is_empty() {
        fallback.to_string()
    } else {
        sanitized
    }
}

fn stable_short_hash(value: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:08x}", hash as u32)
}

fn resolve_default_base_ref() -> String {
    if let Some(origin_head) = git_stdout_trimmed_optional(&[
        "symbolic-ref",
        "--quiet",
        "--short",
        "refs/remotes/origin/HEAD",
    ]) {
        return origin_head;
    }
    if git_status_success(&["show-ref", "--verify", "--quiet", "refs/heads/main"]) {
        return "main".to_string();
    }
    if git_status_success(&["show-ref", "--verify", "--quiet", "refs/heads/master"]) {
        return "master".to_string();
    }
    "HEAD".to_string()
}

fn resolve_remove_target(target: &str, layout: &WorktreeLayout) -> Result<PathBuf, CliError> {
    let candidate = Path::new(target);
    if candidate.is_absolute() || path_has_multiple_components(candidate) {
        return absolute_path(candidate);
    }

    let slug = normalize_slug(target)?;
    Ok(layout.worktree_root.join(&layout.repo_key).join(slug))
}

fn path_has_multiple_components(path: &Path) -> bool {
    path.components()
        .filter(|component| !matches!(component, Component::CurDir))
        .count()
        > 1
}

fn path_key(path: &Path) -> String {
    let normalized = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    display_path(&normalized)
}

fn is_managed_worktree(path: &Path, layout: &WorktreeLayout) -> bool {
    let managed_root = canonical_or_raw(&layout.worktree_root.join(&layout.repo_key));
    canonical_or_raw(path).starts_with(managed_root)
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn is_empty_dir(path: &Path) -> std::io::Result<bool> {
    Ok(path.is_dir() && fs::read_dir(path)?.next().is_none())
}

fn run_git_worktree_prune() -> Result<(), CliError> {
    git_output(&["worktree", "prune"]).map_err(|err| {
        CliError::runtime(
            "git-worktree-prune-failed",
            summarize_git_error(&err.to_string()),
        )
    })?;
    Ok(())
}

pub(crate) fn emit_success<T: Serialize, F: FnOnce() -> String>(
    command: &str,
    format: OutputFormat,
    payload: &T,
    text: F,
) -> i32 {
    match format {
        OutputFormat::Json => {
            let envelope = Envelope::success(schema_version_for(BINARY, command, 1), payload);
            match serde_json::to_string(&envelope) {
                Ok(serialized) => {
                    println!("{serialized}");
                    exit::SUCCESS
                }
                Err(err) => {
                    eprintln!("failed to serialize JSON output: {err}");
                    exit::RUNTIME
                }
            }
        }
        OutputFormat::Text => {
            println!("{}", text());
            exit::SUCCESS
        }
    }
}

fn error_envelope(command: &str, err: &CliError) -> Envelope<()> {
    let mut envelope_error = EnvelopeError::new(err.code, err.message.as_ref());
    if let Some(hint) = &err.hint {
        envelope_error = envelope_error.with_hint(hint.as_ref());
    }
    if let Some(details) = &err.details {
        envelope_error = envelope_error.with_details((**details).clone());
    }
    Envelope::failure(schema_version_for(BINARY, command, 1), envelope_error)
}

pub(crate) fn emit_error(command: &str, format: OutputFormat, err: CliError) -> i32 {
    if err.code == "help" {
        return exit::SUCCESS;
    }

    match format {
        OutputFormat::Json => {
            let envelope = error_envelope(command, &err);
            match serde_json::to_string(&envelope) {
                Ok(serialized) => println!("{serialized}"),
                Err(serialize_err) => eprintln!("failed to serialize JSON error: {serialize_err}"),
            }
        }
        OutputFormat::Text => {
            eprintln!("{}", err.message);
            if let Some(hint) = &err.hint {
                eprintln!("hint: {hint}");
            }
        }
    }
    err.exit_code
}

fn render_list_text(output: &ListOutput) -> String {
    if output.entries.is_empty() {
        return "No linked git worktrees found.".to_string();
    }

    let mut lines = vec!["Worktrees:".to_string()];
    for entry in &output.entries {
        let branch = entry.branch.as_deref().unwrap_or("(detached)");
        let marker = if entry.managed { "managed" } else { "external" };
        lines.push(format!("  - {branch}: {} [{marker}]", entry.path));
    }
    lines.join("\n")
}

pub(crate) fn summarize_git_error(message: &str) -> String {
    let trimmed = message.trim();
    let summary = trimmed
        .rsplit_once(" failed: ")
        .map(|(_, suffix)| suffix.trim())
        .unwrap_or(trimmed);
    summary.replace('\n', " ")
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

#[cfg(test)]
mod tests {
    use super::{
        LinkedWorktree, branch_name_hint, normalize_slug, parse_worktree_porcelain,
        repo_key_for_path, resolve_go_target, resolve_remove_target,
    };
    use pretty_assertions::{assert_eq, assert_ne};
    use std::path::{Path, PathBuf};

    fn managed_entry(path: &str, branch: Option<&str>) -> LinkedWorktree {
        LinkedWorktree {
            path: PathBuf::from(path),
            head: Some("0123456789abcdef".to_string()),
            branch: branch.map(str::to_string),
            bare: false,
            detached: branch.is_none(),
            prunable: None,
        }
    }

    #[test]
    fn repo_key_includes_basename_and_stable_hash() {
        let first = repo_key_for_path(Path::new("/tmp/a/repo"));
        let second = repo_key_for_path(Path::new("/tmp/b/repo"));
        assert!(first.starts_with("repo-"));
        assert!(second.starts_with("repo-"));
        assert_ne!(first, second);
        assert_eq!(first, repo_key_for_path(Path::new("/tmp/a/repo")));
    }

    #[test]
    fn normalize_slug_keeps_branch_safe_path_segment() {
        assert_eq!(normalize_slug("Topic One").expect("slug"), "topic-one");
        assert_eq!(normalize_slug("fix/foo_bar").expect("slug"), "fix-foo_bar");
        assert!(normalize_slug("!!!").is_err());
    }

    #[test]
    fn parse_worktree_porcelain_captures_branch_and_detached_entries() {
        let entries = parse_worktree_porcelain(
            "worktree /repo\nHEAD 111\nbranch refs/heads/main\n\nworktree /repo/wt\nHEAD 222\ndetached\n",
        );
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, Path::new("/repo"));
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert_eq!(entries[1].path, Path::new("/repo/wt"));
        assert!(entries[1].detached);
    }

    #[test]
    fn worktree_candidates_include_slugs_and_branches() {
        let entries = parse_worktree_porcelain(
            "worktree /repo/main\nHEAD 111\nbranch refs/heads/main\n\nworktree /repo/.worktrees/feat-x\nHEAD 222\nbranch refs/heads/feat/x\n\nworktree /repo/.worktrees/detached-wt\nHEAD 333\ndetached\n",
        );
        let candidates = super::worktree_candidates_from_entries(&entries);
        // Slugs are path basenames; branch names are stripped of `refs/heads/`.
        assert!(candidates.contains(&"main".to_string()));
        assert!(candidates.contains(&"feat-x".to_string()));
        assert!(candidates.contains(&"feat/x".to_string()));
        // Detached worktrees still contribute their slug (no branch).
        assert!(candidates.contains(&"detached-wt".to_string()));
        // Sorted + deduped: `main` is both a slug basename and a branch name but
        // appears once.
        assert_eq!(
            candidates.iter().filter(|c| c.as_str() == "main").count(),
            1
        );
    }

    #[test]
    fn resolve_remove_target_uses_managed_path_for_slug() {
        let layout = super::WorktreeLayout {
            agent_home: Path::new("/agent").to_path_buf(),
            worktree_root: Path::new("/agent/worktrees").to_path_buf(),
            repo_root: Path::new("/repo").to_path_buf(),
            repo_key: "repo-12345678".to_string(),
        };
        let target = resolve_remove_target("Topic One", &layout).expect("target");
        assert_eq!(
            target,
            Path::new("/agent/worktrees/repo-12345678/topic-one")
        );
    }

    #[test]
    fn branch_name_hint_points_to_slug_when_target_is_branch() {
        let entries = vec![managed_entry(
            "/agent/worktrees/repo-12345678/closeout-records-delivery",
            Some("docs/closeout-records-delivery"),
        )];
        let hint = branch_name_hint("docs/closeout-records-delivery", &entries).expect("hint");
        assert!(hint.contains("branch name"), "hint was: {hint}");
        assert!(
            hint.contains("closeout-records-delivery"),
            "hint was: {hint}"
        );
        assert!(
            hint.contains("/agent/worktrees/repo-12345678/closeout-records-delivery"),
            "hint was: {hint}"
        );
    }

    #[test]
    fn branch_name_hint_absent_when_target_matches_no_branch() {
        let entries = vec![managed_entry(
            "/agent/worktrees/repo-12345678/closeout-records-delivery",
            Some("docs/closeout-records-delivery"),
        )];
        assert!(branch_name_hint("docs/typo", &entries).is_none());
        assert!(branch_name_hint("closeout-records-delivery", &entries).is_none());
    }

    #[test]
    fn resolve_go_target_matches_branch_path_slug_and_basename() {
        let layout = super::WorktreeLayout {
            agent_home: Path::new("/agent").to_path_buf(),
            worktree_root: Path::new("/agent/worktrees").to_path_buf(),
            repo_root: Path::new("/repo").to_path_buf(),
            repo_key: "repo-12345678".to_string(),
        };
        let entries = vec![
            managed_entry("/repo", Some("main")),
            managed_entry(
                "/agent/worktrees/repo-12345678/topic-one",
                Some("feat/topic-one"),
            ),
        ];

        let by_branch =
            resolve_go_target("feat/topic-one", &layout, &entries).expect("branch match");
        assert_eq!(
            by_branch.path,
            Path::new("/agent/worktrees/repo-12345678/topic-one")
        );

        let by_slug = resolve_go_target("topic-one", &layout, &entries).expect("slug match");
        assert_eq!(
            by_slug.path,
            Path::new("/agent/worktrees/repo-12345678/topic-one")
        );

        let by_path = resolve_go_target("/repo", &layout, &entries).expect("path match");
        assert_eq!(by_path.path, Path::new("/repo"));

        let unknown = resolve_go_target("does-not-exist", &layout, &entries);
        assert!(unknown.is_err(), "unknown target should not resolve");
    }

    #[test]
    fn branch_name_hint_skips_detached_entries() {
        let entries = vec![managed_entry(
            "/agent/worktrees/repo-12345678/detached",
            None,
        )];
        assert!(branch_name_hint("anything", &entries).is_none());
    }
}

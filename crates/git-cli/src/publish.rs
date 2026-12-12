//! Governed remote surfaces: publish a feature branch, and adopt the remote's
//! default branch locally.
//!
//! Both operations are ordinary Git mutations that agent policy still has to
//! account for, and neither had an owner before. Raw `git push` cannot prove it
//! leaves the default branch alone, and raw `git merge --ff-only origin/main`
//! cannot prove it publishes nothing — so the delivery guard has to distrust
//! both on sight. These two commands make the safe cases provable:
//!
//! * [`run_push`] resolves one fully qualified refspec for the checked-out
//!   branch and refuses outright when that branch is the remote's default.
//! * [`run_sync_default`] only ever fast-forwards the local default branch to a
//!   commit that is already published, and refuses anything else.
//! * [`run_sync_branch`] only ever fast-forwards the checked-out, published
//!   non-default branch to its own remote-tracking ref.
//!
//! Every refusal is a typed envelope error, so a caller can tell "this is
//! forbidden" from "this could not be proven" without parsing prose.

use crate::commit_shared::{
    ensure_remote_head_cached, git_output, git_output_optional, git_status_success,
    git_stdout_trimmed, git_stdout_trimmed_optional,
};
use crate::worktree::{
    CliError, detect_format, emit_error, emit_success, ensure_inside_git_repo,
    linked_worktrees_by_branch, summarize_git_error, take_format, take_help,
};
use nils_common::cli_contract::OutputFormat;
use serde::Serialize;
use serde_json::json;

pub fn dispatch(cmd: &str, args: &[String]) -> Option<i32> {
    match cmd {
        "push" => Some(run_push(args)),
        "sync-default" => Some(run_sync_default(args)),
        "sync-branch" => Some(run_sync_branch(args)),
        _ => None,
    }
}

const DEFAULT_REMOTE: &str = "origin";
const PUSH_DEFAULT_HINT: &str = "pushing the default branch is a delivery decision, not a publish step; use \
     `forge-cli repo push-default` with the expected base and reason file when \
     direct-main delivery was explicitly authorized";

/// How the push fences overwriting a branch that already exists on the
/// remote.
#[derive(Debug)]
enum Lease {
    /// No lease flag: the push is an ordinary refspec push.
    None,
    /// The bare `--force-with-lease`: Git compares the remote against the
    /// local remote-tracking ref. A concurrent fetch that moves that ref
    /// silently moves the fence with it.
    Implicit,
    /// `--force-with-lease=<ref>:<sha>`: the caller declares the exact value
    /// the remote must hold. `<ref>` only names the caller's intent; the
    /// checked-out branch still chooses the destination.
    Explicit { ref_name: String, sha: String },
}

impl Lease {
    /// Whether the lease makes the push a forced push. Both lease forms are:
    /// Git needs `--force-with-lease` to admit a non-fast-forward at all.
    fn forced(&self) -> bool {
        !matches!(self, Lease::None)
    }

    /// The caller-declared expected remote value for the output contract:
    /// `Some` for the explicit form, `None` for the bare form and for no
    /// lease. The field is always present in the output, so this is the only
    /// place the two spellings can diverge.
    fn expected_remote_sha(&self) -> Option<String> {
        match self {
            Lease::Explicit { sha, .. } => Some(sha.clone()),
            Lease::Implicit | Lease::None => None,
        }
    }
}

#[derive(Debug)]
struct PushArgs {
    remote: String,
    lease: Lease,
    bootstrap: bool,
    dry_run: bool,
    format: OutputFormat,
}

#[derive(Debug)]
struct SyncArgs {
    remote: String,
    fetch: bool,
    dry_run: bool,
    format: OutputFormat,
}

#[derive(Debug, Serialize)]
struct PushOutput {
    branch: String,
    remote: String,
    remote_branch: String,
    refspec: String,
    head: String,
    /// `None` on a bootstrap publish: an empty remote has no default branch,
    /// and naming one would be a guess the caller could act on.
    default_branch: Option<String>,
    pushed: bool,
    dry_run: bool,
    created_remote_branch: bool,
    bootstrapped: bool,
    upstream: String,
    forced: bool,
    /// The caller-declared expected remote SHA of the explicit lease form.
    /// Always present: `null` for the bare form and for no lease, the
    /// normalized lowercase SHA for `--force-with-lease=<ref>:<sha>`,
    /// including on dry runs.
    expected_remote_sha: Option<String>,
}

#[derive(Debug, Serialize)]
struct SyncOutput {
    default_branch: String,
    remote: String,
    remote_ref: String,
    previous_head: String,
    new_head: String,
    strategy: &'static str,
    already_current: bool,
    fast_forward: bool,
    dry_run: bool,
    fetched: bool,
}

#[derive(Debug, Serialize)]
struct SyncBranchOutput {
    branch: String,
    remote: String,
    remote_ref: String,
    previous_head: String,
    new_head: String,
    strategy: &'static str,
    already_current: bool,
    fast_forward: bool,
    dry_run: bool,
    fetched: bool,
}

// ------------------------------------------------------------------ push

fn run_push(args: &[String]) -> i32 {
    let requested_format = detect_format(args);
    if take_help(args) {
        print_push_help();
        return 0;
    }
    let parsed = match parse_push_args(args) {
        Ok(parsed) => parsed,
        Err(err) => return emit_error("push", requested_format, err),
    };

    match push_branch(&parsed) {
        Ok(output) => emit_success("push", parsed.format, &output, || {
            if output.dry_run {
                format!(
                    "Would push {} -> {}/{}\nHead: {}",
                    output.branch,
                    output.remote,
                    output.remote_branch,
                    short(&output.head)
                )
            } else {
                format!(
                    "Pushed {} -> {}/{}\nHead: {}\nUpstream: {}",
                    output.branch,
                    output.remote,
                    output.remote_branch,
                    short(&output.head),
                    output.upstream
                )
            }
        }),
        Err(err) => emit_error("push", parsed.format, err),
    }
}

fn push_branch(args: &PushArgs) -> Result<PushOutput, CliError> {
    ensure_inside_git_repo()?;
    require_remote(&args.remote)?;

    let branch = current_branch().ok_or_else(|| {
        CliError::data("detached-head", "HEAD is not attached to a branch").with_hint(
            "check out the branch you want to publish; a detached HEAD has no branch to push",
        )
    })?;

    // The only way this command can touch the default branch is by being *on*
    // it, because the refspec below is pinned to the checked-out branch. So the
    // default branch is the single fact that has to be established before any
    // mutation, and failing to establish it is a refusal, not a warning.
    //
    // Publishing the first ref of an empty remote cannot move a default branch,
    // because there is none yet. That is the one case the resolution below can
    // never satisfy, and refusing it left a new repository with no governed way
    // to receive its first branch at all.
    if args.bootstrap {
        return bootstrap_branch(args, branch);
    }

    // The cached remote head is the only admissible source. A caller-supplied
    // name was accepted here once, guarded by a list of conventional default
    // names, but that guard only ever stopped the caller who answered
    // truthfully: naming any branch outside the list cleared the push. Now that
    // an empty remote has `--bootstrap` and a populated one can always answer
    // `git remote set-head <remote> --auto`, the assertion bought nothing that
    // was not either verifiable or already covered.
    let default_branch = match cached_default_branch(&args.remote) {
        Some(cached) => cached,
        None => {
            if let Some(err) = empty_remote_refusal(&args.remote) {
                return Err(err);
            }
            return Err(CliError::data(
                "default-branch-unresolved",
                format!(
                    "cannot resolve the default branch of remote '{}'",
                    args.remote
                ),
            )
            .with_hint(format!(
                "run `git remote set-head {} --auto` to cache it",
                args.remote
            )));
        }
    };

    if branch == default_branch {
        return Err(CliError::data(
            "refuse-default-branch",
            format!(
                "'{branch}' is the default branch of remote '{}'",
                args.remote
            ),
        )
        .with_hint(PUSH_DEFAULT_HINT)
        .with_details(json!({
            "branch": branch,
            "remote": args.remote,
            "default_branch": default_branch,
        })));
    }

    // The explicit lease's `<ref>` only declares what the caller means the
    // remote to hold; it never chooses the destination. Normalizing it
    // against the checked-out branch here — before any push, dry run, or
    // remote read — keeps a lease on one ref from sitting next to a push to
    // another.
    let lease_full_ref: Option<String> = match &args.lease {
        Lease::Explicit { ref_name, .. } => {
            let own_ref = format!("refs/heads/{branch}");
            if ref_name == &branch || ref_name == &own_ref {
                Some(own_ref)
            } else {
                return Err(CliError::data(
                    "lease-ref-mismatch",
                    format!(
                        "the lease ref '{ref_name}' does not name the checked-out branch '{branch}'"
                    ),
                )
                .with_hint(
                    "the lease ref must name the checked-out branch, either <branch> or \
                     refs/heads/<branch>; it declares the expected remote value, it never \
                     chooses the destination",
                )
                .with_details(json!({
                    "lease_ref": ref_name,
                    "branch": branch,
                })));
            }
        }
        Lease::Implicit | Lease::None => None,
    };

    let head = git_stdout_trimmed(&["rev-parse", "HEAD"]).map_err(|err| {
        CliError::runtime("head-unresolved", summarize_git_error(&err.to_string()))
    })?;

    let remote_ref = format!("refs/remotes/{}/{branch}", args.remote);
    let created_remote_branch =
        !git_status_success(&["show-ref", "--verify", "--quiet", &remote_ref]);

    // A fully qualified refspec removes every source of ambiguity that makes a
    // bare `git push` unclassifiable: `push.default`, `remote.pushDefault`,
    // configured push refspecs, and upstream inference all stop mattering.
    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
    let upstream = format!("{}/{branch}", args.remote);

    if args.dry_run {
        return Ok(PushOutput {
            branch,
            remote: args.remote.clone(),
            remote_branch: refspec
                .rsplit_once("refs/heads/")
                .map(|(_, name)| name.to_string())
                .unwrap_or_default(),
            refspec,
            head,
            default_branch: Some(default_branch),
            pushed: false,
            dry_run: true,
            created_remote_branch,
            bootstrapped: false,
            upstream,
            forced: args.lease.forced(),
            expected_remote_sha: args.lease.expected_remote_sha(),
        });
    }

    // The explicit lease argument is a formatted String that must outlive
    // `argv`; the bare form keeps the literal flag byte-for-byte.
    let explicit_lease_arg: Option<String> = match (&args.lease, lease_full_ref.as_deref()) {
        (Lease::Explicit { sha, .. }, Some(full_ref)) => {
            Some(format!("--force-with-lease={full_ref}:{sha}"))
        }
        _ => None,
    };
    let mut argv: Vec<&str> = vec!["push", "--quiet"];
    match &args.lease {
        Lease::Implicit => argv.push("--force-with-lease"),
        Lease::Explicit { .. } => argv.push(
            explicit_lease_arg
                .as_deref()
                .expect("the explicit lease argument is built above"),
        ),
        Lease::None => {}
    }
    // Set the upstream whenever it is not already this branch's own ref on this
    // remote. "Has an upstream" is not good enough: a branch created before
    // `worktree add` passed `--no-track` carries the *default* branch as its
    // upstream, and that is exactly the state worth repairing on publish.
    if !upstream_is_own_ref(&args.remote, &branch) {
        argv.push("--set-upstream");
    }
    argv.push(&args.remote);
    argv.push(&refspec);
    git_output(&argv).map_err(|err| {
        // A push can fail for reasons other than a stale lease — a hook,
        // authentication, or the network — so the mismatch attribution comes
        // from reading the remote after the rejection, never from parsing
        // git's prose. Only a confirmed difference becomes a lease refusal;
        // a remote that still holds the expected value, or an unreadable
        // remote, stays the generic push failure.
        if let Lease::Explicit { sha, .. } = &args.lease
            && let Some(full_ref) = lease_full_ref.as_deref()
            && let Some(observed) = remote_ref_sha(&args.remote, full_ref)
            && observed.as_deref() != Some(sha.as_str())
        {
            let message = match observed.as_deref() {
                Some(observed) => format!("remote {full_ref} is at {observed}, expected {sha}"),
                None => format!("remote {full_ref} is absent, expected {sha}"),
            };
            return CliError::data("lease-expected-mismatch", message)
                .with_hint(
                    "the remote branch no longer holds the expected value; \
                 re-review the new remote head before pushing again",
                )
                .with_details(json!({
                    "ref": full_ref,
                    "expected": sha,
                    "observed": observed,
                }));
        }
        CliError::runtime("git-push-failed", summarize_git_error(&err.to_string()))
    })?;
    ensure_pushed_upstream(&args.remote, &branch)?;

    Ok(PushOutput {
        remote_branch: branch.clone(),
        branch,
        remote: args.remote.clone(),
        refspec,
        head,
        default_branch: Some(default_branch),
        pushed: true,
        dry_run: false,
        created_remote_branch,
        bootstrapped: false,
        upstream,
        forced: args.lease.forced(),
        expected_remote_sha: args.lease.expected_remote_sha(),
    })
}

/// Whether the remote advertises no refs at all.
///
/// `None` means the question could not be answered — the remote was
/// unreachable, or Git failed for some other reason — and the caller must not
/// read that as either answer.
fn remote_has_no_refs(remote: &str) -> Option<bool> {
    // `ls-remote` is the only way to know: a fresh clone also has no
    // remote-tracking refs, so local state cannot tell an empty remote from an
    // unfetched one.
    let output = git_output_optional(&["ls-remote", "--quiet", remote])?;
    Some(String::from_utf8_lossy(&output.stdout).trim().is_empty())
}

/// The current value of `<full_ref>` on `remote`, read after a rejected push.
///
/// `Some(None)` proves the ref is absent; `None` means the remote could not
/// be read, which the caller must not read as either answer — it falls back
/// to the generic push failure instead. The value is read after the
/// rejection, so it is the remote's head now, not necessarily the head at
/// the moment of rejection.
///
/// `git ls-remote --exit-code` maps "no ref matched" to exit 2, which is the
/// only failure this reads as an answer; `git_output_optional` cannot tell
/// that apart from any other failure, so the exit status is inspected
/// directly here.
fn remote_ref_sha(remote: &str, full_ref: &str) -> Option<Option<String>> {
    let output =
        nils_common::git::run_output(&["ls-remote", "--exit-code", "--", remote, full_ref]).ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        let mut rows = stdout.lines().filter(|line| !line.trim().is_empty());
        let row = rows.next()?;
        if rows.next().is_some() {
            return None;
        }
        let mut fields = row.split('\t');
        let sha = fields.next()?.trim();
        if fields.next() != Some(full_ref) {
            return None;
        }
        Some(Some(sha.to_ascii_lowercase()))
    } else if output.status.code() == Some(2) && stdout.trim().is_empty() {
        Some(None)
    } else {
        None
    }
}

/// The refusal to raise when a push failed to resolve a default branch only
/// because the remote has none yet.
///
/// Returning the generic "cache the remote head" hint here would send the
/// caller to `git remote set-head --auto`, which cannot succeed against a
/// remote that has no HEAD to read.
fn empty_remote_refusal(remote: &str) -> Option<CliError> {
    if remote_has_no_refs(remote) != Some(true) {
        return None;
    }
    Some(
        CliError::data(
            "remote-has-no-branches",
            format!("remote '{remote}' has no branches yet, so it has no default branch"),
        )
        .with_hint(
            "pass `--bootstrap` to publish the checked-out branch as this \
             remote's first branch; caching the remote head cannot work until \
             one exists",
        ),
    )
}

/// Publish the checked-out branch as the first branch of an empty remote.
///
/// The safety argument is the emptiness itself, checked against the remote
/// rather than inferred from local state, so it does not depend on the branch
/// name or on any cached head.
///
/// The emptiness check and the push are two round trips, and a plain push would
/// not close the gap between them: if the remote gained this branch in between,
/// a plain push *fast-forwards* it rather than refusing, which is exactly the
/// default-branch write this command must never make. The push therefore
/// carries a create-only lease — `--force-with-lease=refs/heads/<branch>:` with
/// an empty expected value, which Git admits only when the ref does not exist.
/// It can create and can never overwrite, so the operation stays create-only
/// even under a concurrent writer.
fn bootstrap_branch(args: &PushArgs, branch: String) -> Result<PushOutput, CliError> {
    match remote_has_no_refs(&args.remote) {
        Some(true) => {}
        Some(false) => {
            return Err(CliError::data(
                "bootstrap-remote-not-empty",
                format!(
                    "remote '{}' already has refs, so this is not a bootstrap publish",
                    args.remote
                ),
            )
            .with_hint(
                "drop `--bootstrap`; the ordinary publish path proves the \
                 destination against the remote's default branch",
            ));
        }
        None => {
            return Err(CliError::runtime(
                "remote-unreadable",
                format!("cannot list the refs of remote '{}'", args.remote),
            )
            .with_hint(
                "`--bootstrap` publishes only against a remote proven empty, \
                 so an unreachable remote is refused",
            ));
        }
    }

    let head = git_stdout_trimmed(&["rev-parse", "HEAD"]).map_err(|err| {
        CliError::runtime("head-unresolved", summarize_git_error(&err.to_string()))
    })?;
    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
    let upstream = format!("{}/{branch}", args.remote);

    if args.dry_run {
        return Ok(PushOutput {
            remote_branch: branch.clone(),
            branch,
            remote: args.remote.clone(),
            refspec,
            head,
            default_branch: None,
            pushed: false,
            dry_run: true,
            created_remote_branch: true,
            bootstrapped: true,
            upstream,
            forced: false,
            // A bootstrap carries the create-only lease of its own, never a
            // caller-declared expected value.
            expected_remote_sha: None,
        });
    }

    let lease = create_only_lease(&branch);
    let mut argv: Vec<&str> = vec!["push", "--quiet", &lease];
    if !upstream_is_own_ref(&args.remote, &branch) {
        argv.push("--set-upstream");
    }
    argv.push(&args.remote);
    argv.push(&refspec);
    git_output(&argv).map_err(|err| {
        CliError::runtime("git-push-failed", summarize_git_error(&err.to_string()))
    })?;
    ensure_pushed_upstream(&args.remote, &branch)?;

    Ok(PushOutput {
        remote_branch: branch.clone(),
        branch,
        remote: args.remote.clone(),
        refspec,
        head,
        default_branch: None,
        pushed: true,
        dry_run: false,
        created_remote_branch: true,
        bootstrapped: true,
        upstream,
        // The lease can only create, never overwrite, so nothing was forced.
        forced: false,
        expected_remote_sha: None,
    })
}

/// A `--force-with-lease` whose expected value is empty, which Git admits only
/// when the named ref does not exist yet.
fn create_only_lease(branch: &str) -> String {
    format!("--force-with-lease=refs/heads/{branch}:")
}

// ---------------------------------------------------------- sync-default

fn run_sync_default(args: &[String]) -> i32 {
    let requested_format = detect_format(args);
    if take_help(args) {
        print_sync_help();
        return 0;
    }
    let parsed = match parse_sync_args(args) {
        Ok(parsed) => parsed,
        Err(err) => return emit_error("sync-default", requested_format, err),
    };

    let mut parsed = parsed;
    if parsed.dry_run {
        parsed.fetch = false;
    }
    match sync_default(&parsed) {
        Ok(output) => emit_success("sync-default", parsed.format, &output, || {
            let message = if output.already_current {
                format!(
                    "Already current: {} at {}",
                    output.default_branch,
                    short(&output.new_head)
                )
            } else if output.dry_run {
                format!(
                    "Would fast-forward {} {}..{} ({})",
                    output.default_branch,
                    short(&output.previous_head),
                    short(&output.new_head),
                    output.strategy
                )
            } else {
                format!(
                    "Fast-forwarded {} {}..{} ({})",
                    output.default_branch,
                    short(&output.previous_head),
                    short(&output.new_head),
                    output.strategy
                )
            };
            if output.dry_run {
                format!("{message}; compared {} (fetched=false)", output.remote_ref)
            } else {
                message
            }
        }),
        Err(err) => emit_error("sync-default", parsed.format, err),
    }
}

fn sync_default(args: &SyncArgs) -> Result<SyncOutput, CliError> {
    ensure_inside_git_repo()?;
    require_remote(&args.remote)?;

    if args.fetch {
        ensure_remote_head_cached(&args.remote);
    }
    let default_branch = cached_default_branch(&args.remote).ok_or_else(|| {
        CliError::data(
            "default-branch-unresolved",
            format!(
                "cannot resolve the default branch of remote '{}'",
                args.remote
            ),
        )
        .with_hint(format!(
            "run `git remote set-head {} --auto` to cache it",
            args.remote
        ))
    })?;

    let remote_ref = format!("refs/remotes/{}/{default_branch}", args.remote);
    let local_ref = format!("refs/heads/{default_branch}");

    if args.fetch {
        let refspec = format!("+refs/heads/{default_branch}:{remote_ref}");
        git_output(&["fetch", "--quiet", &args.remote, &refspec]).map_err(|err| {
            CliError::runtime("git-fetch-failed", summarize_git_error(&err.to_string()))
                .with_hint("pass `--no-fetch` to sync against the already-fetched remote ref")
        })?;
    }

    let previous_head = rev_parse_commit(&local_ref).ok_or_else(|| {
        CliError::data(
            "local-default-branch-missing",
            format!("the repository has no local branch '{default_branch}'"),
        )
    })?;
    let new_head = rev_parse_commit(&remote_ref).ok_or_else(|| {
        CliError::data(
            "remote-default-branch-missing",
            format!("'{remote_ref}' does not resolve to a commit"),
        )
        .with_hint(
            "fetch the remote default branch first, or run without `--no-fetch` or `--dry-run`",
        )
    })?;

    if previous_head == new_head {
        return Ok(SyncOutput {
            default_branch,
            remote: args.remote.clone(),
            remote_ref,
            previous_head: previous_head.clone(),
            new_head: previous_head,
            strategy: "noop",
            already_current: true,
            fast_forward: true,
            dry_run: args.dry_run,
            fetched: args.fetch,
        });
    }

    // This is the whole safety argument for the command: the local ref only ever
    // moves forward onto a commit that is already published, so nothing is
    // authored, nothing is overwritten, and `git reset --hard @{1}` undoes it.
    if !git_status_success(&["merge-base", "--is-ancestor", &previous_head, &new_head]) {
        return Err(CliError::data(
            "not-fast-forward",
            format!(
                "'{default_branch}' has diverged from '{remote_ref}'; adopting the \
                 remote head would discard local commits"
            ),
        )
        .with_hint(
            "the local default branch carries commits the remote does not have; \
             deliver or move them off the default branch first",
        )
        .with_details(json!({
            "local_head": previous_head,
            "remote_head": new_head,
        })));
    }

    let checked_out_here = current_branch().as_deref() == Some(default_branch.as_str());
    let strategy = if checked_out_here {
        "merge-ff-only"
    } else {
        if let Some(path) = worktree_holding(&default_branch)? {
            return Err(CliError::data(
                "default-branch-checked-out-elsewhere",
                format!("'{default_branch}' is checked out in another worktree: {path}"),
            )
            .with_hint("run `git-cli sync-default` from that worktree")
            .with_details(json!({ "worktree": path })));
        }
        "update-ref"
    };

    if args.dry_run {
        return Ok(SyncOutput {
            default_branch,
            remote: args.remote.clone(),
            remote_ref,
            previous_head,
            new_head,
            strategy,
            already_current: false,
            fast_forward: true,
            dry_run: true,
            fetched: args.fetch,
        });
    }

    match strategy {
        "merge-ff-only" => {
            require_clean_checkout()?;
            git_output(&["merge", "--ff-only", "--quiet", &remote_ref]).map_err(|err| {
                CliError::runtime("git-merge-failed", summarize_git_error(&err.to_string()))
            })?;
        }
        _ => {
            // Compare-and-swap on the old value, so a concurrent update loses
            // instead of being silently overwritten.
            git_output(&["update-ref", &local_ref, &new_head, &previous_head]).map_err(|err| {
                CliError::runtime(
                    "git-update-ref-failed",
                    summarize_git_error(&err.to_string()),
                )
            })?;
        }
    }

    Ok(SyncOutput {
        default_branch,
        remote: args.remote.clone(),
        remote_ref,
        previous_head,
        new_head,
        strategy,
        already_current: false,
        fast_forward: true,
        dry_run: false,
        fetched: args.fetch,
    })
}

// ----------------------------------------------------------- sync-branch

fn run_sync_branch(args: &[String]) -> i32 {
    let requested_format = detect_format(args);
    if take_help(args) {
        print_sync_branch_help();
        return 0;
    }
    let parsed = match parse_sync_args_for("sync-branch", args) {
        Ok(parsed) => parsed,
        Err(err) => return emit_error("sync-branch", requested_format, err),
    };

    match sync_branch(&parsed) {
        Ok(output) => emit_success("sync-branch", parsed.format, &output, || {
            if output.already_current {
                format!(
                    "Already current: {} at {}",
                    output.branch,
                    short(&output.new_head)
                )
            } else if output.dry_run {
                format!(
                    "Would fast-forward {} {}..{}",
                    output.branch,
                    short(&output.previous_head),
                    short(&output.new_head)
                )
            } else {
                format!(
                    "Fast-forwarded {} {}..{}",
                    output.branch,
                    short(&output.previous_head),
                    short(&output.new_head)
                )
            }
        }),
        Err(err) => emit_error("sync-branch", parsed.format, err),
    }
}

fn sync_branch(args: &SyncArgs) -> Result<SyncBranchOutput, CliError> {
    ensure_inside_git_repo()?;
    require_remote(&args.remote)?;

    let branch = current_branch().ok_or_else(|| {
        CliError::data("detached-head", "HEAD is not attached to a branch")
            .with_hint("check out the published non-default branch you want to synchronize")
    })?;
    let default_branch = cached_default_branch(&args.remote).ok_or_else(|| {
        CliError::data(
            "default-branch-unresolved",
            format!(
                "cannot prove '{branch}' is non-default because remote '{}' has no cached default branch",
                args.remote
            ),
        )
        .with_hint(format!(
            "run `git remote set-head {} --auto` to cache it",
            args.remote
        ))
    })?;
    if branch == default_branch {
        return Err(CliError::data(
            "refuse-default-branch",
            format!(
                "'{branch}' is the default branch of remote '{}'; use `git-cli sync-default`",
                args.remote
            ),
        ));
    }
    if !upstream_is_own_ref(&args.remote, &branch) {
        return Err(CliError::data(
            "branch-upstream-mismatch",
            format!(
                "'{branch}' does not track its own branch on remote '{}'",
                args.remote
            ),
        )
        .with_hint("publish or repair the branch upstream with `git-cli push` first"));
    }
    if !args.dry_run {
        require_clean_checkout()?;
    }

    let remote_ref = format!("refs/remotes/{}/{branch}", args.remote);
    if args.fetch {
        let refspec = format!("+refs/heads/{branch}:{remote_ref}");
        git_output(&["fetch", "--quiet", &args.remote, &refspec]).map_err(|err| {
            CliError::runtime("git-fetch-failed", summarize_git_error(&err.to_string()))
                .with_hint("pass `--no-fetch` to sync against the already-fetched remote ref")
        })?;
    }

    let previous_head = rev_parse_commit("HEAD")
        .ok_or_else(|| CliError::data("head-unresolved", "HEAD does not resolve to a commit"))?;
    let new_head = rev_parse_commit(&remote_ref).ok_or_else(|| {
        CliError::data(
            "remote-branch-missing",
            format!("'{remote_ref}' does not resolve to a commit"),
        )
        .with_hint("publish the branch first, or drop `--no-fetch`")
    })?;

    if previous_head == new_head {
        return Ok(SyncBranchOutput {
            branch,
            remote: args.remote.clone(),
            remote_ref,
            previous_head: previous_head.clone(),
            new_head: previous_head,
            strategy: "noop",
            already_current: true,
            fast_forward: true,
            dry_run: args.dry_run,
            fetched: args.fetch,
        });
    }
    if !git_status_success(&["merge-base", "--is-ancestor", &previous_head, &new_head]) {
        return Err(CliError::data(
            "not-fast-forward",
            format!(
                "'{branch}' has diverged from '{remote_ref}'; synchronizing would discard local commits"
            ),
        )
        .with_hint("deliver or move the local-only commits before synchronizing")
        .with_details(json!({
            "local_head": previous_head,
            "remote_head": new_head,
        })));
    }

    if !args.dry_run {
        git_output(&["merge", "--ff-only", "--quiet", &remote_ref]).map_err(|err| {
            CliError::runtime("git-merge-failed", summarize_git_error(&err.to_string()))
        })?;
    }

    Ok(SyncBranchOutput {
        branch,
        remote: args.remote.clone(),
        remote_ref,
        previous_head,
        new_head,
        strategy: "merge-ff-only",
        already_current: false,
        fast_forward: true,
        dry_run: args.dry_run,
        fetched: args.fetch,
    })
}

// ----------------------------------------------------------------- git

fn current_branch() -> Option<String> {
    git_stdout_trimmed_optional(&["symbolic-ref", "--quiet", "--short", "HEAD"])
}

/// Whether the branch's configured upstream is already its own ref on `remote`.
///
/// Read from config rather than `@{upstream}`, because the remote-tracking ref
/// does not exist yet on a first publish and would make the check fail for the
/// wrong reason.
fn upstream_is_own_ref(remote: &str, branch: &str) -> bool {
    let configured_remote =
        git_stdout_trimmed_optional(&["config", "--get", &format!("branch.{branch}.remote")]);
    let configured_merge =
        git_stdout_trimmed_optional(&["config", "--get", &format!("branch.{branch}.merge")]);
    configured_remote.as_deref() == Some(remote)
        && configured_merge.as_deref() == Some(format!("refs/heads/{branch}").as_str())
}

/// `push --set-upstream` writes branch config even when a single-branch clone's
/// fetch refspec cannot map the published branch to a remote-tracking ref.
/// Add only that branch, preserving the clone's bounded fetch scope.
fn ensure_pushed_upstream(remote: &str, branch: &str) -> Result<(), CliError> {
    if git_status_success(&["rev-parse", "--verify", &format!("{branch}@{{upstream}}")]) {
        return Ok(());
    }

    let tracking_error = |err: anyhow::Error| {
        CliError::runtime(
            "push-tracking-failed",
            format!(
                "branch was pushed, but upstream tracking could not be established: {}",
                summarize_git_error(&err.to_string())
            ),
        )
    };
    git_output(&["remote", "set-branches", "--add", remote, branch]).map_err(tracking_error)?;
    let refspec = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
    git_output(&["fetch", "--no-tags", remote, &refspec]).map_err(tracking_error)?;
    Ok(())
}

fn cached_default_branch(remote: &str) -> Option<String> {
    let cached = git_stdout_trimmed_optional(&[
        "symbolic-ref",
        "--quiet",
        "--short",
        &format!("refs/remotes/{remote}/HEAD"),
    ])?;
    cached
        .strip_prefix(&format!("{remote}/"))
        .map(str::to_string)
}

fn rev_parse_commit(reference: &str) -> Option<String> {
    git_stdout_trimmed_optional(&[
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("{reference}^{{commit}}"),
    ])
}

fn require_remote(remote: &str) -> Result<(), CliError> {
    if git_status_success(&["config", "--get", &format!("remote.{remote}.url")]) {
        return Ok(());
    }
    Err(
        CliError::data("unknown-remote", format!("no remote named '{remote}'"))
            .with_hint("pass `--remote <name>` to select a configured remote"),
    )
}

fn require_clean_checkout() -> Result<(), CliError> {
    let status =
        git_stdout_trimmed(&["status", "--porcelain", "--untracked-files=no"]).map_err(|err| {
            CliError::runtime("git-status-failed", summarize_git_error(&err.to_string()))
        })?;
    if status.trim().is_empty() {
        return Ok(());
    }
    Err(CliError::data(
        "dirty-checkout",
        "the checkout has staged or unstaged changes",
    )
    .with_hint("commit or stash the changes before moving the checked-out branch"))
}

/// Which other worktree, if any, holds `branch` checked out.
fn worktree_holding(branch: &str) -> Result<Option<String>, CliError> {
    let by_branch = linked_worktrees_by_branch()
        .map_err(|err| CliError::runtime("git-worktree-list-failed", err.to_string()))?;
    Ok(by_branch.get(branch).cloned())
}

fn short(sha: &str) -> String {
    sha.chars().take(12).collect()
}

// ----------------------------------------------------------------- args

fn parse_push_args(args: &[String]) -> Result<PushArgs, CliError> {
    let mut rest: Vec<String> = args.to_vec();
    let format = take_format(&mut rest)?;
    let mut remote = DEFAULT_REMOTE.to_string();
    let mut lease = Lease::None;
    let mut bootstrap = false;
    let mut dry_run = false;

    let mut index = 0usize;
    while index < rest.len() {
        match rest[index].as_str() {
            "--remote" => {
                remote = take_value(&rest, index, "--remote")?;
                index += 2;
            }
            value if value.starts_with("--remote=") => {
                remote = value.trim_start_matches("--remote=").to_string();
                index += 1;
            }
            "--force-with-lease" => {
                if !matches!(lease, Lease::None) {
                    return Err(lease_conflict_error());
                }
                lease = Lease::Implicit;
                index += 1;
            }
            value if value.starts_with("--force-with-lease=") => {
                if !matches!(lease, Lease::None) {
                    return Err(lease_conflict_error());
                }
                lease = explicit_lease(value.trim_start_matches("--force-with-lease="))?;
                index += 1;
            }
            "--bootstrap" => {
                bootstrap = true;
                index += 1;
            }
            "--dry-run" => {
                dry_run = true;
                index += 1;
            }
            other => {
                return Err(CliError::usage(
                    "unknown-argument",
                    format!("unknown argument: {other}"),
                )
                .with_hint("run `git-cli push --help` for the accepted flags"));
            }
        }
    }

    if remote.is_empty() {
        return Err(CliError::usage(
            "missing-remote",
            "--remote requires a value",
        ));
    }
    // A bootstrap publish creates the remote's first ref and has no prior value
    // to lease against, so a caller-supplied force is a contradiction rather
    // than a no-op. Both lease forms contradict it the same way.
    if bootstrap && !matches!(lease, Lease::None) {
        return Err(CliError::usage(
            "bootstrap-conflicting-flag",
            "--bootstrap cannot be combined with --force-with-lease",
        )
        .with_hint(
            "a bootstrap publish only ever creates a ref, so there is \
             nothing to force; drop `--force-with-lease`",
        ));
    }

    Ok(PushArgs {
        remote,
        bootstrap,
        lease,
        dry_run,
        format,
    })
}

/// The two `--force-with-lease` forms are alternatives, not a sequence: one
/// pins the push to the remote-tracking ref, the other to a caller-declared
/// value. Passing both, in either order, or the same form twice, is a
/// contradiction; nothing is first-wins or last-wins.
fn lease_conflict_error() -> CliError {
    CliError::usage(
        "lease-conflicting-flag",
        "--force-with-lease was passed more than once with conflicting forms",
    )
    .with_hint(
        "pass either the bare --force-with-lease or one \
         --force-with-lease=<ref>:<expected-sha>, never both",
    )
}

/// Parse the text after `--force-with-lease=` into an explicit lease. Branch
/// names cannot contain `:`, so the last `:` separates the ref from the
/// expected SHA.
fn explicit_lease(value: &str) -> Result<Lease, CliError> {
    let (ref_name, sha) = value.rsplit_once(':').ok_or_else(|| {
        CliError::usage(
            "lease-missing-expected",
            format!("--force-with-lease={value} is missing the expected SHA"),
        )
        .with_hint(
            "the explicit form is --force-with-lease=<ref>:<expected-sha>, for \
             example --force-with-lease=feat/topic:0123456789abcdef0123456789abcdef01234567 \
             (a full 40-hex SHA); a lease without an expected value is not supported",
        )
    })?;
    if ref_name.is_empty() {
        return Err(CliError::usage(
            "lease-ref-invalid",
            "--force-with-lease=<ref>:<expected-sha> needs a non-empty <ref>",
        )
        .with_hint(
            "the <ref> must name the checked-out branch, either <branch> or \
             refs/heads/<branch>",
        ));
    }
    if !is_object_id(sha) {
        return Err(CliError::usage(
            "lease-sha-invalid",
            format!(
                "the expected value '{sha}' is not a full 40- or 64-character hexadecimal object id"
            ),
        )
        .with_hint(
            "an abbreviated SHA is ambiguous locally and may not exist on the \
             remote; pass the full object id of the expected remote head",
        ));
    }
    Ok(Lease::Explicit {
        ref_name: ref_name.to_string(),
        sha: sha.to_ascii_lowercase(),
    })
}

/// The same object-id shape the worktree removal eligibility check requires:
/// a full 40- or 64-character hex string. Git would try to resolve an
/// abbreviated lease value locally, which is ambiguous and may not exist.
fn is_object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn parse_sync_args(args: &[String]) -> Result<SyncArgs, CliError> {
    parse_sync_args_for("sync-default", args)
}

fn parse_sync_args_for(command: &str, args: &[String]) -> Result<SyncArgs, CliError> {
    let mut rest: Vec<String> = args.to_vec();
    let format = take_format(&mut rest)?;
    let mut remote = DEFAULT_REMOTE.to_string();
    let mut fetch = true;
    let mut dry_run = false;

    let mut index = 0usize;
    while index < rest.len() {
        match rest[index].as_str() {
            "--remote" => {
                remote = take_value(&rest, index, "--remote")?;
                index += 2;
            }
            value if value.starts_with("--remote=") => {
                remote = value.trim_start_matches("--remote=").to_string();
                index += 1;
            }
            "--no-fetch" => {
                fetch = false;
                index += 1;
            }
            "--dry-run" => {
                dry_run = true;
                index += 1;
            }
            other => {
                return Err(CliError::usage(
                    "unknown-argument",
                    format!("unknown argument: {other}"),
                )
                .with_hint(format!(
                    "run `git-cli {command} --help` for the accepted flags"
                )));
            }
        }
    }

    if remote.is_empty() {
        return Err(CliError::usage(
            "missing-remote",
            "--remote requires a value",
        ));
    }

    Ok(SyncArgs {
        remote,
        fetch,
        dry_run,
        format,
    })
}

fn take_value(args: &[String], index: usize, flag: &str) -> Result<String, CliError> {
    args.get(index + 1)
        .cloned()
        .ok_or_else(|| CliError::usage("missing-value", format!("{flag} requires a value")))
}

fn print_push_help() {
    println!(
        "Usage: git-cli push [--remote <name>] [--bootstrap] [--force-with-lease[=<ref>:<expected-sha>]] [--dry-run] [--format text|json]"
    );
    println!("  Publish the checked-out branch to its own branch on <remote> (default: origin).");
    println!("  Refuses the remote's default branch; that is `forge-cli repo push-default`'s job.");
    println!("  Sets the upstream on first publish, so the branch tracks its own ref.");
    println!("  --bootstrap publishes the first branch of a remote proven to have no refs at all.");
    println!(
        "  --force-with-lease=<ref>:<expected-sha> overwrites only if the remote branch is exactly <expected-sha>; <ref> must name the checked-out branch."
    );
    println!(
        "  Example: git-cli push --force-with-lease=feat/topic:0123456789abcdef0123456789abcdef01234567"
    );
}

fn print_sync_help() {
    println!(
        "Usage: git-cli sync-default [--remote <name>] [--no-fetch] [--dry-run] [--format text|json]"
    );
    println!("  Fast-forward the local default branch to its remote-tracking ref.");
    println!(
        "  Refuses anything that is not a pure fast-forward onto an already-published commit."
    );
    println!("  Moves the ref directly when no worktree holds the default branch checked out.");
    println!(
        "  --dry-run skips fetch and previews the cached ref; fetch first for a fresh preview."
    );
    println!(
        "  --no-fetch syncs against the already-fetched remote ref instead of contacting the remote."
    );
}

fn print_sync_branch_help() {
    println!(
        "Usage: git-cli sync-branch [--remote <name>] [--no-fetch] [--dry-run] [--format text|json]"
    );
    println!("  Fast-forward the checked-out non-default branch to its own remote-tracking ref.");
    println!("  Refuses detached, default, untracked, dirty, or diverged branches.");
    println!(
        "  --no-fetch syncs against the already-fetched remote ref instead of contacting the remote."
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The empty expected value is the whole point: Git admits the push only
    /// when the ref does not exist, so a bootstrap can create and can never
    /// overwrite. A plain push would fast-forward an existing branch instead,
    /// which is the one write this command must never make.
    #[test]
    fn bootstrap_lease_is_create_only() {
        assert_eq!(
            create_only_lease("main"),
            "--force-with-lease=refs/heads/main:"
        );
        assert_eq!(
            create_only_lease("feat/topic"),
            "--force-with-lease=refs/heads/feat/topic:"
        );
    }

    #[test]
    fn push_args_default_to_origin_and_no_mutation_modifiers() {
        let parsed = parse_push_args(&[]).expect("parse");
        assert_eq!(parsed.remote, "origin");
        assert!(matches!(parsed.lease, Lease::None));
        assert!(!parsed.dry_run);
        assert!(!parsed.bootstrap);
    }

    /// The explicit form is accepted in both ref spellings, normalizes the
    /// SHA to lowercase, and admits a full 64-hex value. The parsed ref only
    /// declares intent; `push_branch` is what pins the destination.
    #[test]
    fn push_args_accept_explicit_lease() {
        let parsed = parse_push_args(&[
            "--force-with-lease=feat/topic:0123456789ABCDEF0123456789ABCDEF01234567".to_string(),
        ])
        .expect("parse");
        assert!(parsed.lease.forced());
        match parsed.lease {
            Lease::Explicit { ref_name, sha } => {
                assert_eq!(ref_name, "feat/topic");
                assert_eq!(sha, "0123456789abcdef0123456789abcdef01234567");
            }
            other => panic!("expected an explicit lease, got {other:?}"),
        }

        let parsed = parse_push_args(&[
            "--force-with-lease=refs/heads/feat/topic:0123456789abcdef0123456789abcdef01234567"
                .to_string(),
        ])
        .expect("parse");
        match parsed.lease {
            Lease::Explicit { ref_name, sha } => {
                assert_eq!(ref_name, "refs/heads/feat/topic");
                assert_eq!(sha, "0123456789abcdef0123456789abcdef01234567");
            }
            other => panic!("expected an explicit lease, got {other:?}"),
        }

        let hex64 = "0123456789abcdef".repeat(4);
        let parsed =
            parse_push_args(&[format!("--force-with-lease=feat/topic:{hex64}")]).expect("parse");
        match parsed.lease {
            Lease::Explicit { sha, .. } => assert_eq!(sha, hex64),
            other => panic!("expected an explicit lease, got {other:?}"),
        }
    }

    /// The bare form stays the implicit lease: the same literal flag, `forced`
    /// true, and no caller-declared expected value.
    #[test]
    fn push_args_bare_lease_is_implicit() {
        let parsed = parse_push_args(&["--force-with-lease".to_string()]).expect("parse");
        assert!(matches!(parsed.lease, Lease::Implicit));
        assert!(parsed.lease.forced());
        assert_eq!(parsed.lease.expected_remote_sha(), None);
    }

    #[test]
    fn push_args_accept_inline_and_separated_values() {
        let inline = parse_push_args(&["--remote=upstream".into()]).expect("parse inline");
        assert_eq!(inline.remote, "upstream");

        let separated =
            parse_push_args(&["--remote".into(), "upstream".into()]).expect("parse separated");
        assert_eq!(separated.remote, "upstream");
    }

    /// The flag is gone, so it must be rejected like any other unknown word
    /// rather than silently ignored.
    #[test]
    fn push_args_reject_the_removed_expect_default_flag() {
        for argv in [
            vec!["--expect-default".to_string(), "trunk".to_string()],
            vec!["--expect-default=trunk".to_string()],
        ] {
            let err = parse_push_args(&argv).expect_err("reject");
            assert_eq!(err.code, "unknown-argument", "argv: {argv:?}");
        }
    }

    #[test]
    fn push_args_reject_unknown_flags() {
        let err = parse_push_args(&["--force".into()]).expect_err("reject");
        assert_eq!(err.code, "unknown-argument");
    }

    /// Every malformed explicit lease is refused with its own usage code
    /// before any network call. Until the explicit form exists, each of
    /// these collapses into `unknown-argument`.
    #[test]
    fn push_args_reject_malformed_lease() {
        let cases = [
            (
                vec!["--force-with-lease=feat/topic".to_string()],
                "lease-missing-expected",
            ),
            (
                vec!["--force-with-lease=feat/topic:".to_string()],
                "lease-sha-invalid",
            ),
            (
                vec!["--force-with-lease=feat/topic:abc123".to_string()],
                "lease-sha-invalid",
            ),
            (
                vec![
                    "--force-with-lease=feat/topic:0123456789abcdef0123456789abcdef0123456g"
                        .to_string(),
                ],
                "lease-sha-invalid",
            ),
            (
                vec!["--force-with-lease=:0123456789abcdef0123456789abcdef01234567".to_string()],
                "lease-ref-invalid",
            ),
        ];
        for (argv, expected) in cases {
            let err = parse_push_args(&argv).expect_err("reject");
            assert_eq!(err.code, expected, "argv: {argv:?}");
        }
    }

    /// The two lease forms are alternatives, not a sequence, and neither
    /// accompanies `--bootstrap`. Nothing is first-wins or last-wins.
    #[test]
    fn push_args_reject_conflicting_leases() {
        let explicit =
            "--force-with-lease=feat/topic:0123456789abcdef0123456789abcdef01234567".to_string();
        let cases = [
            (
                vec!["--force-with-lease".to_string(), explicit.clone()],
                "lease-conflicting-flag",
            ),
            (
                vec![explicit.clone(), "--force-with-lease".to_string()],
                "lease-conflicting-flag",
            ),
            (
                vec![explicit.clone(), explicit.clone()],
                "lease-conflicting-flag",
            ),
            (
                vec!["--bootstrap".to_string(), explicit],
                "bootstrap-conflicting-flag",
            ),
        ];
        for (argv, expected) in cases {
            let err = parse_push_args(&argv).expect_err("reject");
            assert_eq!(err.code, expected, "argv: {argv:?}");
        }
    }

    #[test]
    fn sync_args_fetch_by_default_and_honor_no_fetch() {
        assert!(parse_sync_args(&[]).expect("parse").fetch);
        assert!(
            !parse_sync_args(&["--no-fetch".into()])
                .expect("parse")
                .fetch
        );
    }
}

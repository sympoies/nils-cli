//! Object-backed worktree preservation; the real index is never the snapshot index.
use super::{
    CliError, Fence, eligibility::Predicates, git, git_error_reason, in_phase, lease, probe,
    probe_failure, refused,
};
mod signing;

use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs,
    io::{Read, Write},
    os::unix::{io::AsRawFd, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::worktree) struct Omission {
    pub(in crate::worktree) path: String,
    pub(in crate::worktree) bytes: u64,
}

/// Bound on the ignored-path listing embedded in the receipt and the snapshot
/// metadata, so the record stays far under the bounded-read limit that reads
/// it back. The aggregate ignored count and byte total are always recorded in
/// full; only the enumerated paths are truncated.
const IGNORED_LISTING_LIMIT: usize = 128;

#[derive(Serialize, Deserialize)]
struct Metadata {
    schema: String,
    path: PathBuf,
    branch: Option<String>,
    head: String,
    operations: Vec<String>,
    utc: String,
    omissions: Vec<Omission>,
    #[serde(default)]
    backup_bytes: u64,
    #[serde(default)]
    backup_max_bytes: u64,
    #[serde(default)]
    backup_omitted_bytes: u64,
    #[serde(default)]
    ignored_files: Vec<Omission>,
    #[serde(default)]
    ignored_bytes: u64,
    #[serde(default)]
    ignored_file_count: u64,
    #[serde(default)]
    ignored_files_truncated: bool,
    /// True when the ignored inventory could not be read, so the counts above
    /// describe nothing rather than "no ignored files". Old records predate
    /// this field and deserialize with the false default.
    #[serde(default)]
    ignored_inventory_unavailable: bool,
}

#[derive(Default)]
pub(in crate::worktree) struct Receipt {
    pub(in crate::worktree) reference: Option<String>,
    pub(in crate::worktree) reasons: Vec<String>,
    pub(in crate::worktree) bytes: u64,
    pub(in crate::worktree) omitted_bytes: u64,
    pub(in crate::worktree) omissions: Vec<Omission>,
    pub(in crate::worktree) ignored_files: Vec<Omission>,
    pub(in crate::worktree) ignored_bytes: u64,
    pub(in crate::worktree) ignored_file_count: u64,
    pub(in crate::worktree) ignored_files_truncated: bool,
    pub(in crate::worktree) ignored_inventory_unavailable: bool,
    pub(in crate::worktree) max_bytes: u64,
    pub(in crate::worktree) warnings: Vec<String>,
    pub(in crate::worktree) retention: String,
}

fn failure(message: &str) -> CliError {
    refused("removal-backup-failed", message)
        .with_hint("Target retained; inspect the reported cause, resolve it, and retry")
}

fn worker_hint(error: &CliError) -> Option<&str> {
    error.details.as_deref()?.get("cause")?;
    error.hint.as_deref()
}

fn caused_failure(message: &str, cause: CliError) -> CliError {
    let reason = cause
        .details
        .as_deref()
        .and_then(|details| details["reason"].as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let hint = if let Some(hint) = worker_hint(&cause) {
        hint
    } else if reason.contains("identity") {
        "Target retained; configure a valid Git author and committer identity, then retry"
    } else if reason.contains("signing") {
        "Target retained; repair the configured Git signing setup, then retry"
    } else if reason.contains("storage is full") {
        "Target retained; free repository storage, then retry"
    } else if reason.contains("access denied") {
        "Target retained; restore repository write access, then retry"
    } else if reason.contains("reference conflict") {
        "Target retained; resolve the Git reference conflict, then retry"
    } else {
        "Target retained; inspect the reported cause, resolve it, and retry"
    };
    let mut error = failure(message);
    error = error.with_hint(hint);
    error.details = cause
        .details
        .or_else(|| Some(Box::new(json!({"reason": cause.message}))));
    error
}

fn io_failure(message: &str, cause: std::io::Error) -> CliError {
    failure(message).with_details(json!({"reason": format!("local I/O error: {:?}", cause.kind())}))
}

fn indexed(target: &Path, index: &Path, args: &[&str]) -> Result<String, CliError> {
    let mut command = Command::new("git");
    command.args(args).current_dir(target);
    lease::sanitize_git_environment(&mut command);
    command.env("GIT_INDEX_FILE", index);
    let output = lease::removal_probe(&mut command)
        .map_err(|error| probe_failure(failure("bounded snapshot operation failed"), &error))?;
    if !output.status.success() {
        return Err(failure("snapshot index operation failed")
            .with_details(json!({"reason":git_error_reason(&output)})));
    }
    String::from_utf8(output.stdout)
        .map(|s| s.trim().to_owned())
        .map_err(|_| failure("snapshot output unreadable"))
}

fn config(target: &Path, key: &str) -> Option<String> {
    git(target, &["config", "--get", key]).ok()
}

fn nul_paths(output: &[u8]) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(std::ffi::OsString::from_vec(path.to_vec())))
        .collect()
}

/// Read-only NUL-separated inventory. Probe errors and Git failures keep the
/// existing bounded diagnostics; the raw bytes preserve non-UTF-8 paths, which
/// the trimming string helper would corrupt.
fn inventory(target: &Path, args: &[&str], context: &str) -> Result<Vec<u8>, CliError> {
    let output = probe("git", args, target)
        .map_err(|error| caused_failure(&format!("{context} unavailable"), error))?;
    if !output.status.success() {
        return Err(failure(&format!("{context} failed"))
            .with_details(json!({"reason": git_error_reason(&output)})));
    }
    Ok(output.stdout)
}

/// Stream the staged index and stop at the first gitlink entry.
///
/// The aggregate-limited probe cannot read this listing: a large repository's
/// stage output exceeds its 8 MiB bound, and buffering the whole index would
/// refuse removal in exactly the repositories the gitlink check must protect.
/// The scan is bounded by a deadline and a per-record cap instead of a byte
/// count, and every failure fails closed.
fn index_has_gitlink(target: &Path) -> Result<bool, CliError> {
    const DEADLINE: Duration = Duration::from_secs(15);
    const CHUNK: usize = 64 * 1024;
    const MAX_RECORD: usize = 1024 * 1024;

    let mut command = Command::new("git");
    command
        .args(["ls-files", "--stage", "-z"])
        .current_dir(target)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    lease::sanitize_git_environment(&mut command);
    command
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "");
    // The child leads its own process group: killing the group reaps every
    // descendant that inherited the output pipes, so a holder cannot stall
    // the scan past its deadline. A direct-child kill would not.
    command.process_group(0);
    let mut child = command
        .spawn()
        .map_err(|error| io_failure("index inventory unavailable", error))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    // Drain stderr concurrently: a failing Git can fill the pipe buffer and
    // deadlock a sequential reader. The buffer crosses a channel so every
    // wait for the drain stays bounded by the scan deadline; dropping the
    // handle detaches the thread, which a holder may keep running past them.
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stderr
            .take(u64::try_from(MAX_RECORD).unwrap_or(u64::MAX))
            .read_to_end(&mut buffer);
        let _ = stderr_tx.send(buffer);
    });
    let deadline = Instant::now() + DEADLINE;
    let mut carry: Vec<u8> = Vec::new();
    let mut chunk = [0u8; CHUNK];
    let scan = 'scan: loop {
        let now = Instant::now();
        if now >= deadline {
            kill_scan_group(&mut child);
            let _ = child.wait();
            let _ = join_stderr_drain(&stderr_rx, deadline);
            return Err(failure("index inventory unavailable")
                .with_details(json!({"reason": "index scan deadline exceeded"})));
        }
        let remaining = deadline
            .saturating_duration_since(now)
            .as_millis()
            .min(i32::MAX as u128) as libc::c_int;
        let mut poll_fd = libc::pollfd {
            fd: stdout.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // A non-positive result (deadline lapse or interruption) loops back to
        // the deadline check, so a silent child still fails closed in time.
        if unsafe { libc::poll(&mut poll_fd, 1, remaining) } <= 0 {
            continue;
        }
        match stdout.read(&mut chunk) {
            Ok(0) => {
                // End of input: an unterminated remainder would be a record
                // the separator never closed; it still gets the gitlink check.
                break 'scan Ok(carry.starts_with(b"160000 "));
            }
            Ok(read) => {
                carry.extend_from_slice(&chunk[..read]);
                // Consume complete records from a moving offset and compact
                // once; draining per record would be quadratic in a chunk.
                let mut start = 0;
                while let Some(offset) = carry[start..].iter().position(|byte| *byte == 0) {
                    let position = start + offset;
                    if carry[start..position].starts_with(b"160000 ") {
                        break 'scan Ok(true);
                    }
                    start = position + 1;
                }
                if start > 0 {
                    carry.drain(..start);
                }
                if carry.len() > MAX_RECORD {
                    break 'scan Err(failure("index inventory unavailable").with_details(
                        json!({"reason": "index record exceeded the streaming scan bound"}),
                    ));
                }
            }
            Err(error) => break 'scan Err(io_failure("index inventory unavailable", error)),
        }
    };
    match scan {
        Ok(true) => {
            kill_scan_group(&mut child);
            let _ = child.wait();
            let _ = join_stderr_drain(&stderr_rx, deadline);
            Ok(true)
        }
        Ok(false) => {
            // EOF without a gitlink: the exit status decides, so a failing Git
            // cannot masquerade as a clean index.
            let status = child
                .wait()
                .map_err(|error| io_failure("index inventory unavailable", error))?;
            if !status.success() {
                let stderr = join_stderr_drain(&stderr_rx, deadline);
                return Err(failure("index inventory failed").with_details(json!({
                    "reason": git_error_reason(&Output {
                        status,
                        stdout: Vec::new(),
                        stderr,
                    })
                })));
            }
            // Success abandons the drain thread: its stderr is unused, and a
            // descendant still holding the pipe must not extend the removal.
            Ok(false)
        }
        Err(error) => {
            kill_scan_group(&mut child);
            let _ = child.wait();
            let _ = join_stderr_drain(&stderr_rx, deadline);
            Err(error)
        }
    }
}

/// Kill the scan child's whole process group. The child leads the group, so
/// this reaps the descendants that inherited the output pipes; a
/// direct-child kill would leave them holding the streams — and with them
/// the removal's deadline and lifecycle lock.
fn kill_scan_group(child: &mut Child) {
    let pid = child.id() as libc::pid_t;
    let _ = unsafe { libc::kill(-pid, libc::SIGKILL) };
}

/// Collect the stderr drain's buffer, bounded by the scan deadline. A holder
/// that outlives the deadline is abandoned: at worst the failure detail loses
/// the stderr text, and the scan itself stays fail-closed.
fn join_stderr_drain(rx: &std::sync::mpsc::Receiver<Vec<u8>>, deadline: Instant) -> Vec<u8> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    rx.recv_timeout(remaining).unwrap_or_default()
}

/// Candidate refs for a cheap ancestry pre-check. A candidate may only
/// conclude "reachable" when the full scan would list it, so every candidate
/// must sit under the scanned namespaces; lookups that fail are skipped.
fn reachability_candidates(target: &Path, fence: &Fence) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    let mut push = |candidate: String| {
        let scanned = candidate.starts_with("refs/heads/")
            || candidate.starts_with("refs/tags/")
            || candidate.starts_with("refs/remotes/");
        if scanned && !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    };
    if let Some(branch) = &fence.removed_branch {
        push(format!("refs/heads/{branch}"));
    }
    if let Ok(reference) = git(
        target,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
    ) && reference.starts_with("refs/remotes/")
    {
        push(reference.clone());
        if let Some(name) = reference.strip_prefix("refs/remotes/origin/") {
            push(format!("refs/heads/{name}"));
        }
    }
    if let Some(branch) = &fence.removed_branch
        && let Ok(reference) = git(
            target,
            &[
                "rev-parse",
                "--symbolic-full-name",
                &format!("{branch}@{{upstream}}"),
            ],
        )
        && (reference.starts_with("refs/remotes/") || reference.starts_with("refs/heads/"))
    {
        push(reference);
    }
    candidates
}

/// True only when Git proves `head` is an ancestor of `reference`. A failed
/// probe, a non-zero exit or an unresolvable reference all answer "no" and
/// fall through to the full scan.
fn ancestor_of(target: &Path, head: &str, reference: &str) -> bool {
    probe(
        "git",
        &[
            "--no-replace-objects",
            "merge-base",
            "--is-ancestor",
            head,
            &format!("{reference}^{{commit}}"),
        ],
        target,
    )
    .is_ok_and(|output| output.status.success())
}

fn cheap_reachable(target: &Path, fence: &Fence) -> bool {
    reachability_candidates(target, fence)
        .iter()
        .any(|reference| ancestor_of(target, &fence.removed_head, reference))
}

fn probe_timeout(error: &CliError) -> bool {
    error
        .details
        .as_deref()
        .and_then(|details| details["reason"].as_str())
        .is_some_and(|reason| reason == lease::DirtyCheckoutErrorKind::Timeout.code())
}

/// Best-effort ref inventory for the timeout diagnostic. Listing refs without
/// `--contains` stays cheap even in repositories with many refs.
fn ref_count(target: &Path) -> Option<usize> {
    let references = git(
        target,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads",
            "refs/tags",
            "refs/remotes",
        ],
    )
    .ok()?;
    Some(references.lines().count())
}

/// A slow-but-valid full scan must not look like a missing HEAD: a probe
/// timeout gets its own reason plus a best-effort ref count. Every other
/// failure keeps the existing unavailable reporting.
fn reachability_failure(cause: CliError, ref_count: Option<usize>) -> CliError {
    if !probe_timeout(&cause) {
        return caused_failure("HEAD reachability unavailable", cause);
    }
    let details = match ref_count {
        Some(count) => json!({"reason": "reachability-timeout", "ref_count": count}),
        None => json!({"reason": "reachability-timeout"}),
    };
    failure("HEAD reachability check timed out")
        .with_hint(
            "Target retained; prune merged or stale refs, or retry once the repository is quieter",
        )
        .with_details(details)
}

pub(in crate::worktree) fn capture(
    target: &Path,
    fence: &mut Fence,
    acknowledge: bool,
    eligibility: &Predicates,
) -> Result<Receipt, CliError> {
    // Fail closed on every gitlink: a submodule's Git directory lives under
    // the target and removal deletes it, so refs that exist only inside the
    // submodule would be lost even when the parent worktree records nothing
    // unique. Proving a submodule holds nothing unique is not attempted. The
    // scan streams the index: a large repository's stage listing exceeds the
    // bounded probe, and refusing there would break removal entirely.
    if index_has_gitlink(target)? {
        return Err(failure(
            "snapshot does not preserve nested repositories or submodules",
        ));
    }
    let mut receipt = Receipt {
        max_bytes: 50 * 1024 * 1024,
        ..Receipt::default()
    };
    if let Some(value) = config(target, "worktree.backupMaxBytes") {
        match value.parse::<u64>() {
            Ok(bytes) => receipt.max_bytes = bytes,
            Err(_) => receipt
                .warnings
                .push("invalid worktree.backupMaxBytes; using 50 MiB".into()),
        }
    }
    let (retention, _) = retention(target, &mut receipt.warnings);
    receipt.retention = retention;
    // Ref ancestry includes all local branches, tags and cached remote refs;
    // an unpublished branch already keeps a clean HEAD reachable. Cheap
    // merge-base checks against the branch, the cached origin default and the
    // branch upstream prove the same fact in milliseconds; the full scan is
    // the fallback when no candidate does.
    let reachable: Result<bool, CliError> = if cheap_reachable(target, fence) {
        Ok(true)
    } else {
        git(
            target,
            &[
                "for-each-ref",
                "--contains",
                &fence.removed_head,
                "--format=%(refname)",
                "refs/heads",
                "refs/tags",
                "refs/remotes",
            ],
        )
        .map(|references| !references.is_empty())
    };
    // Classify the content removal would discard. Tracked files that differ
    // from HEAD and untracked non-ignored files are the only unique content;
    // ignored files are regenerable and are only listed in the record.
    // Renames stay off so a rename reports its two plain paths instead of a
    // pair needing special parsing; the deleted side has no worktree content.
    let modified = inventory(
        target,
        &[
            "--no-optional-locks",
            "-c",
            "diff.renames=false",
            "diff",
            "--ignore-submodules=none",
            "--name-only",
            "-z",
            "HEAD",
        ],
        "working tree inventory",
    );
    let untracked = inventory(
        target,
        &["ls-files", "--others", "--exclude-standard", "-z"],
        "working tree inventory",
    );
    // Recheck against current state after the read-only backup inventory and
    // before writing snapshot objects or releasing the checkout lease.
    eligibility
        .verify(target, fence)
        .map_err(|error| in_phase(error, "fence", "none"))?;
    let reachable = reachable.map_err(|error| {
        let count = probe_timeout(&error).then(|| ref_count(target)).flatten();
        reachability_failure(error, count)
    })?;
    let modified = modified?;
    let untracked = untracked?;
    if !modified.is_empty() || !untracked.is_empty() {
        receipt.reasons.push("dirty-or-untracked".into());
        receipt
            .warnings
            .push("dirty and non-ignored untracked files preserved".into());
    }
    if !fence.operations.is_empty() {
        receipt.reasons.push("git-operation".into());
    }
    if !reachable {
        receipt.reasons.push("unreachable-head".into());
    }
    if receipt.reasons.is_empty() {
        return Ok(receipt);
    }
    // Ignored files are listed by name and size in the record. They are
    // regenerable: never copied, never counted toward the cap, and never
    // subject to acknowledgment. The inventory is best-effort — a probe
    // overflow, timeout or Git failure degrades to a warning instead of
    // refusing removal — and the enumerated list is bounded so the snapshot
    // metadata stays far under the bounded-read limit that reads it back.
    let ignored = match inventory(
        target,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
        ],
        "ignored file inventory",
    ) {
        Ok(output) => output,
        Err(_) => {
            // The durable record must not read as "no ignored files" when the
            // inventory merely could not be read; the flag says so explicitly.
            receipt.ignored_inventory_unavailable = true;
            receipt
                .warnings
                .push("ignored file inventory unavailable; ignored files are not listed".into());
            Vec::new()
        }
    };
    let mut ignored_bytes = 0u64;
    let mut ignored_bytes_saturated = false;
    for path in nul_paths(&ignored) {
        let metadata = match fs::symlink_metadata(target.join(&path)) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                receipt.warnings.push(format!(
                    "ignored file metadata unavailable: {}",
                    path.display()
                ));
                continue;
            }
        };
        if metadata.is_file() || metadata.file_type().is_symlink() {
            receipt.ignored_file_count += 1;
            match ignored_bytes.checked_add(metadata.len()) {
                Some(total) => ignored_bytes = total,
                None => {
                    ignored_bytes = u64::MAX;
                    ignored_bytes_saturated = true;
                }
            }
            // Non-UTF-8 names render lossily: an ignored listing must never
            // refuse removal, and the replacement characters keep the
            // snapshot metadata valid UTF-8 for the bounded readers.
            receipt.ignored_files.push(Omission {
                path: path.to_string_lossy().into_owned(),
                bytes: metadata.len(),
            });
        }
    }
    receipt
        .ignored_files
        .sort_by(|left, right| left.path.cmp(&right.path));
    receipt.ignored_bytes = ignored_bytes;
    receipt.ignored_files_truncated = receipt.ignored_files.len() > IGNORED_LISTING_LIMIT;
    if receipt.ignored_files_truncated {
        receipt.ignored_files.truncate(IGNORED_LISTING_LIMIT);
    }
    if receipt.ignored_file_count > 0 {
        receipt.warnings.push(
            "ignored files are listed only; ignored content is regenerable and is not preserved"
                .into(),
        );
    }
    if receipt.ignored_files_truncated {
        receipt.warnings.push(format!(
            "ignored listing truncated: the first {} of {} ignored paths are listed",
            IGNORED_LISTING_LIMIT, receipt.ignored_file_count
        ));
    }
    if ignored_bytes_saturated {
        receipt
            .warnings
            .push("ignored size total saturated; the reported byte total is a lower bound".into());
    }

    // Only unique content counts toward the cap: tracked modifications and
    // untracked non-ignored files. Unchanged tracked content stays preserved
    // through HEAD and is not inventoried here.
    let mut paths = nul_paths(&modified);
    paths.extend(nul_paths(&untracked));
    paths.sort();
    paths.dedup();
    let mut files = Vec::new();
    for path in paths {
        let metadata = match fs::symlink_metadata(target.join(&path)) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(io_failure("snapshot file metadata unavailable", error)),
        };
        if metadata.is_file() || metadata.file_type().is_symlink() {
            files.push((path, metadata.len()));
        } else if metadata.is_dir() {
            return Err(failure(
                "snapshot does not preserve nested repositories or submodules",
            ));
        }
    }
    files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    files.dedup_by(|a, b| a.0 == b.0);
    let total = files
        .iter()
        .try_fold(0u64, |total, (_, bytes)| total.checked_add(*bytes))
        .ok_or_else(|| failure("snapshot size overflow"))?;
    receipt.bytes = total;
    for (path, bytes) in files {
        if receipt.bytes <= receipt.max_bytes {
            break;
        }
        receipt.bytes -= bytes;
        receipt.omitted_bytes += bytes;
        receipt.omissions.push(Omission {
            path: path
                .to_str()
                .ok_or_else(|| failure("oversize snapshot path is not UTF-8"))?
                .to_owned(),
            bytes,
        });
    }
    if !receipt.omissions.is_empty() {
        receipt
            .warnings
            .push("backup size cap omits listed paths; ignored files are never preserved".into());
        if !acknowledge {
            return Err(refused("removal-backup-acknowledgment-required", "backup exceeds size cap; explicit omission acknowledgment required")
                .with_hint("Review backup_omissions; retry with --acknowledge-backup-omissions only if those files are disposable")
                .with_details(json!({"backup_max_bytes":receipt.max_bytes,"backup_bytes":receipt.bytes,"backup_omitted_bytes":receipt.omitted_bytes,"backup_omissions":receipt.omissions,"warnings":receipt.warnings})));
        }
    }
    let temporary = tempfile::tempdir()
        .map_err(|error| io_failure("snapshot temporary directory unavailable", error))?;
    let index = temporary.path().join("index");
    indexed(target, &index, &["read-tree", &fence.removed_head])?;
    let pathspecs = temporary.path().join("pathspecs");
    let mut pathspec_file = fs::File::create(&pathspecs)
        .map_err(|error| io_failure("snapshot pathspec file unavailable", error))?;
    pathspec_file
        .write_all(b".\0")
        .map_err(|error| io_failure("snapshot pathspec file unavailable", error))?;
    for omission in &receipt.omissions {
        pathspec_file
            .write_all(b":(exclude,literal)")
            .and_then(|()| pathspec_file.write_all(omission.path.as_bytes()))
            .and_then(|()| pathspec_file.write_all(&[0]))
            .map_err(|error| io_failure("snapshot pathspec file unavailable", error))?;
    }
    let pathspec_arg = format!("--pathspec-from-file={}", pathspecs.display());
    indexed(
        target,
        &index,
        &["add", "-A", &pathspec_arg, "--pathspec-file-nul"],
    )?;
    // Excluded tracked paths retain HEAD content; excluded untracked paths
    // never enter the index. Omitting an edit must not invent a deletion.
    let tree = indexed(target, &index, &["write-tree"])?;
    let utc = time::OffsetDateTime::now_utc();
    let formatted = utc
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| failure("snapshot UTC unavailable"))?;
    let metadata = Metadata {
        schema: "git-cli.worktree-backup.v1".into(),
        path: target.to_path_buf(),
        branch: fence.removed_branch.clone(),
        head: fence.removed_head.clone(),
        operations: fence.operations.clone(),
        utc: formatted,
        omissions: receipt.omissions.clone(),
        backup_bytes: receipt.bytes,
        backup_max_bytes: receipt.max_bytes,
        backup_omitted_bytes: receipt.omitted_bytes,
        ignored_files: receipt.ignored_files.clone(),
        ignored_bytes: receipt.ignored_bytes,
        ignored_file_count: receipt.ignored_file_count,
        ignored_files_truncated: receipt.ignored_files_truncated,
        ignored_inventory_unavailable: receipt.ignored_inventory_unavailable,
    };
    let message =
        serde_json::to_string(&metadata).map_err(|_| failure("snapshot metadata unavailable"))?;
    let message_file = temporary.path().join("message");
    fs::write(&message_file, &message)
        .map_err(|error| io_failure("snapshot metadata file unavailable", error))?;
    let mut args = vec![
        "commit-tree",
        &tree,
        "-p",
        &fence.removed_head,
        "-F",
        message_file
            .to_str()
            .ok_or_else(|| failure("snapshot metadata path unreadable"))?,
    ];
    if git(target, &["config", "--bool", "--get", "commit.gpgsign"])
        .is_ok_and(|value| value == "true")
    {
        args.push("-S");
    }
    let commit = signing::commit(target, &args)?;
    let slug = target
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| failure("snapshot slug unreadable"))?;
    let reference = format!(
        "refs/worktree-backup/{slug}/{}",
        metadata.utc.replace([':', '.'], "-")
    );
    // Create only: a concurrent snapshot cannot overwrite an existing backup.
    let zero = "0".repeat(commit.len());
    git(target, &["update-ref", &reference, &commit, &zero])
        .map_err(|error| caused_failure("snapshot reference could not be written", error))?;
    receipt.reference = Some(reference);
    Ok(receipt)
}

#[derive(Serialize)]
pub(in crate::worktree) struct RestoreOutput {
    pub(in crate::worktree) path: String,
    pub(in crate::worktree) branch: Option<String>,
    pub(in crate::worktree) backup_ref: String,
    pub(in crate::worktree) parent: String,
}

pub(in crate::worktree) fn restore(
    repo: &Path,
    reference: &str,
    path: Option<&Path>,
) -> Result<RestoreOutput, CliError> {
    if !reference.starts_with("refs/worktree-backup/")
        || !probe("git", &["check-ref-format", reference], repo)?
            .status
            .success()
    {
        return Err(CliError::usage(
            "invalid-backup-ref",
            "restore requires a refs/worktree-backup reference",
        ));
    }
    let message = git(repo, &["show", "-s", "--format=%B", reference])?;
    let metadata: Metadata =
        serde_json::from_str(&message).map_err(|_| failure("backup metadata malformed"))?;
    let parent = git(repo, &["rev-parse", "--verify", &format!("{reference}^")])?;
    if metadata.schema != "git-cli.worktree-backup.v1"
        || metadata.head != parent
        || !metadata.path.is_absolute()
    {
        return Err(failure("backup identity malformed"));
    }
    let target = path.unwrap_or(&metadata.path);
    if target.exists() {
        return Err(CliError::data(
            "worktree-path-exists",
            "restore path already exists",
        ));
    }
    let branch = metadata.branch.filter(|branch| {
        git(
            repo,
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        )
        .is_ok_and(|oid| oid == parent)
    });
    let target_str = target
        .to_str()
        .ok_or_else(|| failure("restore path unreadable"))?;
    let mut args = vec!["worktree", "add"];
    if branch.is_none() {
        args.push("--detach");
    }
    args.extend(["--", target_str, branch.as_deref().unwrap_or(&parent)]);
    git(repo, &args)?;
    let temporary =
        tempfile::tempdir().map_err(|error| io_failure("restore index unavailable", error))?;
    let index = temporary.path().join("index");
    indexed(target, &index, &["read-tree", &parent])?;
    indexed(target, &index, &["read-tree", "--reset", "-u", reference])?;
    Ok(RestoreOutput {
        path: target_str.into(),
        branch,
        backup_ref: reference.into(),
        parent,
    })
}

fn retention(target: &Path, warnings: &mut Vec<String>) -> (String, Option<time::Duration>) {
    let value = config(target, "worktree.backupRetention").unwrap_or_else(|| "30d".into());
    if value == "keep" {
        return (value, None);
    }
    if let Some(seconds) = nils_common::env::parse_duration_seconds(&value)
        .and_then(|seconds| i64::try_from(seconds).ok())
    {
        return (value, Some(time::Duration::seconds(seconds)));
    }
    warnings.push("invalid worktree.backupRetention; backups kept".into());
    ("keep".into(), None)
}

#[derive(Serialize)]
pub(in crate::worktree) struct ExpiryOutput {
    pub(in crate::worktree) expired_refs: Vec<String>,
    pub(in crate::worktree) dry_run: bool,
    retention: String,
    log_path: Option<String>,
    warnings: Vec<String>,
}

pub(in crate::worktree) fn expire(
    repo: &Path,
    dry_run: bool,
    older_than: Option<&str>,
) -> Result<ExpiryOutput, CliError> {
    use std::io::Write;
    use std::os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let mut warnings = Vec::new();
    let (retention, age) = if let Some(value) = older_than {
        let seconds = nils_common::env::parse_duration_seconds(value)
            .and_then(|s| i64::try_from(s).ok())
            .ok_or_else(|| {
                CliError::usage(
                    "invalid-duration",
                    "--older-than requires a positive duration such as 30d, 1h or 60s",
                )
            })?;
        (value.to_owned(), Some(time::Duration::seconds(seconds)))
    } else {
        retention(repo, &mut warnings)
    };
    let mut result = ExpiryOutput {
        expired_refs: Vec::new(),
        dry_run,
        retention,
        log_path: None,
        warnings,
    };
    let Some(age) = age else { return Ok(result) };
    let now = time::OffsetDateTime::now_utc();
    let rows = git(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/worktree-backup/",
        ],
    )?;
    let mut candidates = Vec::new();
    for row in rows.lines() {
        let Some((reference, oid)) = row.split_once(' ') else {
            continue;
        };
        let metadata = git(repo, &["show", "-s", "--format=%B", reference])
            .ok()
            .and_then(|message| serde_json::from_str::<Metadata>(&message).ok());
        let Some(metadata) =
            metadata.filter(|metadata| metadata.schema == "git-cli.worktree-backup.v1")
        else {
            result
                .warnings
                .push(format!("backup metadata unavailable; retained {reference}"));
            continue;
        };
        let Ok(created) = time::OffsetDateTime::parse(
            &metadata.utc,
            &time::format_description::well_known::Rfc3339,
        ) else {
            result
                .warnings
                .push(format!("backup time invalid; retained {reference}"));
            continue;
        };
        if now - created >= age {
            candidates.push((reference.to_owned(), oid.to_owned()));
        }
    }
    if dry_run {
        result.expired_refs = candidates.into_iter().map(|row| row.0).collect();
        return Ok(result);
    }
    if candidates.is_empty() {
        return Ok(result);
    }
    let common = git(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let directory = Path::new(&common).join("logs");
    fs::create_dir_all(&directory)
        .map_err(|_| failure("backup expiry log directory unavailable"))?;
    let path = directory.join("worktree-backup-expiry.jsonl");
    let mut log = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .map_err(|_| failure("backup expiry log unavailable; references retained"))?;
    let identity = log
        .metadata()
        .map_err(|_| failure("backup expiry log identity unavailable"))?;
    if !identity.is_file()
        || identity.uid() != unsafe { libc::geteuid() }
        || identity.nlink() != 1
        || identity.mode() & 0o077 != 0
        || unsafe { libc::flock(log.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0
    {
        return Err(failure(
            "backup expiry log is busy or untrusted; references retained",
        ));
    }
    result.log_path = Some(path.to_string_lossy().into_owned());
    let utc = now
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| failure("expiry UTC unavailable"))?;
    for (reference, oid) in candidates {
        // Persist intent before deletion. A crash leaves a reconcilable log;
        // compare-and-delete never removes a ref replaced since the inventory.
        let record = |state: &str| json!({"schema":"git-cli.worktree-backup-expiry.v1","utc":utc,"backup_ref":reference,"oid":oid,"retention":result.retention,"state":state});
        writeln!(log, "{}", record("pending"))
            .and_then(|_| log.sync_all())
            .map_err(|_| failure("expiry intent could not be logged; reference retained"))?;
        let deleted = git(repo, &["update-ref", "-d", &reference, &oid]);
        writeln!(
            log,
            "{}",
            record(if deleted.is_ok() {
                "expired"
            } else {
                "retained"
            })
        )
        .and_then(|_| log.sync_all())
        .map_err(|_| failure("expiry result log failed; consult pending log entry"))?;
        match deleted {
            Ok(_) => result.expired_refs.push(reference),
            Err(_) => result.warnings.push(format!(
                "backup changed or could not be expired: {reference}"
            )),
        }
    }
    Ok(result)
}

#[derive(Serialize)]
pub(in crate::worktree) struct BackupEntry {
    backup_ref: String,
    commit: String,
    #[serde(flatten)]
    metadata: Metadata,
}

#[derive(Serialize)]
pub(in crate::worktree) struct ListOutput {
    pub(in crate::worktree) backups: Vec<BackupEntry>,
    retention: String,
    warnings: Vec<String>,
}

pub(in crate::worktree) fn list(repo: &Path) -> Result<ListOutput, CliError> {
    let mut warnings = Vec::new();
    let (retention, _) = retention(repo, &mut warnings);
    let rows = git(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/worktree-backup/",
        ],
    )?;
    let mut backups = Vec::new();
    for row in rows.lines() {
        let Some((reference, oid)) = row.split_once(' ') else {
            continue;
        };
        let metadata = git(repo, &["show", "-s", "--format=%B", reference])
            .ok()
            .and_then(|text| serde_json::from_str::<Metadata>(&text).ok());
        match metadata.filter(|metadata| metadata.schema == "git-cli.worktree-backup.v1") {
            Some(metadata) => backups.push(BackupEntry {
                backup_ref: reference.to_owned(),
                commit: oid.to_owned(),
                metadata,
            }),
            None => warnings.push(format!("backup metadata unavailable: {reference}")),
        }
    }
    Ok(ListOutput {
        backups,
        retention,
        warnings,
    })
}

impl ListOutput {
    pub(in crate::worktree) fn render_text(&self) -> String {
        let mut lines = vec![format!("Backup retention: {}", self.retention)];
        lines.extend(self.backups.iter().map(|entry| {
            format!(
                "{}: {} bytes, {}",
                entry.backup_ref, entry.metadata.backup_bytes, entry.metadata.utc
            )
        }));
        lines.extend(
            self.warnings
                .iter()
                .map(|warning| format!("Warning: {warning}")),
        );
        lines.join("\n")
    }
}

impl ExpiryOutput {
    pub(in crate::worktree) fn render_text(&self) -> String {
        let mut lines = vec![format!(
            "{} backup references {}",
            self.expired_refs.len(),
            if self.dry_run {
                "would expire"
            } else {
                "expired"
            }
        )];
        lines.extend(self.expired_refs.iter().cloned());
        if let Some(path) = &self.log_path {
            lines.push(format!("Expiry log: {path}"));
        }
        lines.extend(
            self.warnings
                .iter()
                .map(|warning| format!("Warning: {warning}")),
        );
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn probe_cause(reason: &str) -> CliError {
        refused(
            "removal-proof-unavailable",
            "bounded local probe could not complete",
        )
        .with_details(json!({"reason": reason}))
    }

    #[test]
    fn reachability_timeout_reports_distinct_reason_with_ref_count() {
        let error = reachability_failure(
            probe_cause(lease::DirtyCheckoutErrorKind::Timeout.code()),
            Some(15800),
        );
        assert_eq!(error.code, "removal-backup-failed");
        assert_eq!(&*error.message, "HEAD reachability check timed out");
        let details = error.details.as_deref().expect("timeout details");
        assert_eq!(details["reason"], "reachability-timeout");
        assert_eq!(details["ref_count"], 15800);
    }

    #[test]
    fn reachability_timeout_omits_unknown_ref_count() {
        let error = reachability_failure(
            probe_cause(lease::DirtyCheckoutErrorKind::Timeout.code()),
            None,
        );
        assert_eq!(error.code, "removal-backup-failed");
        let details = error.details.as_deref().expect("timeout details");
        assert_eq!(details["reason"], "reachability-timeout");
        assert!(details.get("ref_count").is_none());
    }

    #[test]
    fn non_timeout_scan_failure_keeps_unavailable_reporting() {
        let error = reachability_failure(
            probe_cause("unrecognized Git diagnostic withheld (exit status: 128)"),
            Some(3),
        );
        assert_eq!(&*error.message, "HEAD reachability unavailable");
        let details = error.details.as_deref().expect("cause details");
        assert_eq!(
            details["reason"],
            "unrecognized Git diagnostic withheld (exit status: 128)"
        );
        assert!(details.get("ref_count").is_none());
    }
}

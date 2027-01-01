//! A failed removal proof or destructive child must leave the target intact,
//! registered and retryable, and the error must say whether it mutated files.
use super::{RemovalFixture, git, parse_json};
use nils_test_support::cmd::run_with;
use nils_test_support::hermetic;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn real_git() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("git on PATH")
}

/// Install a `git` shim that passes through except for one injected fault.
fn inject(fixture: &RemovalFixture, fault: &str) {
    fixture.probes.write_exe(
        "git",
        &format!(
            "#!/bin/sh\nfor last; do :; done\ncase \"$*\" in\n{fault}\nesac\nexec {} \"$@\"\n",
            real_git().display()
        ),
    );
}

fn clear_fault(fixture: &RemovalFixture) {
    fs::remove_file(fixture.probes.path().join("git")).unwrap();
}

struct Manifest {
    index: String,
    status: String,
    files: Vec<(PathBuf, Option<Vec<u8>>)>,
}

fn manifest(target: &Path) -> Manifest {
    let tracked = git(
        target,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    );
    let mut files: Vec<_> = tracked
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(|path| (PathBuf::from(path), fs::read(target.join(path)).ok()))
        .collect();
    files.sort();
    Manifest {
        index: git(target, &["ls-files", "-s"]),
        status: git(
            target,
            &["status", "--porcelain=v1", "--untracked-files=all"],
        ),
        files,
    }
}

fn registered(fixture: &RemovalFixture) -> bool {
    git(fixture.repo.path(), &["worktree", "list", "--porcelain"]).contains(&fixture.target)
}

fn dirty(target: &Path) {
    fs::write(target.join("README.md"), b"changed\0tracked\n").unwrap();
    fs::write(target.join("new.bin"), b"new\0untracked\xff").unwrap();
}

fn retried_ok(fixture: &RemovalFixture) {
    clear_fault(fixture);
    let retry = fixture.remove("safe");
    assert_eq!(retry.code, 0, "{}", retry.stdout_text());
    assert!(!Path::new(&fixture.target).exists());
}

fn error_of(fixture: &RemovalFixture) -> Value {
    error_of_with(fixture, &[])
}

fn error_of_with(fixture: &RemovalFixture, extra: &[&str]) -> Value {
    let mut args = vec!["worktree", "remove", "safe"];
    args.extend(extra);
    args.extend(["--format", "json"]);
    let result = run_with(
        &fixture.harness.git_cli_bin(),
        &args,
        &fixture.options(fixture.repo.path()),
    );
    assert_ne!(result.code, 0, "{}", result.stdout_text());
    parse_json(&result)["error"].clone()
}

#[test]
fn proof_failure_reports_phase_without_mutation_and_retries() {
    let fixture = RemovalFixture::new();
    let target = Path::new(&fixture.target);
    dirty(target);
    let before = manifest(target);
    // Fault the backup inventory's tracked-modification diff, a call unique
    // to the backup capture, before any destructive step.
    inject(
        &fixture,
        "*\"diff.renames=false\"*) echo 'fatal: injected' >&2; exit 128 ;;",
    );
    let error = error_of(&fixture);
    assert_eq!(error["code"], "removal-backup-failed");
    assert_eq!(error["details"]["phase"], "backup");
    assert_eq!(error["details"]["worktree_mutation"], "none");
    assert!(registered(&fixture));
    assert_eq!(manifest(target).files, before.files);
    assert_eq!(manifest(target).index, before.index);
    retried_ok(&fixture);
}

#[test]
fn ignored_inventory_failure_warns_and_never_blocks_removal() {
    let fixture = RemovalFixture::new();
    let target = Path::new(&fixture.target);
    fs::write(target.join(".gitignore"), "build/\n").unwrap();
    fs::create_dir(target.join("build")).unwrap();
    fs::write(target.join("build/artifact.bin"), vec![b'a'; 64]).unwrap();
    fs::write(target.join("note.txt"), "preserve-me\n").unwrap();
    // The ignored inventory is best-effort: a probe overflow, timeout or Git
    // failure there degrades to a warning, because ignored content is
    // regenerable and must never refuse a removal on its own.
    inject(
        &fixture,
        "*\"--ignored\"*) echo 'fatal: injected' >&2; exit 128 ;;",
    );
    let result = fixture.remove("safe");
    assert_eq!(result.code, 0, "{}", result.stdout_text());
    let receipt = parse_json(&result);
    assert!(
        receipt["data"]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|warning| warning.contains("ignored file inventory unavailable"))),
        "the degraded listing must be explained: {}",
        result.stdout_text()
    );
    assert!(
        receipt["data"]["backup_ignored_files"]
            .as_array()
            .unwrap()
            .is_empty(),
        "an unavailable inventory lists nothing: {}",
        result.stdout_text()
    );
    // The unique content is still preserved and restorable.
    let backup = receipt["data"]["backup_ref"].as_str().unwrap().to_owned();
    // The durable record must not read as "no ignored files" when the
    // inventory merely degraded: it flags the unavailable inventory.
    let message = git(fixture.repo.path(), &["show", "-s", "--format=%B", &backup]);
    let record: Value = serde_json::from_str(message.trim()).unwrap();
    assert_eq!(
        record["ignored_inventory_unavailable"].as_bool(),
        Some(true),
        "the record must not read as no ignored files: {}",
        message
    );
    let restored = fixture.restore(&backup, None);
    assert_eq!(restored.code, 0, "{}", restored.stdout_text());
    assert_eq!(fs::read(target.join("note.txt")).unwrap(), b"preserve-me\n");
}

#[test]
fn destructive_timeout_restores_only_missing_snapshot_entries() {
    let fixture = RemovalFixture::new();
    let target = Path::new(&fixture.target);
    fs::write(target.join("gone.txt"), "gone\n").unwrap();
    fs::write(target.join("kept.txt"), "kept\n").unwrap();
    fixture.commit();
    dirty(target);
    fs::remove_file(target.join("gone.txt")).unwrap();
    let before = manifest(target);
    // The real incident: the destructive child deletes content, then outlives
    // the 15s bounded runner and is killed mid-removal. An entry rewritten
    // after the snapshot must survive the recovery untouched.
    inject(
        &fixture,
        "*\"worktree remove\"*) find \"$last\" -mindepth 1 -maxdepth 1 ! -name .git ! -name README.md ! -type d -delete; echo 'edited after snapshot' > \"$last/README.md\"; sleep 60 ;;",
    );
    let error = error_of(&fixture);
    assert!(registered(&fixture));
    let after = manifest(target);
    assert_eq!(after.index, before.index);
    assert!(!target.join("gone.txt").exists());
    let mut expected = before.files;
    for (path, bytes) in &mut expected {
        if path == Path::new("README.md") {
            *bytes = Some(b"edited after snapshot\n".to_vec());
        }
    }
    assert_eq!(after.files, expected);
    assert_eq!(error["code"], "removal-remove-incomplete");
    assert_eq!(error["details"]["phase"], "remove");
    assert_eq!(error["details"]["worktree_mutation"], "started");
    assert_eq!(error["details"]["recovery"], "restored");
    assert!(error["details"]["backup_ref"].is_string());
    retried_ok(&fixture);
}

#[test]
fn destructive_failure_restores_clean_tree_and_git_pointer() {
    let fixture = RemovalFixture::new();
    let target = Path::new(&fixture.target);
    let before = manifest(target);
    inject(
        &fixture,
        "*\"worktree remove\"*) find \"$last\" -mindepth 1 -maxdepth 1 ! -type d -delete; exit 1 ;;",
    );
    let error = error_of(&fixture);
    assert!(registered(&fixture));
    assert!(target.join("README.md").is_file() && target.join(".git").is_file());
    assert_eq!(manifest(target).files, before.files);
    assert_eq!(manifest(target).index, before.index);
    assert!(manifest(target).status.is_empty());
    assert_eq!(error["code"], "removal-remove-incomplete");
    assert_eq!(error["details"]["phase"], "remove");
    assert_eq!(error["details"]["worktree_mutation"], "started");
    assert_eq!(error["details"]["recovery"], "restored");
    retried_ok(&fixture);
}

/// The retry's deletion runs under the maximum accepted probe budget so its
/// outcome is independent of runner speed, like the large-index regressions
/// in the parent module.
const RETRY_PROBE_BUDGET: (&str, &str) = ("NILS_GIT_CLI_REMOVAL_PROBE_TIMEOUT_SECONDS", "600");

/// Reproduces the state reported in #5591 by injection: a
/// several-thousand-file tree whose deletion outlives the bounded budget on
/// a loaded, slow file system, and whose restoration's own materialization
/// then outlives the same shared budget. Afterwards either every tracked
/// file is back or the worktree is fully removed; the half-removed state is
/// not acceptable.
#[test]
fn destructive_timeout_on_large_tree_restores_every_tracked_file() {
    let fixture = RemovalFixture::new();
    let target = Path::new(&fixture.target);
    for directory in 0..30 {
        let parent = target.join(format!("dir-{directory:02}"));
        fs::create_dir(&parent).unwrap();
        for index in 0..100 {
            fs::write(
                parent.join(format!("file-{index:04}.txt")),
                format!("content {directory}-{index}\n"),
            )
            .unwrap();
        }
    }
    fixture.commit();
    let before = manifest(target);
    assert!(
        before.files.len() > 3_000,
        "premise: the tree must hold several thousand tracked files"
    );
    // A slow file system: the destructive child deletes everything and
    // outlives the bounded budget, and the restoration's materialization is
    // slow as well.
    inject(
        &fixture,
        "*\"worktree remove\"*) find \"$last\" -mindepth 1 -delete; sleep 60 ;;\n*\"restore\"*) sleep 20 ;;",
    );
    let error = error_of(&fixture);
    let after = manifest(target);
    assert_eq!(
        after.files, before.files,
        "every tracked file must be back or the worktree fully removed"
    );
    assert_eq!(after.index, before.index);
    assert!(registered(&fixture));
    assert_eq!(error["code"], "removal-remove-incomplete");
    assert_eq!(error["details"]["phase"], "remove");
    assert_eq!(error["details"]["worktree_mutation"], "started");
    assert_eq!(error["details"]["recovery"], "restored");
    // The restored tree stays retryable: the same command completes.
    clear_fault(&fixture);
    let options = fixture
        .options(fixture.repo.path())
        .with_envs(&[RETRY_PROBE_BUDGET]);
    let retry = run_with(
        &fixture.harness.git_cli_bin(),
        &["worktree", "remove", "safe", "--safe", "--format", "json"],
        &options,
    );
    assert_eq!(retry.code, 0, "{}", retry.stdout_text());
    assert!(!Path::new(&fixture.target).exists());
}

#[test]
fn failed_recovery_names_an_in_place_command_that_restores_content() {
    check_failed_recovery(false);
}

#[test]
fn failed_recovery_uses_the_snapshot_and_preserves_later_edits() {
    check_failed_recovery(true);
}

fn check_failed_recovery(snapshot: bool) {
    let fixture = RemovalFixture::new();
    let target = Path::new(&fixture.target);
    fs::write(target.join("gone.txt"), "gone\n").unwrap();
    fixture.commit();
    if snapshot {
        fs::write(target.join("gone.txt"), "unstaged\n").unwrap();
    }
    let mut before = manifest(target);
    inject(
        &fixture,
        "*\"worktree remove\"*) unlink \"$last/gone.txt\"; echo later > \"$last/new.txt\"; exit 1 ;;\n*\"restore\"*) exit 128 ;;",
    );
    let error = error_of(&fixture);
    assert_eq!(error["code"], "removal-remove-incomplete");
    assert_eq!(error["details"]["phase"], "remove");
    assert_eq!(error["details"]["worktree_mutation"], "started");
    assert_eq!(error["details"]["recovery"], "failed");
    assert_eq!(error["details"]["backup_ref"].is_string(), snapshot);
    assert!(registered(&fixture));
    let hint = error["hint"].as_str().unwrap();
    assert!(hint.contains("retry"));
    let (command, _) = hint
        .strip_prefix("Run ")
        .unwrap()
        .split_once(" inside the target")
        .unwrap();
    let output = Command::new("sh")
        .args(["-c", command])
        .current_dir(target)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    before
        .files
        .iter_mut()
        .find(|(path, _)| path == Path::new("new.txt"))
        .unwrap()
        .1 = Some(b"later\n".to_vec());
    let after = manifest(target);
    assert_eq!(after.files, before.files);
    assert_eq!(after.index, before.index);
    retried_ok(&fixture);
}

#[test]
fn failed_recovery_diagnoses_a_broken_git_pointer() {
    let fixture = RemovalFixture::new();
    let target = Path::new(&fixture.target);
    let admin = PathBuf::from(git(target, &["rev-parse", "--absolute-git-dir"]).trim());
    let backlink = fs::read(admin.join("gitdir")).unwrap();
    inject(
        &fixture,
        "*\"worktree remove\"*) unlink \"$last/README.md\"; echo broken > \"$last/.git\"; exit 1 ;;\n*\"restore\"*) exit 128 ;;",
    );
    let error = error_of(&fixture);
    assert_eq!(error["details"]["recovery"], "failed");
    assert!(registered(&fixture));
    assert_eq!(fs::read(admin.join("gitdir")).unwrap(), backlink);
    assert_eq!(fs::read_to_string(target.join(".git")).unwrap(), "broken\n");
    let hint = error["hint"].as_str().unwrap();
    assert!(!hint.contains("inside the target"));
    assert!(hint.contains("git worktree list --porcelain"));
}

#[test]
fn deleted_untracked_omission_is_reported_partial_and_never_restored() {
    let fixture = RemovalFixture::new();
    let target = Path::new(&fixture.target);
    git(
        fixture.repo.path(),
        &["config", "worktree.backupMaxBytes", "8"],
    );
    fs::write(target.join("large.bin"), b"0123456789abcdef").unwrap();
    inject(
        &fixture,
        "*\"worktree remove\"*) unlink \"$last/large.bin\"; exit 1 ;;",
    );
    let error = error_of_with(&fixture, &["--acknowledge-backup-omissions"]);
    assert!(!target.join("large.bin").exists());
    assert_eq!(error["code"], "removal-remove-incomplete");
    assert_eq!(error["details"]["recovery"], "partial");
    assert_eq!(error["details"]["worktree_mutation"], "started");
    assert_eq!(error["details"]["backup_omissions"][0]["path"], "large.bin");
}

#[test]
fn replaced_parent_symlink_is_refused_without_writing_outside() {
    let fixture = RemovalFixture::new();
    let target = Path::new(&fixture.target);
    fs::create_dir(target.join("sub")).unwrap();
    fs::write(target.join("sub/a.txt"), "tracked\n").unwrap();
    fixture.commit();
    let outside = tempfile::tempdir().unwrap();
    inject(
        &fixture,
        &format!(
            "*\"worktree remove\"*) unlink \"$last/sub/a.txt\"; rmdir \"$last/sub\"; ln -s {} \"$last/sub\"; exit 1 ;;",
            outside.path().display()
        ),
    );
    let error = error_of(&fixture);
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    assert!(
        fs::symlink_metadata(target.join("sub"))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(error["code"], "removal-remove-incomplete");
    assert_eq!(error["details"]["recovery"], "failed");
    assert_eq!(error["details"]["worktree_mutation"], "started");
    assert!(registered(&fixture));
}

/// Detach at an orphan commit no ref contains, so every cheap reachability
/// check answers "no" and the full ref scan is the only possible evidence.
fn orphan_detached_commit(target: &Path) {
    git(target, &["checkout", "--detach"]);
    fs::write(target.join("orphan.txt"), "orphan\n").unwrap();
    git(target, &["add", "."]);
    git(
        target,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "orphan",
        ],
    );
}

#[test]
fn dirty_detached_ancestor_skips_full_ref_scan() {
    let fixture = RemovalFixture::new();
    let target = Path::new(&fixture.target);
    git(target, &["checkout", "--detach"]);
    dirty(target);
    // The cached origin default proves HEAD reachable, so the full scan must
    // never run and its injected failure must not matter.
    inject(
        &fixture,
        "*\"for-each-ref --contains\"*) echo 'fatal: injected' >&2; exit 128 ;;",
    );
    let result = fixture.remove("safe");
    assert_eq!(result.code, 0, "{}", result.stdout_text());
    assert!(!Path::new(&fixture.target).exists());
    let reasons = parse_json(&result)["data"]["backup_reasons"]
        .as_array()
        .expect("backup_reasons array")
        .clone();
    assert!(reasons.iter().any(|reason| reason == "dirty-or-untracked"));
    assert!(!reasons.iter().any(|reason| reason == "unreachable-head"));
}

#[test]
fn full_ref_scan_timeout_reports_reachability_timeout() {
    let fixture = RemovalFixture::new();
    let target = Path::new(&fixture.target);
    orphan_detached_commit(target);
    dirty(target);
    let before = manifest(target);
    // A slow-but-valid scan must not look like a missing HEAD: the bounded
    // probe kills this at its deadline and the error names the timeout.
    inject(&fixture, "*\"for-each-ref --contains\"*) sleep 60 ;;");
    let error = error_of(&fixture);
    assert_eq!(error["code"], "removal-backup-failed");
    assert_eq!(error["details"]["reason"], "reachability-timeout");
    assert!(
        error["details"]["ref_count"]
            .as_u64()
            .is_some_and(|count| count >= 1)
    );
    assert_eq!(error["details"]["phase"], "backup");
    assert_eq!(error["details"]["worktree_mutation"], "none");
    assert!(registered(&fixture));
    assert_eq!(manifest(target).files, before.files);
    assert_eq!(manifest(target).index, before.index);
    retried_ok(&fixture);
}

#[test]
fn unreachable_detached_head_still_snapshots() {
    let fixture = RemovalFixture::new();
    let target = Path::new(&fixture.target);
    orphan_detached_commit(target);
    dirty(target);
    let result = fixture.remove("safe");
    assert_eq!(result.code, 0, "{}", result.stdout_text());
    assert!(!Path::new(&fixture.target).exists());
    let receipt = parse_json(&result);
    let reasons = receipt["data"]["backup_reasons"]
        .as_array()
        .expect("backup_reasons array")
        .clone();
    assert!(reasons.iter().any(|reason| reason == "unreachable-head"));
    assert!(receipt["data"]["backup_ref"].is_string());
}

/// Wall-clock bound for the descendant-holder regressions: comfortably above
/// the scan's 15 s deadline plus pipeline overhead, and below the 60 s the
/// shim's descendant holds the pipes, so a scan that outlives the bound is
/// still running when the bound fires.
const DESCENDANT_HOLDER_BOUND: Duration = Duration::from_secs(40);

/// Run `worktree remove` under a wall-clock deadline, mirroring the harness
/// environment (hermetic home, then the fixture's own values). Returns the
/// exit code, captured stdout and stderr, and the elapsed time; `None` means
/// the CLI outlived the deadline and was killed.
fn remove_within(
    fixture: &RemovalFixture,
    deadline: Duration,
) -> (Option<i32>, Vec<u8>, Vec<u8>, Duration) {
    let options = fixture.options(fixture.repo.path());
    let mut command = Command::new(fixture.harness.git_cli_bin());
    let home = hermetic::HermeticHome::new();
    hermetic::apply(&mut command, &home, &options.env_passthrough);
    if let Some(cwd) = &options.cwd {
        command.current_dir(cwd);
    }
    command
        .args(["worktree", "remove", "safe", "--safe", "--format", "json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in &options.env_remove {
        command.env_remove(key);
    }
    for (key, value) in &options.envs {
        command.env(key, value);
    }
    for (key, value) in &options.envs_os {
        command.env(key, value);
    }
    let started = Instant::now();
    let mut child = command.spawn().expect("spawn git-cli");
    let mut status = None;
    while started.elapsed() < deadline {
        match child.try_wait() {
            Ok(Some(exit)) => {
                status = Some(exit.code().unwrap_or(-1));
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(error) => panic!("try_wait: {error}"),
        }
    }
    if status.is_none() {
        let _ = child.kill();
    }
    // Every path reaps: the loop exits on an observed exit or on the bound,
    // and wait() returns immediately for a child the loop already reaped.
    let _ = child.wait();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_end(&mut stdout);
    }
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_end(&mut stderr);
    }
    drop(home);
    (status, stdout, stderr, started.elapsed())
}

fn refusal_error(stdout: &[u8]) -> Value {
    serde_json::from_slice::<Value>(stdout)
        .expect("refusal receipt JSON")
        .get("error")
        .cloned()
        .expect("error envelope")
}

#[test]
fn gitlink_scan_deadline_bounds_a_descendant_holding_the_pipes() {
    let fixture = RemovalFixture::new();
    // A shimmed Git that goes silent while a descendant holds both output
    // pipes: the scan's deadline must return the fail-closed refusal even
    // though a direct-child kill would leave the descendant blocking the
    // stderr drain, and the lifecycle lock with it.
    inject(&fixture, "\"ls-files --stage -z\") sleep 60 & exit 0 ;;");
    let (status, stdout, _stderr, elapsed) = remove_within(&fixture, DESCENDANT_HOLDER_BOUND);
    assert_ne!(
        status, None,
        "the removal must return within the scan deadline; still running at {elapsed:?}"
    );
    let error = refusal_error(&stdout);
    assert_eq!(error["code"], "removal-backup-failed");
    assert_eq!(error["message"], "index inventory unavailable");
    assert_eq!(error["details"]["reason"], "index scan deadline exceeded");
    assert_eq!(error["details"]["phase"], "backup");
    assert_eq!(error["details"]["worktree_mutation"], "none");
    // The refusal released the lifecycle lock: a retry completes.
    retried_ok(&fixture);
}

#[test]
fn gitlink_scan_record_cap_bounds_a_descendant_holding_the_pipes() {
    let fixture = RemovalFixture::new();
    // A shimmed Git that streams more than one record's worth of
    // separator-free bytes while a descendant holds both output pipes: the
    // per-record cap must fail closed and return promptly instead of waiting
    // on the drain of a holder the kill can still reach.
    inject(
        &fixture,
        "\"ls-files --stage -z\") sleep 60 & yes x | head -n 700000; exit 0 ;;",
    );
    let (status, stdout, _stderr, elapsed) = remove_within(&fixture, DESCENDANT_HOLDER_BOUND);
    assert_ne!(
        status, None,
        "the removal must return within the scan deadline; still running at {elapsed:?}"
    );
    let error = refusal_error(&stdout);
    assert_eq!(error["code"], "removal-backup-failed");
    assert_eq!(error["message"], "index inventory unavailable");
    assert_eq!(
        error["details"]["reason"],
        "index record exceeded the streaming scan bound"
    );
    assert_eq!(error["details"]["phase"], "backup");
    assert_eq!(error["details"]["worktree_mutation"], "none");
    retried_ok(&fixture);
}

fn recovery_listing(fixture: &RemovalFixture, suffix: &str) -> Value {
    let target = Path::new(&fixture.target);
    fs::write(target.join("gone"), "committed").unwrap();
    fs::write(target.join("second"), "second").unwrap();
    fixture.commit();
    fs::write(target.join("gone"), "snapshot").unwrap();
    inject(
        fixture,
        &format!(
            r#"*"worktree remove"*) unlink "$last/gone"; unlink "$last/second"; echo later > "$last/README.md"; exit 1 ;;
*"ls-tree -r -z --full-tree"*) {} "$@" || exit 1; {suffix}; exit $? ;;"#,
            real_git().display()
        ),
    );
    let error = error_of(fixture);
    assert!(registered(fixture));
    assert_eq!(fs::read(target.join("README.md")).unwrap(), b"later\n");
    error
}

// Each synthetic gitlink adds exactly 1024 bytes without creating a file.
fn gitlinks(count: usize) -> String {
    format!(
        r#"python3 -c 'import sys
for i in range({count}):
    sys.stdout.buffer.write(b"160000 commit " + b"a"*40 + b"\t%08d/"%i + (b"x"*119+b"/")*7 + b"x"*119 + b"\0")'"#
    )
}

#[test]
fn recovery_listing_above_old_cap_restores_missing_snapshot_files() {
    let fixture = RemovalFixture::new();
    let error = recovery_listing(&fixture, &gitlinks(8192));
    assert_eq!(error["details"]["recovery"], "restored");
    assert_eq!(error["details"]["restored_paths"], 2);
    let target = Path::new(&fixture.target);
    assert_eq!(fs::read(target.join("gone")).unwrap(), b"snapshot");
    assert_eq!(fs::read(target.join("second")).unwrap(), b"second");
}

#[test]
fn recovery_listing_rejects_overflow_and_unterminated_records_before_restore() {
    let cut = r"printf '100644 blob %040d\tREADME.md' 1";
    for suffix in [gitlinks(32768), cut.to_owned()] {
        let fixture = RemovalFixture::new();
        let error = recovery_listing(&fixture, &suffix);
        assert_eq!(error["details"]["recovery"], "failed");
        assert_eq!(error["details"]["restored_paths"], 0);
        let hint = error["hint"].as_str().unwrap();
        assert!(hint.contains("git checkout-index -z --stdin"));
        assert!(hint.contains("inside the target root"));
        let target = Path::new(&fixture.target);
        assert!(!target.join("gone").try_exists().unwrap());
        assert!(!target.join("second").try_exists().unwrap());
    }
}

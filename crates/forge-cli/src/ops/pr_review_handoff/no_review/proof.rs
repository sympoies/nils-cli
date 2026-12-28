//! Reuse the same canonical comparisons as CI. Do not run checkout or
//! candidate code. Only a known detector at the provider base can run.
use super::*;
use agent_workflow_primitives::review_risk::CanonicalChange;
use review_risk::RiskSnapshot;
use review_state::tier::ExemptionReason;
use std::{
    io::Write,
    process::{Command, Stdio},
};

pub(super) fn proposal(subject: &RiskSnapshot) -> Result<ExemptionReason, ForgeError> {
    if subject.base != subject.policy_commit
        || subject.base != subject.merge_base
        || subject.files.iter().any(|row| {
            row.previous_path.is_some()
                || row
                    .old_mode
                    .iter()
                    .chain(&row.new_mode)
                    .any(|mode| mode != "100644")
        })
    {
        return Err(ineligible());
    }
    if subject.classify(None)?.tier == RiskTier::None
        && !subject
            .files
            .iter()
            .any(|row| row.path.starts_with("docs/devlog/"))
    {
        return Ok(ExemptionReason::ReproducedOutput);
    }
    for (reason, canonical) in [
        (ExemptionReason::ReleaseBump, CanonicalChange::ReleaseBump),
        (ExemptionReason::DevlogFold, CanonicalChange::DevlogFold),
    ] {
        if subject.classify(Some(canonical))?.tier == RiskTier::None {
            return Ok(reason);
        }
    }
    Err(ineligible())
}

pub(super) fn ineligible() -> ForgeError {
    refuse(
        "review_exception_ineligible",
        "the complete comparison must match an authorized, verifiable exemption at the default tip",
    )
}

pub(super) fn canonical(reason: ExemptionReason) -> Option<CanonicalChange> {
    match reason {
        ExemptionReason::ReproducedOutput => None,
        ExemptionReason::DevlogFold => Some(CanonicalChange::DevlogFold),
        ExemptionReason::ReleaseBump => Some(CanonicalChange::ReleaseBump),
    }
}

fn isolated(program: &str) -> Command {
    let mut child = Command::new(program);
    child
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    child
}

pub(super) fn reproduce(
    reason: ExemptionReason,
    branch: &str,
    subject: &RiskSnapshot,
) -> Result<(), ForgeError> {
    let (name, pin) = match reason {
        ExemptionReason::ReproducedOutput => return Ok(()),
        ExemptionReason::DevlogFold => (
            "devlog-check.py",
            "ece2a676ca677f82a75618cea3f2c2985be199f16c12c4f601fc383196aa4608",
        ),
        ExemptionReason::ReleaseBump => (
            "detect-release-only.sh",
            "1b2e3bd485f5ad5409d6eca0bdaa35d51656c2bf4a5f38aed84d7280e0af8dd3",
        ),
    };
    let script = isolated("git")
        .args([
            "cat-file",
            "blob",
            &format!("{}:scripts/ci/{name}", subject.base),
        ])
        .output()
        .map_err(|_| ineligible())?;
    if !script.status.success()
        || review_state::sha256_digest(&script.stdout) != format!("sha256:{pin}")
    {
        return Err(ineligible());
    }
    let mut cmd = if reason == ExemptionReason::ReleaseBump {
        let mut cmd = isolated("bash");
        cmd.args([
            "--noprofile",
            "--norc",
            "-s",
            "--",
            "--base",
            &subject.base,
            "--head",
            &subject.head,
            "--branch",
            branch,
        ]);
        cmd
    } else {
        let mut cmd = isolated("python3");
        cmd.args(["-I", "-B", "-c", FOLD, &subject.base, &subject.head, branch]);
        cmd
    };
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| ineligible())?;
    let sent = child
        .stdin
        .take()
        .is_some_and(|mut input| input.write_all(&script.stdout).is_ok());
    let result = child.wait_with_output().map_err(|_| ineligible())?;
    if !sent
        || !result.status.success()
        || (reason == ExemptionReason::ReleaseBump && result.stdout != b"true\n")
    {
        return Err(ineligible());
    }
    Ok(())
}

// Reproduce only the exact log tree. Keep the candidate in memory, without
// checking out or executing anything from its tree.
const FOLD: &str = r#"
import os, re, shutil, sys
base, head, branch = sys.argv[1:]
scope = {"__name__": "trusted_devlog"}
exec(compile(sys.stdin.buffer.read(), "devlog-check.py", "exec"), scope)
git = scope["git"]
if not re.fullmatch("chore/devlog-fold-[a-z0-9][a-z0-9-]*", branch):
    raise ValueError("invalid branch")
if git("show","-s","--format=%P",head) != base or git("show","-s","--format=%s",head) != "chore(devlog): fold accepted fragments":
    raise ValueError("invalid fold commit")
if any(not path.startswith(scope["LOG"]+"/") for path in git("diff","--name-only","--no-ext-diff","--no-textconv","--no-renames","-z",base,head).split(chr(0)) if path):
    raise ValueError("fold changed paths outside the log")
before = scope["snapshot"](base)
after = scope["snapshot"](head)
if not any(p.startswith(scope["LOG"]+"/pending/") and p not in after for p in before):
    raise ValueError("no retired fragments")
# CI runs with HEAD and the index at the candidate. Supply the same
# views from the immutable candidate tree, independent of the caller's HEAD.
snapshot = scope["snapshot"]
scope["snapshot"] = lambda ref: snapshot(head if ref == "HEAD" else ref)
scope["working_snapshot"] = lambda: after
def candidate_git(*args):
    if args == ("ls-files", "-s", "-z", "--", scope["LOG"]):
        entries = git("ls-tree","-rz",head,"--",scope["LOG"]).split(chr(0))
        result = []
        for entry in filter(None,entries):
            metadata, path = entry.split(chr(9))
            mode, kind, oid = metadata.split()
            if kind != "blob" or mode != "100644":
                raise ValueError("unexpected fold entry")
            result.append(f"{mode} {oid} 0{chr(9)}{path}")
        return chr(0).join(result)
    return git(*args)
scope["git"] = candidate_git
scope["exact_fold"](base,shutil.which("devlog"),dict(os.environ,DEVLOG_LAYOUT="fragments"))
"#;

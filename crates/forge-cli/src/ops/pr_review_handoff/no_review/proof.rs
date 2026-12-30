//! Reuse the same canonical comparisons as CI. Do not run checkout or
//! candidate code. Only a known detector at the provider base can run.
use super::*;
use agent_workflow_primitives::review_risk::CanonicalChange;
use review_risk::RiskSnapshot;
use review_state::tier::ExemptionReason;
use std::{
    io::Write,
    path::Path,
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

fn isolated(program: &str, repo: &Path) -> Command {
    let mut child = Command::new(program);
    child
        .current_dir(repo)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(if cfg!(test) {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    child
}

fn proof_failure(step: &str, detail: impl std::fmt::Display, stderr: &[u8]) -> ForgeError {
    if cfg!(test) {
        eprintln!(
            "proof failed at {step}: {detail}\nstderr: {}",
            String::from_utf8_lossy(stderr)
        );
    }
    ineligible()
}

pub(super) fn reproduce(
    reason: ExemptionReason,
    branch: &str,
    base: &str,
    head: &str,
    repo: &Path,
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
    let script = isolated("git", repo)
        .args(["cat-file", "blob", &format!("{base}:scripts/ci/{name}")])
        .output()
        .map_err(|err| proof_failure("run git cat-file", err, &[]))?;
    if !script.status.success() {
        return Err(proof_failure("git cat-file", script.status, &script.stderr));
    }
    if review_state::sha256_digest(&script.stdout) != format!("sha256:{pin}") {
        return Err(proof_failure("detector digest", name, &script.stderr));
    }
    let mut cmd = if reason == ExemptionReason::ReleaseBump {
        let mut cmd = isolated("bash", repo);
        cmd.args([
            "--noprofile",
            "--norc",
            "-s",
            "--",
            "--base",
            base,
            "--head",
            head,
            "--branch",
            branch,
        ]);
        cmd
    } else {
        let mut cmd = isolated("python3", repo);
        cmd.args(["-I", "-B", "-c", FOLD, base, head, branch]);
        cmd
    };
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|err| {
            proof_failure(
                "start detector",
                format_args!("{:?}: {err}", cmd.get_program()),
                &[],
            )
        })?;
    let sent = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("missing detector stdin"))
        .and_then(|mut input| input.write_all(&script.stdout));
    let result = child
        .wait_with_output()
        .map_err(|err| proof_failure("wait for detector", err, &[]))?;
    if let Err(err) = sent {
        return Err(proof_failure("write detector stdin", err, &result.stderr));
    }
    if !result.status.success() {
        return Err(proof_failure(name, result.status, &result.stderr));
    }
    if reason == ExemptionReason::ReleaseBump && result.stdout != b"true\n" {
        return Err(proof_failure(
            "release detector output",
            name,
            &result.stderr,
        ));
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

#[cfg(test)]
mod tests {
    use super::*;
    use nils_test_support::{GlobalStateLock, bin::sibling_or_skip, prepend_path};
    use pretty_assertions::assert_eq;
    use std::fs;

    struct Fixture(tempfile::TempDir);

    impl Fixture {
        fn new() -> Self {
            let fixture = Self(tempfile::tempdir().unwrap());
            fixture.git(&["init", "-q", "--template="]);
            fixture.git(&["config", "user.name", "Release Fixture"]);
            fixture.git(&["config", "user.email", "fixture@example.test"]);
            fixture
        }

        fn git(&self, args: &[&str]) -> String {
            let output = isolated("git", self.0.path()).args(args).output().unwrap();
            assert!(
                output.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().into()
        }

        fn write(&self, path: &str, contents: &str) {
            let path = self.0.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }

        fn detector(&self, name: &str, suffix: &str) {
            let relative = format!("scripts/ci/{name}");
            let script = fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../..")
                    .join(&relative),
            )
            .unwrap();
            self.write(&relative, &(script + suffix));
        }

        fn commit(&self, subject: &str) -> String {
            self.git(&["add", "."]);
            self.git(&["commit", "-qm", subject]);
            self.git(&["rev-parse", "HEAD"])
        }

        fn amend(&self) -> String {
            self.git(&["add", "."]);
            self.git(&["commit", "-q", "--amend", "--no-edit"]);
            self.git(&["rev-parse", "HEAD"])
        }

        fn devlog(&self, args: &[&str]) {
            let output = isolated("devlog", self.0.path())
                .args(args)
                .env("DEVLOG_LAYOUT", "fragments")
                .env("TZ", "UTC")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn verify(
            &self,
            reason: ExemptionReason,
            branch: &str,
            base: &str,
            head: &str,
        ) -> Result<(), ForgeError> {
            reproduce(reason, branch, base, head, self.0.path())
        }
    }

    #[test]
    fn fold_proof_accepts_only_the_deterministic_log_tree() {
        let lock = GlobalStateLock::new();
        let Some(devlog) = sibling_or_skip("devlog", "nils-devlog") else {
            return;
        };
        let _path = prepend_path(&lock, devlog.parent().unwrap());
        let fixture = Fixture::new();
        // With the environment cleared, instrumented devlog writes a new LLVM
        // profile in the repo root on each invocation. Keep it out of git add.
        fixture.write(".git/info/exclude", "/*.profraw\n");
        fixture.detector("devlog-check.py", "");
        fixture.write(
            "docs/devlog/README.md",
            "# Development log\n\n## Months\n\n- [2020-01](2020-01.md)\n",
        );
        fixture.write("docs/devlog/2020-01.md", "# Development log - 2020-01\n");
        fixture.devlog(&[
            "new",
            "--date",
            "2020-01-02",
            "--slug",
            "review-evidence",
            "--title",
            "Review evidence",
            "--result",
            "Recorded a result.",
            "--why",
            "For audit.",
            "--evidence",
            "Verified the result.",
        ]);
        let base = fixture.commit("test(devlog): seed accepted fragment");
        fixture.devlog(&["fold", "--before", "2020-02-01"]);
        let head = fixture.commit("chore(devlog): fold accepted fragments");
        let branch = "chore/devlog-fold-fixture";
        fixture
            .verify(ExemptionReason::DevlogFold, branch, &base, &head)
            .unwrap();

        let month = fixture.0.path().join("docs/devlog/2020-01.md");
        let folded = fs::read_to_string(&month).unwrap();
        fs::write(&month, folded + "\nChanged history.\n").unwrap();
        let noncanonical = fixture.amend();
        assert_eq!(
            fixture
                .verify(ExemptionReason::DevlogFold, branch, &base, &noncanonical)
                .unwrap_err()
                .kind(),
            "review_exception_ineligible"
        );
    }

    fn write_release_version(fixture: &Fixture, version: &str) {
        fixture.write("Cargo.toml", &format!("[workspace]\nmembers = [\"crates/sample\"]\n\n[workspace.package]\nversion = \"{version}\"\n"));
        fixture.write(
            "crates/sample/Cargo.toml",
            &format!("[package]\nname = \"sample\"\nversion = \"{version}\"\nedition = \"2024\"\n"),
        );
        fixture.write(
            "Cargo.lock",
            &format!("version = 4\n\n[[package]]\nname = \"sample\"\nversion = \"{version}\"\n"),
        );
    }

    fn release_fixture(script_suffix: &str) -> (Fixture, String, String) {
        let fixture = Fixture::new();
        fixture.detector("detect-release-only.sh", script_suffix);
        fixture.write("README.md", "# Sample workspace\n");
        fixture.write("THIRD_PARTY_LICENSES.md", "# Third-party licenses\n");
        fixture.write("THIRD_PARTY_NOTICES.md", "# Third-party notices\n");
        write_release_version(&fixture, "1.2.3");
        let base = fixture.commit("test(release): seed workspace version");
        write_release_version(&fixture, "1.2.4");
        let head = fixture.commit("chore(release): bump cli versions to 1.2.4");
        (fixture, base, head)
    }

    #[test]
    fn release_proof_refuses_a_noncanonical_change_and_an_unpinned_detector() {
        let _lock = GlobalStateLock::new();
        let branch = "chore/release-1-2-4";
        let verify = |fixture: &Fixture, base: &str, head: &str| {
            fixture.verify(ExemptionReason::ReleaseBump, branch, base, head)
        };
        let (fixture, base, head) = release_fixture("");
        verify(&fixture, &base, &head).unwrap();
        fixture.write("README.md", "# Different release contents\n");
        let noncanonical = fixture.amend();
        assert_eq!(
            verify(&fixture, &base, &noncanonical).unwrap_err().kind(),
            "review_exception_ineligible"
        );

        let (fixture, base, head) = release_fixture("\n# Changed detector bytes.\n");
        assert_eq!(
            verify(&fixture, &base, &head).unwrap_err().kind(),
            "review_exception_ineligible"
        );
    }
}

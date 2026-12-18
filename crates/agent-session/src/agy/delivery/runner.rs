//! Host-side execution context for the delivery tool.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use nils_common::{forge_identity, git, worktree_lifecycle};
use serde_json::Value;
use tempfile::NamedTempFile;

use crate::{CliContext, SessionRecord, runtime_environment};

use super::{Binding, Operation, tool_result};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const CLI_TIMEOUT: Duration = Duration::from_secs(60);
const OUTPUT_LIMIT: usize = 64 * 1024;
const REMOTE: &str = "origin";

pub(super) struct Runner {
    env: Vec<(OsString, OsString)>,
    workspace: PathBuf,
    blocked_roots: Vec<PathBuf>,
    lifecycle_state: PathBuf,
    private_dir: PathBuf,
    git_cli: PathBuf,
    forge_cli: PathBuf,
    semantic_commit: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
    branch: String,
    base: String,
    source: String,
    destination: String,
    repository: String,
    principal: String,
    evidence: Option<PathBuf>,
}

pub(super) struct Prepared {
    command: Command,
    _guard: worktree_lifecycle::Guard,
    _message: Option<NamedTempFile>,
}

impl Prepared {
    pub(super) fn run(self) -> io::Result<Output> {
        crate::run_output_with_timeout_and_cap(self.command, CLI_TIMEOUT, OUTPUT_LIMIT)
    }
}

impl Runner {
    pub(super) fn bind(
        context: &CliContext,
        record: &SessionRecord,
        binding: &Binding,
        workspace: &Path,
        home: &Path,
        principal: &str,
        evidence: Option<&Path>,
    ) -> Option<Self> {
        if principal.is_empty()
            || workspace.canonicalize().ok()?.as_path() != workspace
            || home.starts_with(workspace)
            || !workspace.join(".git").symlink_metadata().ok()?.is_file()
        {
            return None;
        }
        let mut blocked_roots = vec![workspace.to_owned()];
        if let Some(tmp) = std::env::var_os("TMPDIR")
            && let Some(tmp) = runtime_environment::session_tmp::verified_private_dir(
                &context.state_dir,
                &record.id,
                Path::new(&tmp),
            )
        {
            blocked_roots.push(tmp);
        }
        let lifecycle_state = runtime_environment::worktree_lifecycle_state_home(context).ok()?;
        let executable = crate::resolve_agent_session_executable()
            .ok()?
            .canonicalize()
            .ok()?;
        let configured_roots = std::env::var_os("AGENT_RUNTIME_TRUSTED_CLI_ROOT");
        let trusted_roots: Vec<_> = configured_roots
            .iter()
            .flat_map(std::env::split_paths)
            .chain(executable.parent().map(Path::to_owned))
            .filter_map(|path| safe_dir(&path, &blocked_roots))
            .collect();
        let installed = |name: &str| {
            trusted_roots
                .iter()
                .map(|root| root.join(name))
                .find_map(|path| {
                    let real = path.canonicalize().ok()?;
                    let meta = real.metadata().ok()?;
                    (outside(&real, &blocked_roots)
                        && meta.is_file()
                        && meta.mode() & 0o111 != 0
                        && meta.mode() & 0o022 == 0
                        && owned_path(&real)
                        && (meta.uid() == 0 || meta.uid() == unsafe { libc::geteuid() }))
                    .then_some(real)
                })
        };
        let git_cli = installed("git-cli")?;
        let forge_cli = installed("forge-cli")?;
        let semantic_commit = installed("semantic-commit")?;
        let path = std::env::join_paths(
            ["/usr/bin", "/bin"]
                .into_iter()
                .filter_map(|path| safe_dir(Path::new(path), &blocked_roots))
                .chain(trusted_roots.iter().cloned()),
        )
        .ok()?;
        let mut env = vec![
            ("PATH".into(), path),
            ("HOME".into(), home.as_os_str().to_owned()),
            ("LC_ALL".into(), "C".into()),
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
            ("AGENT_SESSION_ID".into(), record.id.clone().into()),
            (
                "AGENT_SESSION_STATE_DIR".into(),
                context.state_dir.as_os_str().to_owned(),
            ),
            (
                "AGENT_SESSION_RUNTIME_ID".into(),
                binding.launch_id.clone().into(),
            ),
            (
                "AGENT_RUNTIME_TRUSTED_CLI_ROOT".into(),
                std::env::join_paths(&trusted_roots).ok()?,
            ),
            (
                "FORGE_IDENTITY_AGENT_SESSION_BIN".into(),
                executable.into_os_string(),
            ),
            (forge_identity::PRINCIPAL_ENV.into(), principal.into()),
        ];
        for key in [
            "AGENT_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "AGENT_RUNTIME_STATE_HOME",
            "AGENT_RUNTIME_CHECKOUT_LEASE_STATE_HOME",
            "SSH_AUTH_SOCK",
        ] {
            if let Some(value) = std::env::var_os(key)
                && Path::new(&value).is_absolute()
                && outside(Path::new(&value), &blocked_roots)
            {
                env.push((key.into(), value));
            }
        }
        let git_dir = PathBuf::from(probe_git(
            workspace,
            &env,
            &["rev-parse", "--absolute-git-dir"],
        )?);
        let common_dir = PathBuf::from(probe_git(
            workspace,
            &env,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?);
        if safe_dir(&common_dir, &blocked_roots).as_ref() != Some(&common_dir)
            || safe_dir(&git_dir, &blocked_roots).as_ref() != Some(&git_dir)
            || git_dir.parent() != Some(common_dir.join("worktrees").as_path())
        {
            return None;
        }
        // An editable worktree .git marker must not select the Git admin area
        // when the governed executables are invoked.
        env.push(("GIT_DIR".into(), git_dir.as_os_str().to_owned()));
        env.push(("GIT_WORK_TREE".into(), workspace.as_os_str().to_owned()));
        let branch = probe_git(
            workspace,
            &env,
            &["symbolic-ref", "--quiet", "--short", "HEAD"],
        )?;
        let base = default_branch(workspace, &env)?;
        if branch == base {
            return None;
        }
        let source = remote_url(workspace, &env, false)?;
        let destination = remote_url(workspace, &env, true)?;
        let identity = git::repository_identity_from_remote_url(&source)?;
        if git::repository_identity_from_remote_url(&destination)? != identity {
            return None;
        }
        let repository = identity.split_once('/')?.1.to_owned();
        let runner = Self {
            env,
            workspace: workspace.to_owned(),
            blocked_roots,
            lifecycle_state,
            private_dir: context.state_dir.join("agy-approvals"),
            git_cli,
            forge_cli,
            semantic_commit,
            git_dir,
            common_dir,
            branch,
            base,
            source,
            destination,
            repository,
            principal: principal.to_owned(),
            evidence: evidence.map(Path::to_owned),
        };
        runner.verify_config()?;
        let list =
            json_probe(runner.command(&runner.git_cli, &["worktree", "list", "--format", "json"]))?;
        let workspace = runner.workspace.to_str()?;
        let mut managed = list["data"]["entries"].as_array()?.iter().filter(|entry| {
            entry["path"] == workspace
                && entry["branch"] == runner.branch
                && entry["managed"] == true
                && entry["detached"] == false
                && entry["bare"] == false
                && entry["prunable"].is_null()
        });
        (list["schema_version"] == "cli.git-cli.worktree.list.v1"
            && managed.next().is_some()
            && managed.next().is_none())
        .then_some(runner)
    }

    fn command(&self, executable: &Path, args: &[&str]) -> Command {
        command(executable, &self.workspace, &self.env, args)
    }

    fn git(&self, args: &[&str]) -> Option<String> {
        probe_git(&self.workspace, &self.env, args)
    }

    fn forge(&self, args: &[&str]) -> Command {
        let mut command = self.command(&self.forge_cli, args);
        command.args(["--format", "json", "--remote", REMOTE]);
        command
    }

    fn verify_checkout(&self) -> bool {
        let mut discovery = self.env.clone();
        discovery.retain(|(name, _)| name != "GIT_DIR" && name != "GIT_WORK_TREE");
        self.workspace
            .join(".git")
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file())
            && probe_git(
                &self.workspace,
                &discovery,
                &["rev-parse", "--absolute-git-dir"],
            )
            .as_deref()
            .map(Path::new)
                == Some(self.git_dir.as_path())
            && self
                .git(&["symbolic-ref", "--quiet", "--short", "HEAD"])
                .as_deref()
                == Some(&self.branch)
            && default_branch(&self.workspace, &self.env).as_deref() == Some(&self.base)
            && remote_url(&self.workspace, &self.env, false).as_deref() == Some(&self.source)
            && remote_url(&self.workspace, &self.env, true).as_deref() == Some(&self.destination)
            && self.verify_config().is_some()
    }

    /// Git may execute configured programs or hooks. Require config and hook
    /// paths outside the provider's writable roots. Keep the owner's actual
    /// hook settings and refuse instead of altering them.
    fn verify_config(&self) -> Option<()> {
        let output = probe(self.command(
            Path::new("/usr/bin/git"),
            &["config", "--list", "--show-origin", "--null", "--includes"],
        ))?;
        let config = std::str::from_utf8(&output.stdout)
            .ok()?
            .strip_suffix('\0')?;
        let mut fields = config.split('\0');
        let mut hooks = self.common_dir.join("hooks");
        while let Some(origin) = fields.next() {
            let file = Path::new(origin.strip_prefix("file:")?);
            if !file.is_absolute() || !self.trusted_path(file) {
                return None;
            }
            let entry = fields.next()?;
            let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
            if key == "core.hookspath" {
                hooks = PathBuf::from(value);
            }
            if key == "include.path" || (key.starts_with("includeif.") && key.ends_with(".path")) {
                let include = match value.strip_prefix("~/") {
                    Some(relative) => {
                        PathBuf::from(self.env.iter().find(|(key, _)| key == "HOME")?.1.clone())
                            .join(relative)
                    }
                    None if value.starts_with('~') => return None,
                    None => file.parent()?.join(value),
                };
                if !self.trusted_path(&include) {
                    return None;
                }
            }
        }
        if !hooks.is_absolute()
            || !self.trusted_path(&hooks)
            || (hooks != self.common_dir.join("hooks")
                && self
                    .git(&["config", "--local", "--includes", "--get", "core.hooksPath"])
                    .as_deref()
                    .map(Path::new)
                    != Some(hooks.as_path()))
        {
            return None;
        }
        match fs::read_dir(hooks) {
            Ok(entries) => {
                for entry in entries {
                    if !self.trusted_path(&entry.ok()?.path()) {
                        return None;
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        Some(())
    }

    fn trusted_path(&self, path: &Path) -> bool {
        if !outside(path, &self.blocked_roots) {
            return false;
        }
        for ancestor in path.ancestors() {
            match ancestor.canonicalize() {
                Ok(real) => {
                    return outside(&real, &self.blocked_roots)
                        && owned_path(ancestor)
                        && owned_path(&real);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound && !ancestor.is_symlink() => {
                }
                Err(_) => return false,
            }
        }
        false
    }

    pub(super) fn prepare(&self, operation: &Operation) -> Result<Prepared, &'static str> {
        let refused = "execution-context-unverified";
        let guard =
            worktree_lifecycle::Guard::acquire_startup(&self.lifecycle_state, &self.workspace)
                .map_err(|_| refused)?;
        if !self.verify_checkout() {
            return Err(refused);
        }
        let identity_operation = match operation {
            Operation::Commit { .. } => "commit",
            Operation::Push {} => "git-push",
            _ => "api-write",
        };
        let identity =
            json_probe(self.forge(&["identity", "explain", "--operation", identity_operation]))
                .filter(|row| {
                    row["data"]["enforced"] == true
                        && row["data"]["selection"]["principal"] == self.principal
                })
                .ok_or("identity-unverified")?;
        let selection = &identity["data"]["selection"]["target"];
        let remote = git::parse_git_remote_url(&self.source).ok_or(refused)?;
        if !selection["host"]
            .as_str()
            .is_some_and(|host| host.eq_ignore_ascii_case(&remote.host))
            || selection["repo"] != self.repository
        {
            return Err("identity-unverified");
        }
        let mut message = None;
        let command = match operation {
            Operation::Commit { message: text } => {
                if self.authoring_remote().as_deref() != Some(REMOTE) {
                    return Err(refused);
                }
                let head = self.git(&["rev-parse", "HEAD"]).ok_or(refused)?;
                let mut command = self.command(
                    &self.semantic_commit,
                    &[
                        "commit",
                        "--automation",
                        "--format",
                        "json",
                        "--expect-head",
                        &head,
                    ],
                );
                self.text_file(&mut command, &mut message, "--message-file", text)?;
                command
            }
            Operation::Push {} => self.command(
                &self.git_cli,
                &["push", "--format", "json", "--remote", REMOTE],
            ),
            Operation::PrCreate { title, body } => {
                let kind = kind(&self.branch).ok_or("branch-kind-unverified")?;
                let mut command = self.forge(&[
                    "pr",
                    "create",
                    "--kind",
                    kind,
                    "--head",
                    &self.branch,
                    "--base",
                    &self.base,
                ]);
                self.text_file(&mut command, &mut message, "--body-file", body)?;
                title_arg(&mut command, title)?;
                if let Some(evidence) = &self.evidence {
                    let evidence = safe_dir(evidence, &self.blocked_roots)
                        .ok_or("test-first-evidence-unverified")?;
                    command.arg("--test-first-evidence").arg(evidence);
                }
                command
            }
            Operation::PrUpdate { title, body } => {
                if title.is_none() && body.is_none() {
                    return Err("unexpected-input");
                }
                let number = self.open_pr()?.to_string();
                let mut command = self.forge(&["pr", "edit", &number]);
                if let Some(title) = title {
                    title_arg(&mut command, title)?;
                }
                if let Some(body) = body {
                    self.text_file(&mut command, &mut message, "--body-file", body)?;
                }
                command
            }
            Operation::PrComment { body } => {
                let number = self.open_pr()?.to_string();
                let mut command = self.forge(&["pr", "comment", &number]);
                self.text_file(&mut command, &mut message, "--body-file", body)?;
                command
            }
        };
        guard.verify().map_err(|_| refused)?;
        if !self.verify_checkout() {
            return Err(refused);
        }
        Ok(Prepared {
            command,
            _guard: guard,
            _message: message,
        })
    }

    fn authoring_remote(&self) -> Option<String> {
        for key in [
            format!("branch.{}.pushRemote", self.branch),
            "remote.pushDefault".into(),
            format!("branch.{}.remote", self.branch),
        ] {
            if let Some(remote) = self.git(&["config", "--get", &key]) {
                return Some(remote);
            }
        }
        self.git(&["remote"])
            .filter(|remotes| !remotes.contains('\n'))
    }

    fn open_pr(&self) -> Result<u64, &'static str> {
        let error = "open-branch-pr-unverified";
        let list = json_probe(self.forge(&[
            "pr",
            "list",
            "--head",
            &self.branch,
            "--base",
            &self.base,
            "--state",
            "open",
        ]))
        .ok_or(error)?;
        let [item] = list["data"]["items"].as_array().ok_or(error)?.as_slice() else {
            return Err(error);
        };
        let number = item["number"]
            .as_u64()
            .filter(|number| *number > 0)
            .ok_or(error)?;
        let pr = json_probe(self.forge(&["pr", "view", &number.to_string()])).ok_or(error)?;
        let pr = &pr["data"];
        if pr["state"] != "open"
            || pr["number"] != number
            || pr["head"] != self.branch
            || pr["base"] != self.base
            || !pr["head_repository"]
                .as_str()
                .is_some_and(|repo| repo.eq_ignore_ascii_case(&self.repository))
        {
            return Err(error);
        }
        Ok(number)
    }

    fn text_file(
        &self,
        command: &mut Command,
        message: &mut Option<NamedTempFile>,
        option: &str,
        text: &str,
    ) -> Result<(), &'static str> {
        if text.trim().is_empty() || text.contains('\0') {
            return Err("unexpected-input");
        }
        let mut file =
            NamedTempFile::new_in(&self.private_dir).map_err(|_| "message-unavailable")?;
        file.write_all(text.as_bytes())
            .map_err(|_| "message-unavailable")?;
        command.arg(option).arg(file.path());
        *message = Some(file);
        Ok(())
    }
}

fn title_arg(command: &mut Command, title: &str) -> Result<(), &'static str> {
    if title.trim().is_empty() || title.chars().any(char::is_control) {
        return Err("unexpected-input");
    }
    command.arg(format!("--title={title}"));
    Ok(())
}

fn outside(path: &Path, blocked_roots: &[PathBuf]) -> bool {
    !blocked_roots.iter().any(|root| path.starts_with(root))
}

fn safe_dir(path: &Path, blocked_roots: &[PathBuf]) -> Option<PathBuf> {
    if !path.is_absolute() || !outside(path, blocked_roots) {
        return None;
    }
    let real = path.canonicalize().ok()?;
    (real.is_dir() && outside(&real, blocked_roots) && owned_path(path) && owned_path(&real))
        .then_some(real)
}

/// A sticky ancestor may contain a private installation directory. It may
/// not itself supply an executable or a Git configuration file.
fn owned_path(path: &Path) -> bool {
    let uid = unsafe { libc::geteuid() };
    path.ancestors().enumerate().all(|(index, part)| {
        part.symlink_metadata().is_ok_and(|meta| {
            // Apple Git reads Xcode's system config under the root:admin
            // applications directory. Keep checking the bundle and file.
            #[cfg(target_os = "macos")]
            if part == Path::new("/Applications")
                && meta.is_dir()
                && meta.uid() == 0
                && meta.gid() == 80 // macOS admin
                && meta.mode() & 0o777 == 0o775
                && let Ok(relative) = path.strip_prefix(part)
                && let Some(bundle) = relative.iter().next()
                && Path::new(bundle).extension().is_some_and(|ext| ext == "app")
                && relative.strip_prefix(bundle).is_ok_and(|file| {
                    file == Path::new("Contents/Developer/usr/share/git-core/gitconfig")
                })
            {
                return true;
            }
            (meta.uid() == 0 || meta.uid() == uid)
                && (meta.is_symlink()
                    || meta.mode() & 0o022 == 0
                    || (index > 0 && meta.is_dir() && meta.mode() & 0o1000 != 0))
        })
    })
}

fn command(executable: &Path, cwd: &Path, env: &[(OsString, OsString)], args: &[&str]) -> Command {
    let mut command = Command::new(executable);
    command
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(cwd)
        .args(args);
    command
}

fn probe(command: Command) -> Option<Output> {
    let output =
        crate::run_output_with_timeout_and_strict_cap(command, PROBE_TIMEOUT, OUTPUT_LIMIT).ok()?;
    output.status.success().then_some(output)
}

fn probe_git(workspace: &Path, env: &[(OsString, OsString)], args: &[&str]) -> Option<String> {
    let output = probe(command(Path::new("/usr/bin/git"), workspace, env, args))?;
    Some(
        String::from_utf8(output.stdout)
            .ok()?
            .trim_end_matches('\n')
            .to_owned(),
    )
}

fn json_probe(command: Command) -> Option<Value> {
    let value: Value = serde_json::from_slice(&probe(command)?.stdout).ok()?;
    (value["ok"] == true).then_some(value)
}

fn default_branch(workspace: &Path, env: &[(OsString, OsString)]) -> Option<String> {
    let name = probe_git(
        workspace,
        env,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
    )?;
    Some(name.strip_prefix("refs/remotes/origin/")?.to_owned())
}

fn remote_url(workspace: &Path, env: &[(OsString, OsString)], push: bool) -> Option<String> {
    let mut args = vec!["remote", "get-url", "--all"];
    if push {
        args.push("--push");
    }
    args.push(REMOTE);
    let url = probe_git(workspace, env, &args)?;
    (!url.contains('\n')).then_some(url)
}

fn kind(branch: &str) -> Option<&'static str> {
    Some(match branch.split_once('/')?.0 {
        "feat" => "feature",
        "fix" => "bug",
        "chore" => "chore",
        "docs" => "docs",
        "ci" => "ci",
        "refactor" => "refactor",
        "test" => "test",
        _ => return None,
    })
}

pub(super) fn result(result: io::Result<Output>, operation: &Operation) -> Value {
    match result {
        Ok(output) if output.status.success() => {
            if matches!(operation, Operation::PrCreate { .. })
                && let Some(number) = serde_json::from_slice::<Value>(&output.stdout)
                    .ok()
                    .and_then(|row| row["data"]["number"].as_u64().filter(|number| *number > 0))
            {
                return tool_result(&format!("created draft PR #{number}"), false);
            }
            tool_result(&format!("{} exited successfully", operation.name()), false)
        }
        Ok(output) => tool_result(
            &format!(
                "{} did not succeed ({}); verify operation state before retrying",
                operation.name(),
                output.status,
            ),
            true,
        ),
        Err(_) => tool_result(
            "outcome-unknown; verify operation state before retrying",
            true,
        ),
    }
}

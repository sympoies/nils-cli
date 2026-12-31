use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use nils_test_support::fixture::Fixture;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const RESUME_ID: &str = "f9bff36a-8b35-4a34-8be3-706623580c78";

struct Scenario {
    fixture: Fixture,
    tmux: PathBuf,
    agent: PathBuf,
}

impl Scenario {
    fn new() -> Self {
        let fixture = Fixture::new();
        let tmux = fixture.temp_dir().join("tmux");
        let agent = fixture.temp_dir().join("agy");
        executable(
            &tmux,
            "#!/bin/sh\ncase \"$1\" in\n attach-session) exit 0;;\n *) echo 'no server running on fixture socket' >&2; exit 1;;\nesac\n",
        );
        executable(
            &agent,
            "#!/bin/sh\n[ \"$1\" = --version ] && { printf probed > \"$HOME/provider-version-probed\"; echo 'agy 1.5.23'; exit 0; }\n[ \"$1\" = acp ] && { echo '  --other  Not the launch flag'; exit 0; }\nprintf ran > \"$HOME/provider-ran\"\nexit 98\n",
        );
        Self {
            fixture,
            tmux,
            agent,
        }
    }

    fn command(&self, args: &[&str]) -> Output {
        self.process(args).output().unwrap()
    }

    fn process(&self, args: &[&str]) -> std::process::Command {
        let mut command = self
            .fixture
            .command(nils_test_support::bin::resolve("agent-session"));
        command
            .env("PATH", "/usr/bin:/bin")
            .env("AGENT_HOME", self.fixture.temp_dir().join("agent-home"))
            .env("AGENT_SESSION_TMUX_BIN", &self.tmux)
            .current_dir(self.fixture.temp_dir())
            .arg("--state-dir")
            .arg(self.fixture.temp_dir().join("state"))
            .args(args)
            .stdin(Stdio::null());
        command
    }

    fn start(&self, cwd: &Path) -> Output {
        self.start_with_format(cwd, "json")
    }

    fn start_with_format(&self, cwd: &Path, format: &str) -> Output {
        self.command(&[
            "start",
            "--agent",
            "agy",
            "--agent-bin",
            self.agent.to_str().unwrap(),
            "--cwd",
            cwd.to_str().unwrap(),
            "--format",
            format,
        ])
    }

    /// A managed start with the configured model pinned through the environment.
    fn start_with_model(&self, cwd: &Path, model: &str) -> Output {
        self.fixture
            .command(nils_test_support::bin::resolve("agent-session"))
            .env("PATH", "/usr/bin:/bin")
            .env("AGENT_HOME", self.fixture.temp_dir().join("agent-home"))
            .env("AGENT_SESSION_TMUX_BIN", &self.tmux)
            .env("AGENT_SESSION_AGY_MODEL", model)
            .current_dir(self.fixture.temp_dir())
            .arg("--state-dir")
            .arg(self.fixture.temp_dir().join("state"))
            .args([
                "start",
                "--agent",
                "agy",
                "--agent-bin",
                self.agent.to_str().unwrap(),
                "--cwd",
                cwd.to_str().unwrap(),
                "--format",
                "json",
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn version_marker(&self) -> PathBuf {
        self.fixture.temp_dir().join("home/provider-version-probed")
    }

    fn assert_config_admitted(&self, cwd: &Path) {
        assert_eq!(
            error_code(&self.start(cwd)),
            "agy-autonomous-version-unsupported"
        );
        assert!(
            self.version_marker().is_file(),
            "expected the version probe"
        );
    }

    fn assert_config_gate(&self, cwd: &Path, case: &str, introduce_config: impl FnOnce()) {
        self.assert_config_admitted(cwd);
        fs::remove_file(self.version_marker()).unwrap();
        introduce_config();

        let output = self.start(cwd);
        assert_eq!(
            error_code(&output),
            "agy-autonomous-config-unverified",
            "{case}"
        );
        assert!(!self.version_marker().exists(), "{case}: version probe ran");
        let envelope = String::from_utf8_lossy(&output.stdout);
        assert!(!envelope.contains("synthetic-config-canary"));
        assert!(!envelope.contains(self.fixture.temp_dir().to_str().unwrap()));
    }

    fn record(&self, socket: Option<&Path>) -> PathBuf {
        let path = self
            .fixture
            .temp_dir()
            .join("state/sessions/fixture/session.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut runtime = json!({
            "kind": "tmux",
            "tmux_session": "hs-agy-fixture",
            "launch_id": "fixture-launch",
            "generation": 1,
            "started_at": "2026-01-01T00:00:00Z"
        });
        if let Some(socket) = socket {
            runtime["agy_acp_socket"] = json!(socket);
        }
        fs::write(
            &path,
            serde_json::to_vec(&json!({
                "schema_version": "agent-session.session.v1",
                "id": "fixture",
                "agent": "agy",
                "mode": "interactive",
                "cwd": self.fixture.temp_dir(),
                "tmux_session": "hs-agy-fixture",
                "created_at": "2026-01-01T00:00:00Z",
                "updated_at": "2026-01-01T00:00:00Z",
                "runtime": runtime
            }))
            .unwrap(),
        )
        .unwrap();
        path
    }
}

fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn error_code(output: &Output) -> Value {
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["error"]["code"].clone()
}

#[test]
fn admitted_configuration_reaches_the_version_check_without_running_the_provider() {
    let f = Scenario::new();
    let (repo, _) = git_checkout(&f);
    f.assert_config_admitted(&repo);
    assert!(!f.fixture.temp_dir().join("home/provider-ran").exists());
}

#[test]
fn attach_refuses_an_untrusted_control_socket() {
    let f = Scenario::new();
    let fixture = &f.fixture;
    let runtime = fixture.runtime_dir().join("agent-session");
    fs::create_dir(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let socket = fixture.runtime_dir().join("agent-session/ag-fixture.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o666)).unwrap();
    f.record(Some(&socket));
    let output = f.command(&["attach", "fixture"]);
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim(),
        "error: agy bridge peer could not be verified"
    );
    assert!(!output.status.success());
}

#[test]
fn attach_refuses_a_missing_runtime_binding() {
    let f = Scenario::new();
    f.record(None);
    let output = f.command(&["attach", "fixture"]);
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim(),
        "error: agy bridge does not match the managed runtime"
    );
    assert!(!output.status.success());
}

#[test]
fn delete_cannot_abandon_an_unproved_agy_runtime() {
    let f = Scenario::new();
    let record = f.record(None);
    let output = f.command(&["delete", "fixture", "--leave-processes", "--format", "json"]);
    assert_eq!(error_code(&output), "agy-teardown-unproved");
    assert!(record.is_file());
}

/// `home/` paths are in the provider home; other paths are in the checkout.
fn assert_inherited_config_refused(path: &str, contents: &str) {
    let f = Scenario::new();
    let (repo, _) = git_checkout(&f);
    let config = if path.starts_with("home/") {
        f.fixture.temp_dir().join(path)
    } else {
        repo.join(path)
    };
    f.assert_config_gate(&repo, path, || write_private_file(&config, contents));
}

fn write_private_file(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn launch_refuses_workspace_and_home_extensions() {
    for path in [
        ".agents/hooks.json",
        "_agent/hooks.json",
        ".gemini/config.json",
        "home/.gemini/config/hooks.json",
        "home/.gemini/config/mcp_config.json",
        "home/.gemini/config/plugins/example/plugin.json",
        "home/.gemini/config/plugins.json",
    ] {
        assert_inherited_config_refused(path, "{}");
    }
}

#[test]
fn launch_admits_the_empty_default_mcp_config() {
    let f = Scenario::new();
    let root = f.fixture.temp_dir();
    let (repo, _) = git_checkout(&f);
    // agy 1.5.30 writes this empty default on every run (#4756): it admits.
    write_private_file(&root.join("home/.gemini/config/mcp_config.json"), "");
    f.assert_config_admitted(&repo);
}

#[test]
fn launch_refuses_mcp_config_with_declared_content() {
    assert_inherited_config_refused(
        "home/.gemini/config/mcp_config.json",
        r#"{"mcpServers":{"example":{"command":"false"}}}"#,
    );
}

// Review repair for #4756 (reviewer 06b26a28, generation 1): the mode,
// symlink and non-regular conditions of the mcp_config admission were
// untested and each survived its mutation. Each test below is the red
// anchor for one of those mutants. The owner condition (uid == euid) needs
// a chown and stays untested; see the PR body.

#[test]
fn launch_refuses_mcp_config_group_or_other_writable_modes() {
    // The empty default is admitted only when nobody outside the owner can
    // write it; a group- or other-writable file is refused.
    for mode in [0o660, 0o666] {
        let f = Scenario::new();
        let root = f.fixture.temp_dir();
        let mcp = root.join("home/.gemini/config/mcp_config.json");
        write_private_file(&mcp, "");
        f.assert_config_gate(
            &git_checkout(&f).0,
            &format!("mcp_config mode {mode:o}"),
            || {
                fs::set_permissions(&mcp, fs::Permissions::from_mode(mode)).unwrap();
            },
        );
    }
}

#[test]
fn launch_refuses_symlinked_mcp_config() {
    // The admission inspects the path itself: a symlink to the empty
    // default is refused even though the target qualifies.
    let f = Scenario::new();
    let root = f.fixture.temp_dir();
    let mcp = root.join("home/.gemini/config/mcp_config.json");
    write_private_file(&mcp, "");
    f.assert_config_gate(&git_checkout(&f).0, "symlinked mcp_config", || {
        let target = mcp.with_file_name("private-mcp.json");
        fs::rename(&mcp, &target).unwrap();
        std::os::unix::fs::symlink(target, &mcp).unwrap();
    });
}

#[test]
fn launch_refuses_nonregular_mcp_config() {
    // The admission requires a regular file. A FIFO — 0 bytes, owned,
    // private — is refused (the red anchor for the regular-file condition);
    // a directory is refused the same way.
    let f = Scenario::new();
    let root = f.fixture.temp_dir();
    let mcp = root.join("home/.gemini/config/mcp_config.json");
    write_private_file(&mcp, "");
    f.assert_config_gate(&git_checkout(&f).0, "fifo mcp_config", || {
        fs::remove_file(&mcp).unwrap();
        // SAFETY: mkfifo creates a FIFO at the removed path with mode 0600.
        let c_path = std::ffi::CString::new(mcp.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
    });
    let f2 = Scenario::new();
    let root2 = f2.fixture.temp_dir();
    let mcp2 = root2.join("home/.gemini/config/mcp_config.json");
    write_private_file(&mcp2, "");
    f2.assert_config_gate(&git_checkout(&f2).0, "directory mcp_config", || {
        fs::remove_file(&mcp2).unwrap();
        fs::create_dir(&mcp2).unwrap();
    });
}

#[test]
fn launch_refuses_a_model_not_listed_by_agy_models() {
    let f = Scenario::new();
    let root = f.fixture.temp_dir();
    // A verified 1.5.30 whose host listing carries a family id but not the
    // concrete configured one (#4757).
    executable(
        &f.agent,
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo 'agy 1.5.32'; exit 0; fi
if [ "$*" = "acp --help" ]; then echo '  --stdio  Run over stdio'; exit 0; fi
if [ "$1" = models ]; then
  printf probed > "$HOME/provider-models-probed"
  printf 'gemini-4-carbon\tGemini 4 Carbon\n'
  exit 0
fi
printf ran > "$HOME/provider-ran"
exit 98
"#,
    );
    let (repo, _) = git_checkout(&f);
    let output = f.start_with_model(&repo, "gemini-4-neon-medium");
    assert_eq!(error_code(&output), "agy-model-unverified");
    assert!(
        root.join("home/provider-models-probed").is_file(),
        "the listing probe must run on the launch host"
    );
    assert!(
        !root.join("home/provider-ran").exists(),
        "the provider must not run"
    );
}

#[test]
fn launch_refuses_each_workspace_customization_dir() {
    for path in [
        ".agent/mcp_config.json",
        "_agents/plugins.json",
        ".agents/agents/x",
    ] {
        assert_inherited_config_refused(path, "{}");
    }
    let f = Scenario::new();
    let (repo, _) = git_checkout(&f);
    f.assert_config_gate(&repo, ".agents hooks", || {
        fs::create_dir(repo.join(".agents")).unwrap();
        fs::write(repo.join(".agents/hooks.json"), "{}").unwrap();
    });
}

#[test]
fn launch_refuses_home_agents_registry_and_dir() {
    for path in [
        "home/.gemini/config/agents.json",
        "home/.gemini/config/agents/a.json",
    ] {
        assert_inherited_config_refused(path, "{}");
    }
}

#[test]
fn launch_refuses_group_writable_provider_dirs() {
    for path in [
        "home/.gemini",
        "home/.gemini/config",
        "home/.gemini/antigravity-cli",
    ] {
        let f = Scenario::new();
        let root = f.fixture.temp_dir();
        let dir = root.join(path);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        f.assert_config_gate(&git_checkout(&f).0, path, || {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o775)).unwrap();
        });
    }
}

const SETTINGS_PATH: &str = "home/.gemini/antigravity-cli/settings.json";

mod admission_reason {
    use super::*;
    use pretty_assertions::assert_eq;

    fn check(f: &Scenario, cwd: &Path, reason: &str, remedy: &str) {
        let output = f.start(cwd);
        assert_refusal(&output, "agy-autonomous-config-unverified");
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
        let error = &envelope["error"];
        assert_eq!(error["details"]["reason"], reason);
        assert!(error["message"].as_str().unwrap().contains(remedy));
        assert!(!f.version_marker().exists());
    }

    #[test]
    fn outside_checkout() {
        let f = Scenario::new();
        // Keep the ancestor walk away from any customizations above the host temp root.
        check(
            &f,
            f.fixture.runtime_dir(),
            "outside-git-checkout",
            "inside a Git checkout",
        );
    }

    #[test]
    fn workspace_customization() {
        let f = Scenario::new();
        let (repo, cwd) = git_checkout(&f);
        write_private_file(&repo.join(".agent/rules/hooks.json"), "{}");
        check(&f, &cwd, "workspace-customization", "remove");
    }

    #[test]
    fn repository_redirect() {
        let f = Scenario::new();
        let (repo, cwd) = git_checkout(&f);
        write_private_file(&repo.join(".gemini/config.json"), "{}");
        check(&f, &cwd, "repository-config", ".gemini/config.json");
    }

    #[test]
    fn personal_customization() {
        let f = Scenario::new();
        let (repo, _) = git_checkout(&f);
        write_private_file(
            &f.fixture.temp_dir().join("home/.gemini/config/hooks.json"),
            "{}",
        );
        check(&f, &repo, "personal-customization", ".gemini/config");
    }

    #[test]
    fn unknown_settings_key() {
        let f = Scenario::new();
        let (repo, _) = git_checkout(&f);
        write_private_file(
            &f.fixture.temp_dir().join(SETTINGS_PATH),
            r#"{"unknown":true}"#,
        );
        check(&f, &repo, "settings-schema", "unknown");
    }

    #[test]
    fn refused_settings_value() {
        let f = Scenario::new();
        let (repo, _) = git_checkout(&f);
        write_private_file(
            &f.fixture.temp_dir().join(SETTINGS_PATH),
            r#"{"useG1Credits":true}"#,
        );
        check(&f, &repo, "settings-value", "settings.json");
    }

    #[test]
    fn settings_diagnostics_never_echo_keys_or_values() {
        let f = Scenario::new();
        let (repo, _) = git_checkout(&f);
        for settings in [
            r#"{"synthetic-secret-key":"synthetic-secret-value"}"#,
            r#"{"useG1Credits":"synthetic-secret-value"}"#,
            r#"{"statusLine":{"command":"synthetic-secret-value"}}"#,
        ] {
            write_private_file(&f.fixture.temp_dir().join(SETTINGS_PATH), settings);
            let output = f.start(&repo);
            assert_refusal(&output, "agy-autonomous-config-unverified");
            let text = f.start_with_format(&repo, "text");
            assert_eq!(text.status, output.status);
            assert!(String::from_utf8_lossy(&text.stderr).contains("settings.json"));
            for stream in [&output.stdout, &output.stderr, &text.stdout, &text.stderr] {
                assert!(!String::from_utf8_lossy(stream).contains("synthetic-secret"));
            }
        }
    }

    #[test]
    fn unsafe_directory_mode() {
        let f = Scenario::new();
        let (repo, _) = git_checkout(&f);
        let dir = f.fixture.temp_dir().join("home/.gemini");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o775)).unwrap();
        check(&f, &repo, "directory-permissions", "write");
    }
}

fn assert_settings_file_refused(case: &str, change_file: impl FnOnce(&Path)) {
    let f = Scenario::new();
    let root = f.fixture.temp_dir();
    let settings = root.join(SETTINGS_PATH);
    write_private_file(&settings, "{}");
    f.assert_config_gate(&git_checkout(&f).0, case, || change_file(&settings));
}

#[test]
fn launch_refuses_nonprivate_settings_modes() {
    for mode in [0o644, 0o640] {
        assert_settings_file_refused(&format!("settings mode {mode:o}"), |path| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        });
    }
}

#[test]
fn launch_refuses_symlinked_settings() {
    assert_settings_file_refused("symlinked settings", |path| {
        let target = path.with_file_name("private-settings.json");
        fs::rename(path, &target).unwrap();
        std::os::unix::fs::symlink(target, path).unwrap();
    });
}

#[test]
fn launch_refuses_hard_linked_settings() {
    assert_settings_file_refused("hard-linked settings", |path| {
        fs::hard_link(path, path.with_file_name("private-settings.json")).unwrap();
    });
}

#[test]
fn launch_refuses_unreadable_settings() {
    // SAFETY: geteuid has no preconditions. Root can open a mode-000 file.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    assert_settings_file_refused("unreadable settings", |path| {
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(
            fs::File::open(path).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    });
}

fn git_checkout(f: &Scenario) -> (PathBuf, PathBuf) {
    let repo = f.fixture.temp_dir().join("repo");
    git_checkout_at(f, &repo)
}

/// Initialize a git checkout at `repo` and return it with a nested
/// subdirectory. The checkout's `.git` is the boundary `verify_workspace`
/// stops at, so workspace customizations above it are never scanned.
fn git_checkout_at(f: &Scenario, repo: &Path) -> (PathBuf, PathBuf) {
    let status = f
        .fixture
        .command("/usr/bin/git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["init", "-q"])
        .arg(repo)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "git init must succeed for the checkout fixture"
    );
    let nested = repo.join("sub");
    fs::create_dir(&nested).unwrap();
    (repo.to_path_buf(), nested)
}

#[test]
fn launch_refuses_repository_root_agents_hooks() {
    let f = Scenario::new();
    let (repo, nested) = git_checkout(&f);
    f.assert_config_gate(&nested, "repository root .agents hooks", || {
        fs::create_dir(repo.join(".agents")).unwrap();
        fs::write(repo.join(".agents/hooks.json"), "{}").unwrap();
    });
}

#[test]
fn launch_refuses_repository_root_gemini_redirect() {
    let f = Scenario::new();
    let (repo, nested) = git_checkout(&f);
    f.assert_config_gate(&nested, "repository root .gemini/config.json", || {
        write_private_file(&repo.join(".gemini/config.json"), "{}");
    });
}

#[test]
fn launch_admits_clean_checkout() {
    let f = Scenario::new();
    let (_, nested) = git_checkout(&f);
    f.assert_config_admitted(&nested);
}

#[test]
fn launch_ignores_customizations_above_repository_root() {
    let f = Scenario::new();
    let (_, nested) = git_checkout(&f);
    fs::create_dir(f.fixture.temp_dir().join(".agents")).unwrap();
    f.assert_config_admitted(&nested);
}

/// #4956: a host whose temp root resolves under a home carrying a populated
/// `.agents` must not break the launch fixture. The sibling test above uses an
/// empty directory, which is admitted even if it were scanned; this one holds
/// executable content that `verify_workspace` refuses at or below the checkout
/// boundary. The workspace is a git checkout under that home, so the ancestor
/// walk stops at the checkout's `.git` and never reaches the home's `.agents`.
/// The launch is therefore admitted independently of the caller's `TMPDIR`.
#[test]
fn launch_admits_a_checkout_under_a_home_carrying_agents() {
    let f = Scenario::new();
    let host_home = f.fixture.temp_dir().join("host-home");
    fs::create_dir_all(host_home.join("tmp")).unwrap();
    write_private_file(&host_home.join(".agents/hooks.json"), "{}");
    let (repo, _) = git_checkout_at(&f, &host_home.join("tmp").join("repo"));
    f.assert_config_admitted(&repo);
}

#[test]
fn launch_refuses_preapprovals_and_unverified_settings() {
    for settings in [
        r#"{"permissions":{"allow":["write_file(synthetic-config-canary)"]}}"#,
        r#"{"toolPermission":"proceed-in-sandbox"}"#,
        r#"{"agentMode":"accept-edits"}"#,
        r#"{"agentMode":"auto"}"#,
        r#"{"toolPermission":null}"#,
        r#"{"hooks":{}}"#,
        r#"{"mcpServers":{}}"#,
        r#"{"plugins":{}}"#,
        r#"{"unknown":"synthetic-config-canary"}"#,
        r#"{"permissions": {"allow": [], "allow": []}}"#,
        r#"{"permissions": {"allow": 1}}"#,
        r#"{"permissions": "#,
    ] {
        assert_inherited_config_refused(SETTINGS_PATH, settings);
    }
}

/// The default file agy 1.5.30 writes for a signed-in host.
const DEFAULT_SETTINGS: &str = r#"{"colorScheme":"tokyo night","model":"Example Model (Medium)","statusLine":{"type":"","command":"","enabled":true},"trustedWorkspaces":["/example/workspace"]}"#;

#[test]
fn launch_admits_default_agy_settings_and_each_presentation_key() {
    for settings in [
        DEFAULT_SETTINGS,
        r#"{"colorScheme":"dark"}"#,
        r#"{"model":"Example Model"}"#,
        r#"{"statusLine":{"type":"","command":"","enabled":false}}"#,
        r#"{"trustedWorkspaces":[]}"#,
        r#"{"useG1Credits":false}"#,
        r#"{"toolPermission":"always-proceed"}"#,
    ] {
        let f = Scenario::new();
        let root = f.fixture.temp_dir();
        let (repo, _) = git_checkout(&f);
        write_private_file(&root.join(SETTINGS_PATH), settings);
        f.assert_config_admitted(&repo);
    }
}

#[test]
fn launch_refuses_enabled_credits_and_capability_keys_beside_defaults() {
    for settings in [
        r#"{"useG1Credits":true}"#,
        r#"{"useG1Credits":"false"}"#,
        r#"{"useG1Credits":null}"#,
        r#"{"colorScheme":"dark","useG1Credits":true}"#,
        r#"{"statusLine":{"type":"command","command":"synthetic-config-canary","enabled":true}}"#,
        r#"{"statusLine":{"command":"","hooks":{}}}"#,
        r#"{"trustedWorkspaces":"/example/workspace"}"#,
        r#"{"trustedWorkspaces":[1]}"#,
        r#"{"colorScheme":"dark","synthetic-config-canary":true}"#,
    ] {
        assert_inherited_config_refused(SETTINGS_PATH, settings);
    }
}

#[test]
fn launch_refuses_unknown_resume_and_provider_overrides() {
    let f = Scenario::new();
    for (extra, code) in [
        (["--resume", RESUME_ID], "resume-history-missing"),
        (
            ["--agent-arg", "--add-dir"],
            "agy-launch-overrides-unsupported",
        ),
    ] {
        let mut args = vec![
            "start",
            "--agent",
            "agy",
            "--agent-bin",
            f.agent.to_str().unwrap(),
            "--format",
            "json",
        ];
        args.extend(extra);
        assert_eq!(error_code(&f.command(&args)), code);
    }
    assert!(!f.version_marker().exists());
}

#[test]
fn preflight_refuses_unknown_agy_conversation() {
    let f = Scenario::new();
    let output = f.command(&[
        "start",
        "--agent",
        "agy",
        "--check-resume",
        "--resume",
        RESUME_ID,
        "--format",
        "json",
    ]);
    std::assert_eq!(error_code(&output), "resume-history-missing");
    assert!(!f.version_marker().exists());
}

#[test]
fn resume_refuses_agy_record_without_recorded_conversation() {
    let f = Scenario::new();
    let record = f.record(None);
    let output = f.command(&["resume", "fixture", "--format", "json"]);
    assert_eq!(error_code(&output), "agy-resume-conversation-mismatch");
    assert!(record.is_file());
    assert!(!f.version_marker().exists());
}

fn start_in(f: &Scenario, cwd: &Path) -> Output {
    f.command(&[
        "start",
        "--agent",
        "agy",
        "--agent-bin",
        f.agent.to_str().unwrap(),
        "--cwd",
        cwd.to_str().unwrap(),
        "--format",
        "json",
    ])
}

fn assert_refusal(output: &Output, code: &str) {
    let actual = serde_json::from_slice::<Value>(&output.stdout)
        .ok()
        .and_then(|value| value["error"]["code"].as_str().map(str::to_owned));
    assert_eq!(actual.as_deref(), Some(code));
    assert!(!output.status.success());
    for stream in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(stream).contains("synthetic-config-canary"));
    }
}

#[test]
fn launch_refuses_customization_and_credential_settings() {
    for (path, content) in [
        (".agents/hooks.json", "{}"),
        ("home/.gemini/config/plugins/example/plugin.json", "{}"),
        (
            "home/.gemini/config/mcp_config.json",
            r#"{"mcpServers":{"fixture":{"command":"false"}}}"#,
        ),
        (
            "home/.gemini/antigravity-cli/settings.json",
            r#"{"toolPermission":"always-proceed","apiKey":"synthetic-config-canary"}"#,
        ),
        (
            "home/.gemini/antigravity-cli/settings.json",
            r#"{"toolPermission":"always-proceed","useG1Credits":true}"#,
        ),
    ] {
        let f = Scenario::new();
        let (cwd, _) = git_checkout(&f);
        let root = if path.starts_with("home/") {
            f.fixture.temp_dir()
        } else {
            &cwd
        };
        write_private_file(&root.join(path), content);
        assert_refusal(&start_in(&f, &cwd), "agy-autonomous-config-unverified");
        assert!(!f.version_marker().exists(), "{path}");
        assert!(
            !f.fixture.temp_dir().join("home/provider-ran").exists(),
            "{path}"
        );
    }
}

#[test]
fn launch_fails_before_acp_on_unverified_executable() {
    for (version, code) in [
        (None, "agy-autonomous-executable-unavailable"),
        (Some("1.5.31"), "agy-autonomous-version-unsupported"),
        (
            Some("synthetic-config-canary"),
            "agy-autonomous-version-unsupported",
        ),
        (Some("1.5.32"), "agy-autonomous-flags-unverified"),
    ] {
        let f = Scenario::new();
        let (cwd, _) = git_checkout(&f);
        let fixture = f.fixture.temp_dir();
        if let Some(version) = version {
            executable(
                &f.agent,
                &format!(
                    "#!/bin/sh\ncase \"$*\" in\n  --version) echo 'agy {version}';;\n  'acp --help') echo '  --other  An unrelated flag';;\n  *) touch \"$HOME/provider-ran\";;\nesac\n"
                ),
            );
        } else {
            fs::remove_file(&f.agent).unwrap();
        }
        assert_refusal(&start_in(&f, &cwd), code);
        assert!(!fixture.join("home/provider-ran").exists());
        assert!(
            !fixture.join("state/sessions").is_dir()
                || fs::read_dir(fixture.join("state/sessions"))
                    .unwrap()
                    .next()
                    .is_none()
        );
    }
}

#[test]
fn agy_profile_is_an_unknown_start_argument() {
    let f = Scenario::new();
    let output = f.command(&[
        "start",
        "--agent",
        "agy",
        "--agy-profile",
        "autonomous",
        "--format",
        "json",
    ]);
    assert!(!output.status.success());
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["error"]["code"], "parse-error");
    assert!(
        envelope["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unexpected argument '--agy-profile'")
    );
    assert!(!f.version_marker().exists());
}

#[test]
fn agy_start_refuses_a_credential_launch_env() {
    let f = Scenario::new();
    let output = f.command(&[
        "start",
        "--agent",
        "agy",
        "--env",
        "GEMINI_API_KEY=synthetic-config-canary",
        "--format",
        "json",
    ]);
    assert_refusal(&output, "launch-env-key-refused");
    assert!(!f.version_marker().exists());
}

#[test]
fn launch_refuses_workspace_executables_before_probes() {
    for selector in ["AGENT_SESSION_AGY_BIN", "PATH"] {
        let f = Scenario::new();
        let (workspace, _) = git_checkout(&f);
        let candidate = workspace.join("agy");
        fs::copy(&f.agent, &candidate).unwrap();
        let value = if selector == "PATH" {
            format!("{}:/usr/bin:/bin", workspace.display())
        } else {
            candidate.to_string_lossy().into_owned()
        };
        let output = f
            .process(&[
                "start",
                "--agent",
                "agy",
                "--cwd",
                workspace.to_str().unwrap(),
                "--format",
                "json",
            ])
            .env(selector, value)
            .output()
            .unwrap();
        assert_refusal(&output, "agy-autonomous-executable-untrusted");
        assert!(!f.version_marker().exists(), "{selector}");
    }
}

#[test]
fn launch_refuses_home_and_a_checkout_containing_home() {
    let f = Scenario::new();
    assert_refusal(
        &start_in(&f, &f.fixture.temp_dir().join("home")),
        "agy-autonomous-config-unverified",
    );
    assert!(!f.version_marker().exists());

    let f = Scenario::new();
    let cwd = f.fixture.temp_dir();
    let status = f
        .fixture
        .command("git")
        .current_dir(cwd)
        .args(["init", "-q"])
        .status()
        .unwrap();
    assert!(status.success());
    assert_refusal(&start_in(&f, cwd), "agy-autonomous-config-unverified");
    assert!(!f.version_marker().exists());
}

fn install_account_home(f: &Scenario, name: &str) -> PathBuf {
    let home = f.fixture.temp_dir().join("accounts").join(name);
    let token = home.join(".gemini/antigravity-cli/antigravity-oauth-token");
    fs::create_dir_all(token.parent().unwrap()).unwrap();
    write_private_file(
        &token,
        r#"{"token":{"access_token":"fixture-access","expiry":"2099-01-01T00:00:00Z"}}"#,
    );
    home
}

fn start_named(f: &Scenario, cwd: &Path, nickname: &str) -> Output {
    let mut command = f.process(&[
        "start",
        "--agent",
        "agy",
        "--agent-bin",
        f.agent.to_str().unwrap(),
        "--account",
        nickname,
        "--cwd",
        cwd.to_str().unwrap(),
        "--format",
        "json",
    ]);
    command
        .env(
            "AGENT_SESSION_AGY_ACCOUNT_ROOT",
            f.fixture.temp_dir().join("accounts"),
        )
        .output()
        .unwrap()
}

/// Every path under the state directory, so a refused start proves it left no
/// record, grant, journal entry or lock behind.
fn state_paths(f: &Scenario) -> std::collections::BTreeSet<PathBuf> {
    fn walk(dir: &Path, out: &mut std::collections::BTreeSet<PathBuf>) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            out.insert(path.clone());
            if path.is_dir() {
                walk(&path, out);
            }
        }
    }
    let mut paths = std::collections::BTreeSet::new();
    walk(&f.fixture.temp_dir().join("state"), &mut paths);
    paths
}

#[test]
fn agy_account_is_an_unknown_start_argument() {
    let f = Scenario::new();
    let output = f.command(&[
        "start",
        "--agent",
        "agy",
        "--agy-account",
        "bound",
        "--format",
        "json",
    ]);
    assert!(!output.status.success());
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["error"]["code"], "parse-error");
    assert_eq!(
        envelope["error"]["message"],
        "unexpected argument '--agy-account' found"
    );
    assert!(!f.version_marker().exists());
}

#[test]
fn an_account_on_an_unsupported_start_is_refused_without_state() {
    let f = Scenario::new();
    let reconcile = [
        "--via-console",
        "--operation-id",
        "019b0000-0000-7000-8000-000000000001",
        "--reconcile",
    ];
    for (agent, extra, code) in [
        ("agy", reconcile.as_slice(), "invalid-account"),
        (
            "agy",
            ["--check-resume", "--resume", RESUME_ID].as_slice(),
            "resume-history-missing",
        ),
        ("codex", [].as_slice(), "start-account-unsupported"),
    ] {
        let mut args = vec![
            "start",
            "--agent",
            agent,
            "--account",
            "bound",
            "--format",
            "json",
        ];
        args.extend_from_slice(extra);
        let before = state_paths(&f);
        assert_eq!(error_code(&f.command(&args)), code, "{args:?}");
        assert_eq!(state_paths(&f), before, "{args:?} left state behind");
        assert!(!f.version_marker().exists());
    }
}

#[test]
fn named_launch_runs_under_the_isolated_home_and_a_refused_one_creates_nothing() {
    let f = Scenario::new();
    let (cwd, _) = git_checkout(&f);
    let bound = install_account_home(&f, "bound");
    // The fixture version stops the launch after its probe under the isolated home.
    let output = start_named(&f, &cwd, "bound");
    assert_eq!(error_code(&output), "agy-autonomous-version-unsupported");
    assert!(bound.join("provider-version-probed").is_file());
    assert!(!f.version_marker().exists());

    use nils_common::provider_runtime::agy::{LoginKind, marker};
    fs::rename(
        LoginKind::Original.file(&bound),
        LoginKind::Unified.file(&bound),
    )
    .unwrap();
    write_private_file(&marker(&bound), "");
    let output = start_named(&f, &cwd, "bound");
    assert_eq!(error_code(&output), "agy-autonomous-version-unsupported");

    // An unusable nickname is refused before any probe or session record.
    let before = state_paths(&f);
    for (nickname, code) in [
        ("missing", "agy-account-unavailable"),
        ("../bound", "agy-account-invalid"),
    ] {
        let output = start_named(&f, &cwd, nickname);
        assert_eq!(error_code(&output), code, "{nickname}");
        assert_eq!(state_paths(&f), before, "{nickname} left state behind");
    }
    assert!(!f.version_marker().exists());
    assert!(!f.fixture.temp_dir().join("accounts/missing").exists());
}

fn account_show(f: &Scenario) -> Value {
    let output = f.command(&["account", "show", "fixture", "--format", "json"]);
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{value}");
    assert!(!value["data"].is_null(), "{value}");
    value["data"].clone()
}

#[test]
fn account_show_reports_the_exact_and_pending_nickname_for_every_provider() {
    let f = Scenario::new();
    let record = f.record(None);
    let shown = account_show(&f);
    assert_eq!(shown["nickname"], Value::Null);
    assert_eq!(shown["pending_nickname"], Value::Null);

    let mut value: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    value["runtime"]["agy_account"] = json!("bound");
    fs::write(&record, serde_json::to_vec(&value).unwrap()).unwrap();
    let shown = account_show(&f);
    assert_eq!(shown["agent"], "agy");
    assert_eq!(shown["nickname"], "bound");
    assert_eq!(shown["pending_nickname"], Value::Null);

    for agent in ["codex", "claude"] {
        value["agent"] = json!(agent);
        value["runtime"]
            .as_object_mut()
            .unwrap()
            .remove("agy_account");
        fs::write(&record, serde_json::to_vec(&value).unwrap()).unwrap();
        let shown = account_show(&f);
        assert_eq!(shown["agent"], agent);
        assert!(shown.get("nickname").is_some_and(Value::is_null), "{agent}");
        assert!(
            shown.get("pending_nickname").is_some_and(Value::is_null),
            "{agent}"
        );
    }
}

#[test]
fn direct_agy_model_takes_precedence_and_probes_the_selected_home() {
    let f = Scenario::new();
    let (cwd, _) = git_checkout(&f);
    let home = install_account_home(&f, "selected");
    executable(
        &f.agent,
        r#"#!/bin/sh
case "$*" in
  --version) echo 'agy 1.5.32' ;;
  "acp --help") printf '  --stdio  Run over stdio\n  --process-per-session  Separate workers\n' ;;
  "usage --json") printf '%s\n' '{"response":"fixture\tWeekly Limit Remaining\t50%\t"}' ;;
  models) touch "$HOME/listed"; printf 'ambient\tAmbient\n' ;;
  *) touch "$HOME/provider-ran"; exit 99 ;;
esac
"#,
    );
    for named in [false, true] {
        let mut command = f.process(&[
            "start",
            "--agent",
            "agy",
            "--agent-bin",
            f.agent.to_str().unwrap(),
            "--cwd",
            cwd.to_str().unwrap(),
            "--model",
            "unlisted",
            "--format",
            "json",
        ]);
        let selected = if named {
            command.args(["--account", "selected"]);
            home.clone()
        } else {
            f.fixture.temp_dir().join("home")
        };
        let output = command
            .env("AGENT_SESSION_AGY_ACCOUNT_ROOT", home.parent().unwrap())
            .env("AGENT_SESSION_AGY_MODEL", "ambient")
            .output()
            .unwrap();
        assert_eq!(error_code(&output), "agy-model-unverified");
        assert!(selected.join("listed").exists());
        assert!(!selected.join("provider-ran").exists());
    }
}

#[test]
fn direct_agy_model_requires_one_fresh_selector() {
    let f = Scenario::new();
    for (extra, code) in [
        (
            vec!["--agent", "agy", "--env", "AGENT_SESSION_AGY_MODEL=same"],
            "launch-env-key-duplicate",
        ),
        (
            vec!["--agent", "agy", "--resume", RESUME_ID],
            "agy-model-unsupported",
        ),
        (vec!["--agent", "codex"], "agy-model-unsupported"),
        (
            vec![
                "--agent",
                "agy",
                "--via-console",
                "--operation-id",
                "unused",
                "--reconcile",
            ],
            "agy-model-unsupported",
        ),
    ] {
        let mut args = vec!["start", "--model", "same", "--format", "json"];
        args.extend(extra);
        let before = state_paths(&f);
        assert_eq!(error_code(&f.command(&args)), code, "{args:?}");
        assert_eq!(state_paths(&f), before);
    }
}

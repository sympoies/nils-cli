use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use serde::Deserialize;
use serde_json::json;

use super::AgentCommandProfile;
use super::child_home::{self, ChildHome};
use super::commit_message::validate_generated_message;
use crate::config::{self, notice};

const REQUIRED_FLAGS: [&str; 5] = [
    "--ignore-user-config",
    "--ignore-rules",
    "--ephemeral",
    "--skip-git-repo-check",
    "--disable",
];
const REQUIRED_FEATURES: [&str; 8] = [
    "hooks",
    "plugins",
    "remote_plugin",
    "apps",
    "memories",
    "goals",
    "multi_agent",
    "workspace_dependencies",
];
const COMMIT_DISABLED_FEATURES: [&str; 2] = ["shell_tool", "unified_exec"];
const HOME_INSTRUCTION_SENTINEL: &str = "CODEX_CLI_AGENT_DOCTOR_HOME_INSTRUCTION_SENTINEL_7D70B264";
const PROJECT_INSTRUCTION_SENTINEL: &str =
    "CODEX_CLI_AGENT_DOCTOR_PROJECT_INSTRUCTION_SENTINEL_B28F1E67";
const SKILL_SENTINEL: &str = "CODEX_CLI_AGENT_DOCTOR_SKILL_SENTINEL_D71F05F8";
/// Hook files and directories absent from the isolated child home. Its
/// generated config is checked separately for the built-in notice content.
const HOOK_SURFACE_ENTRIES: [&str; 2] = ["hooks.json", "hooks"];
/// Fixed descriptor of what `hook_isolation` actually asserts, so a JSON
/// consumer cannot read the boolean as proof that a hook was observed to not
/// run.
const HOOK_ISOLATION_METHOD: &str = "child-home-hook-surface";

struct IsolatedHome {
    home: ChildHome,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GeneratedCommitMessage {
    #[serde(rename = "type")]
    pub commit_type: String,
    pub scope: Option<String>,
    pub subject: String,
    #[serde(default)]
    pub body_bullets: Vec<String>,
}

#[derive(Clone, Copy)]
enum ModelChoice<'a> {
    Configured,
    Named(&'a str),
    AccountDefault,
}

impl IsolatedHome {
    fn create() -> Result<Self, String> {
        super::refresh_remote_auth_before_exec()?;
        Self::create_without_refresh()
    }

    fn create_without_refresh() -> Result<Self, String> {
        let original_home = child_home::original_codex_home();
        let auth_source = child_home::auth_source(&original_home);
        let home = ChildHome::create("codex-cli-agent-")
            .map_err(|error| format!("isolated-home-create-failed: {error}"))?;
        home.bridge_auth(auth_source.as_deref())
            .map_err(|error| format!("isolated-auth-bridge-unavailable: {error}"))?;
        config::write_config(&home.path().join("config.toml"), notice::CONFIG)
            .map_err(|error| format!("isolated-home-create-failed: {error}"))?;
        Ok(Self { home })
    }

    fn path(&self) -> &Path {
        self.home.path()
    }
}

#[derive(Debug)]
struct CapabilityReport {
    flags: BTreeMap<&'static str, bool>,
    features: BTreeMap<&'static str, bool>,
}

impl CapabilityReport {
    fn ready(&self) -> bool {
        self.flags.values().all(|available| *available)
            && self.features.values().all(|available| *available)
    }

    fn missing(&self) -> String {
        let flags = self
            .flags
            .iter()
            .filter_map(|(name, available)| (!available).then_some(*name));
        let features = self
            .features
            .iter()
            .filter_map(|(name, available)| (!available).then_some(*name));
        flags.chain(features).collect::<Vec<_>>().join(", ")
    }
}

pub fn exec_isolated(prompt: &str, profile: AgentCommandProfile, stderr: &mut impl Write) -> i32 {
    if prompt.trim().is_empty() {
        let _ = writeln!(stderr, "codex-cli agent: missing prompt");
        return 1;
    }
    if let Err(message) = probe_capabilities(profile) {
        let _ = writeln!(stderr, "isolated-runtime-unsupported: {message}");
        return 1;
    }
    let home = match IsolatedHome::create() {
        Ok(home) => home,
        Err(message) => {
            let _ = writeln!(stderr, "{message}");
            return 1;
        }
    };
    let mut command = match isolated_command(&home, profile, ModelChoice::Configured) {
        Ok(command) => command,
        Err(message) => {
            let _ = writeln!(stderr, "{message}");
            return 1;
        }
    };
    command
        .args(["--", prompt])
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    let result = match command.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            let _ = writeln!(
                stderr,
                "codex-cli agent: failed to run isolated codex: {error}"
            );
            1
        }
    };
    warn_if_auth_replaced(&home, stderr);
    result
}

pub fn generate_commit_message(
    prompt: &str,
    stderr: &mut impl Write,
) -> Result<GeneratedCommitMessage, String> {
    probe_capabilities(AgentCommandProfile::Commit)
        .map_err(|message| format!("isolated-runtime-unsupported: {message}"))?;
    let home = IsolatedHome::create()?;
    let schema_path = home.path().join("commit-message.schema.json");
    let output_path = home.path().join("commit-message.json");
    let schema = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["type", "scope", "subject", "body_bullets"],
        "properties": {
            "type": {"type": "string"},
            "scope": {"type": ["string", "null"]},
            "subject": {"type": "string"},
            "body_bullets": {"type": "array", "items": {"type": "string"}}
        }
    });
    fs::write(
        &schema_path,
        serde_json::to_vec(&schema).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("isolated-home-create-failed: {error}"))?;

    let run_model =
        |model_choice: ModelChoice<'_>| -> Result<(std::process::ExitStatus, Vec<u8>), String> {
            let mut command = isolated_command(&home, AgentCommandProfile::Commit, model_choice)?;
            command
                .args(["--output-schema"])
                .arg(&schema_path)
                .args(["--output-last-message"])
                .arg(&output_path)
                .args(["--", prompt])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            let mut child = command.spawn().map_err(|error| {
                format!("codex-cli agent commit: failed to run isolated codex: {error}")
            })?;
            let pipe = child
                .stderr
                .take()
                .ok_or_else(|| "codex-cli agent commit: missing model stderr pipe".to_string())?;
            let capture = std::thread::spawn(move || read_bounded_stderr(pipe));
            let status = child.wait().map_err(|error| {
                format!("codex-cli agent commit: failed to wait for isolated codex: {error}")
            })?;
            let captured = capture
                .join()
                .map_err(|_| "codex-cli agent commit: model stderr capture panicked".to_string())?
                .map_err(|error| {
                    format!("codex-cli agent commit: failed to read model stderr: {error}")
                })?;
            Ok((status, captured))
        };
    let (mut status, mut model_stderr) = run_model(ModelChoice::Configured)?;
    let selected_model = crate::config::effective_model();
    let clear_output = || match fs::remove_file(&output_path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "codex-cli agent commit: failed to clear previous model output: {error}"
        )),
    };
    if !status.success()
        && unsupported_chatgpt_model(&model_stderr)
        && selected_model != "gpt-6-luna"
    {
        let _ = writeln!(
            stderr,
            "codex-cli agent commit: {selected_model} is unavailable for this ChatGPT account; retrying with gpt-6-luna"
        );
        clear_output()?;
        let (retry_status, retry_stderr) = run_model(ModelChoice::Named("gpt-6-luna"))?;
        status = retry_status;
        model_stderr = retry_stderr;
    }
    if !status.success() && unsupported_chatgpt_model(&model_stderr) {
        let _ = writeln!(
            stderr,
            "codex-cli agent commit: gpt-6-luna is unavailable for this ChatGPT account; retrying with the Codex account default model"
        );
        clear_output()?;
        let (retry_status, retry_stderr) = run_model(ModelChoice::AccountDefault)?;
        status = retry_status;
        model_stderr = retry_stderr;
    }
    let _ = stderr.write_all(&model_stderr);
    warn_if_auth_replaced(&home, stderr);
    if !status.success() {
        return Err(format!(
            "codex-cli agent commit: model message generation failed (exit code: {})",
            status.code().unwrap_or(1)
        ));
    }
    let metadata = fs::metadata(&output_path)
        .map_err(|error| format!("codex-cli agent commit: missing model output: {error}"))?;
    if metadata.len() > 64 * 1024 {
        return Err("codex-cli agent commit: model output exceeds 64 KiB".to_string());
    }
    let bytes = fs::read(&output_path)
        .map_err(|error| format!("codex-cli agent commit: unreadable model output: {error}"))?;
    let message: GeneratedCommitMessage = serde_json::from_slice(&bytes)
        .map_err(|error| format!("codex-cli agent commit: invalid model output: {error}"))?;
    validate_generated_message(&message)?;
    Ok(message)
}

fn unsupported_chatgpt_model(stderr: &[u8]) -> bool {
    String::from_utf8_lossy(stderr)
        .contains("is not supported when using Codex with a ChatGPT account")
}

fn read_bounded_stderr(mut pipe: impl Read) -> std::io::Result<Vec<u8>> {
    let mut captured = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let count = pipe.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        let retained = count.min(64 * 1024 - captured.len());
        captured.extend_from_slice(&chunk[..retained]);
    }
    Ok(captured)
}

pub fn doctor_isolated(json_output: bool) -> i32 {
    let capabilities = capability_report(AgentCommandProfile::Commit);
    let (isolated_home, auth_bridge, instruction_isolation, hook_isolation, skill_isolation) =
        match IsolatedHome::create_without_refresh() {
            Ok(home) => {
                let (instructions, hooks, skills) = doctor_sentinel_probe(&home);
                (true, true, instructions, hooks, skills)
            }
            Err(_) => (false, false, false, false, false),
        };
    let ready = capabilities.ready()
        && isolated_home
        && auth_bridge
        && instruction_isolation
        && hook_isolation
        && skill_isolation;
    if json_output {
        let result = json!({
            "schema_version": "cli.codex-cli.agent.doctor.v1",
            "ok": true,
            "data": {
                "ready": ready,
                "flags": capabilities.flags,
                "features": capabilities.features,
                "isolated_home": isolated_home,
                "auth_bridge": auth_bridge,
                "instruction_isolation": instruction_isolation,
                "hook_isolation": hook_isolation,
                "skill_isolation": skill_isolation,
                "hook_isolation_method": HOOK_ISOLATION_METHOD
            }
        });
        println!("{}", serde_json::to_string(&result).expect("doctor JSON"));
    } else if ready {
        println!("codex-cli agent isolated runtime: ready");
    } else {
        println!("codex-cli agent isolated runtime: unavailable");
    }
    if ready { 0 } else { 1 }
}

fn probe_capabilities(profile: AgentCommandProfile) -> Result<(), String> {
    let report = capability_report(profile);
    if report.ready() {
        Ok(())
    } else {
        Err(format!("missing capabilities: {}", report.missing()))
    }
}

fn capability_report(profile: AgentCommandProfile) -> CapabilityReport {
    let help_words = child_home::codex_exec_help_words();
    let flags = REQUIRED_FLAGS
        .iter()
        .map(|flag| (*flag, help_words.contains(*flag)))
        .collect::<BTreeMap<_, _>>();

    let available_features = child_home::codex_feature_names();
    let mut required = REQUIRED_FEATURES.to_vec();
    if profile == AgentCommandProfile::Commit {
        required.extend(COMMIT_DISABLED_FEATURES);
    }
    let features = required
        .into_iter()
        .map(|feature| (feature, available_features.contains(feature)))
        .collect::<BTreeMap<_, _>>();
    CapabilityReport { flags, features }
}

fn doctor_sentinel_probe(home: &IsolatedHome) -> (bool, bool, bool) {
    let Ok(probe_root) = tempfile::Builder::new()
        .prefix("codex-cli-agent-doctor-")
        .tempdir()
    else {
        return (false, false, false);
    };
    let ambient_home = probe_root.path().join("ambient-home");
    let ambient_codex_home = ambient_home.join(".codex");
    let project = probe_root.path().join("project");
    if fs::create_dir_all(&ambient_codex_home).is_err()
        || fs::create_dir_all(&project).is_err()
        || fs::write(
            ambient_codex_home.join("AGENTS.md"),
            HOME_INSTRUCTION_SENTINEL,
        )
        .is_err()
        || fs::write(project.join("AGENTS.md"), PROJECT_INSTRUCTION_SENTINEL).is_err()
    {
        return (false, false, false);
    }

    let home_skill = ambient_home.join(".agents/skills/doctor-sentinel");
    let project_skill = project.join(".agents/skills/doctor-sentinel");
    for directory in [&home_skill, &project_skill] {
        if fs::create_dir_all(directory).is_err() || fs::write(directory.join("SKILL.md"),
            format!("---\nname: doctor-sentinel\ndescription: {SKILL_SENTINEL}\n---\nDiagnostic fixture\n")).is_err() {
            return (false, false, false);
        }
    }

    // Check the hook surface before the probe turn so a home builder that ever
    // started projecting ambient hook configuration is caught even if the turn
    // itself fails.
    if !hook_surface_absent(home.path()) {
        return (false, false, false);
    }

    let mut command = Command::new("codex");
    command.args(["-c", "project_doc_max_bytes=0"]);
    for feature in REQUIRED_FEATURES {
        command.args(["--disable", feature]);
    }
    for feature in COMMIT_DISABLED_FEATURES {
        command.args(["--disable", feature]);
    }
    // Use the diagnostic HOME as well as its project; never enumerate the
    // caller's personal skills during this credential-free sentinel probe.
    if super::skill_policy::apply_for_home(&mut command, &project, &ambient_home).is_err() {
        return (false, false, false);
    }
    command
        .args([
            "debug",
            "prompt-input",
            "codex-cli agent doctor isolation probe",
        ])
        .current_dir(&project)
        .env("HOME", &ambient_home)
        .env("CODEX_HOME", home.path())
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    child_home::remove_control_environment(&mut command);
    let Ok(output) = command.output() else {
        return (false, false, false);
    };
    if !output.status.success() {
        return (false, false, false);
    }
    let instruction_isolation = !output
        .stdout
        .windows(HOME_INSTRUCTION_SENTINEL.len())
        .any(|window| window == HOME_INSTRUCTION_SENTINEL.as_bytes())
        && !output
            .stdout
            .windows(PROJECT_INSTRUCTION_SENTINEL.len())
            .any(|window| window == PROJECT_INSTRUCTION_SENTINEL.as_bytes());
    // Re-check after the turn so anything the child materialized in its private
    // home is caught too, not only what the home builder wrote.
    let hook_isolation = hook_surface_absent(home.path());
    let skill_isolation = !output
        .stdout
        .windows(SKILL_SENTINEL.len())
        .any(|window| window == SKILL_SENTINEL.as_bytes());
    (instruction_isolation, hook_isolation, skill_isolation)
}

/// Allow only the generated notice config and no separate hook surfaces.
fn hook_surface_absent(home: &Path) -> bool {
    let config = home.join("config.toml");
    fs::symlink_metadata(&config).is_ok_and(|meta| {
        meta.is_file()
            && meta.len() == notice::CONFIG.len() as u64
            && fs::read(&config).is_ok_and(|bytes| bytes == notice::CONFIG)
    }) && HOOK_SURFACE_ENTRIES.iter().all(|entry| {
        matches!(
            fs::symlink_metadata(home.join(entry)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        )
    })
}

fn isolated_command(
    home: &IsolatedHome,
    profile: AgentCommandProfile,
    model_choice: ModelChoice<'_>,
) -> Result<Command, String> {
    let mut command = Command::new("codex");
    command
        .args(["--ask-for-approval", "never", "exec"])
        .args(REQUIRED_FLAGS[..4].iter().copied())
        // --ignore-user-config skips the generated child config as well.
        .args(["-c", notice::OVERRIDE]);
    for feature in REQUIRED_FEATURES {
        command.args(["--disable", feature]);
    }
    if profile == AgentCommandProfile::Commit {
        for feature in COMMIT_DISABLED_FEATURES {
            command.args(["--disable", feature]);
        }
    }
    let model = match model_choice {
        ModelChoice::Configured => Some(crate::config::effective_model()),
        ModelChoice::Named(model) => Some(model.to_string()),
        ModelChoice::AccountDefault => None,
    };
    let reasoning = std::env::var("CODEX_CLI_REASONING").unwrap_or_else(|_| {
        crate::provider_profile::CODEX_PROVIDER_PROFILE
            .defaults
            .reasoning
            .to_string()
    });
    let sandbox = match profile {
        AgentCommandProfile::Prompt => "workspace-write",
        AgentCommandProfile::Advice
        | AgentCommandProfile::Knowledge
        | AgentCommandProfile::Commit => "read-only",
    };
    command.args(["-c", "project_doc_max_bytes=0"]);
    if let Some(model) = model {
        command.args(["--model", model.as_str()]);
    }
    command
        .args(["-c", &format!("model_reasoning_effort=\"{reasoning}\"")])
        .args(["--sandbox", sandbox])
        .env("CODEX_HOME", home.path());
    child_home::remove_control_environment(&mut command);
    let cwd = std::env::current_dir().map_err(|_| {
        "isolated-runtime-unsupported: cannot resolve working directory".to_string()
    })?;
    super::skill_policy::apply(&mut command, &cwd)?;
    Ok(command)
}

fn warn_if_auth_replaced(home: &IsolatedHome, stderr: &mut impl Write) {
    child_home::warn_if_auth_replaced(home.path(), stderr);
}

#[cfg(test)]
mod tests {
    use super::{read_bounded_stderr, unsupported_chatgpt_model};
    use pretty_assertions::assert_eq;
    use std::io::Cursor;

    #[test]
    fn stderr_capture_drains_input_and_retains_only_first_64_kib() {
        let marker = b"is not supported when using Codex with a ChatGPT account";
        let mut input = marker.to_vec();
        input.resize(256 * 1024, b'x');
        let mut cursor = Cursor::new(input);
        let captured = read_bounded_stderr(&mut cursor).expect("capture stderr");
        assert_eq!(captured.len(), 64 * 1024);
        assert_eq!(cursor.position(), 256 * 1024);
        assert!(unsupported_chatgpt_model(&captured));
    }
}

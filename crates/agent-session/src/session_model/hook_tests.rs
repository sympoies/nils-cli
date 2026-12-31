use super::*;
use crate::load_session_record;
use nils_test_support::cmd::{CmdOptions, run_with};
use pretty_assertions::assert_eq;
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "fixture-policy"
version = "2026.11.24.1"

[[rules]]
id = "fixture.claude-activity"
products = ["claude"]
events = ["SessionStart", "UserPromptSubmit"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.activity.v1", reason_code = "activity-recorded" }
"#;

const ID: &str = "hook-fixture";
const CONVERSATION: &str = "primary-session";
const RUNTIME: &str = "hook-runtime";

fn claude_dispatch(root: &Path) -> (CliContext, impl Fn(Value)) {
    let context = CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    let mut record: SessionRecord = serde_json::from_value(json!({
        "schema_version": crate::SESSION_DOCUMENT_VERSION, "id": ID, "agent":"claude",
        "mode":"interactive", "cwd":root, "tmux_session":ID,
        "created_at":"2030-01-01T00:00:00Z", "updated_at":"2030-01-01T00:00:00Z",
        "agent_args":["--model","opus","--effort","high"],
        "runtime":{"kind":"tmux","tmux_session":ID,"generation":1,
            "started_at":"2030-01-01T00:00:00Z","launch_id":RUNTIME},
        "provider_resume":{"provider":"claude","session_id":CONVERSATION,
            "captured_at":"2030-01-01T00:00:00Z","capture_method":"fixture","resume_args":[]}
    }))
    .unwrap();
    ModelSettings::store_launch(&mut record);
    crate::write_session_record(&context, &record).unwrap();
    crate::activity::activate_runtime(&context, &record).unwrap();

    let root = root.canonicalize().unwrap();
    let policy = root.join("policy.toml");
    let config = root.join("config.toml");
    fs::write(&policy, POLICY).unwrap();
    let digest = Sha256::digest(POLICY.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    fs::write(&config, format!(
        "schema_version = \"agent-hook.config.v1\"\n[policy]\npath = {}\ndigest = \"sha256:{digest}\"\n",
        json!(policy)
    )).unwrap();
    for path in [&policy, &config] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let dispatcher = nils_test_support::bin::required_sibling("agent-hook", "nils-agent-hook");
    let helper = nils_test_support::bin::resolve("agent-session");
    let options = CmdOptions::new()
        .without_ambient_managed_session_env()
        .with_env_remove_prefix("AGENT_HOOK_")
        .with_env_remove_prefix("CLAUDE_")
        .with_env_remove_prefix("XDG_")
        .with_cwd(&root)
        .with_env("HOME", root.to_str().unwrap())
        .with_env("AGENT_SESSION_BIN", helper.to_str().unwrap())
        .with_env("AGENT_SESSION_ID", ID)
        .with_env("AGENT_SESSION_RUNTIME_ID", RUNTIME)
        .with_env(
            "AGENT_SESSION_STATE_DIR",
            context.state_dir.to_str().unwrap(),
        );
    let dispatch = move |mut event: Value| {
        event["session_id"] = json!(CONVERSATION);
        let result = run_with(
            &dispatcher,
            &[
                "--config",
                config.to_str().unwrap(),
                "dispatch",
                "--product",
                "claude",
                "--format",
                "json",
            ],
            &options.clone().with_stdin_str(&event.to_string()),
        );
        assert_eq!(result.code, 0, "{}", result.stdout_text());
        assert_eq!(
            result.stdout_json()["data"]["reasons"][0]["code"],
            "activity-recorded"
        );
    };
    (context, dispatch)
}

#[test]
fn relaunch_settings_first_projected_switch_selects_the_target() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, dispatch) = claude_dispatch(tmp.path());
    dispatch(json!({"hook_event_name":"SessionStart","source":"startup"}));
    dispatch(json!({"hook_event_name":"UserPromptSubmit","to_model":"sonnet"}));
    let mut record = load_session_record(&context, ID).unwrap();
    assert_eq!(
        ModelSettings::for_record(&record).model.as_deref(),
        Some("sonnet")
    );
    relaunch::apply(&mut record);
    assert_eq!(record.agent_args[1], "sonnet");
}

#[test]
fn relaunch_settings_first_resolution_keeps_observed_effort() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, dispatch) = claude_dispatch(tmp.path());
    dispatch(json!({"hook_event_name":"SessionStart","source":"startup"}));
    dispatch(json!({"hook_event_name":"UserPromptSubmit","effort":"medium"}));
    let current = || load_session_record(&context, ID).unwrap();
    assert_eq!(
        ModelSettings::for_record(&current())
            .reasoning_effort
            .as_deref(),
        Some("medium")
    );
    dispatch(json!({"hook_event_name":"UserPromptSubmit","model":"claude-opus-4-6"}));
    let mut record = current();
    assert_eq!(
        ModelSettings::for_record(&record).model.as_deref(),
        Some("claude-opus-4-6")
    );
    relaunch::apply(&mut record);
    assert_eq!(record.agent_args, ["--model", "opus", "--effort", "medium"]);

    dispatch(json!({"hook_event_name":"UserPromptSubmit","model":"claude-sonnet-4-6"}));
    assert_eq!(ModelSettings::for_record(&current()).reasoning_effort, None);
}

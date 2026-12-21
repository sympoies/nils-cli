mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use support::Fixture;

const POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"

[[rules]]
id = "runtime.tool"
products = ["claude"]
events = ["PreToolUse", "PostToolUse", "PostToolUseFailure"]
matcher = "Bash"
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "decision.allow.v1", reason_code = "tool" }
"#;

const EVENTS: [&str; 3] = ["PreToolUse", "PostToolUse", "PostToolUseFailure"];
// Exact command emitted by provider_entrypoint::command at 4610d61d.
const PRIOR_COMMAND: &str = include_str!("fixtures/claude-selector-4610d61d.txt");

fn setup(fixture: &Fixture, action: &str) -> Value {
    let args = ["setup", "--product", "claude", "--format", "json"];
    let preview = fixture.run(&[&args[..], &["--dry-run"]].concat(), None);
    assert_eq!(preview.code, 0, "{}", preview.stdout_json());
    let plan = preview.stdout_json();
    let digest = plan["data"]["plan_digest"].as_str().unwrap();
    let args = [&args[..], &[action, "--expected-plan-digest", digest]].concat();
    let applied = fixture.run(&args, None);
    assert_eq!(applied.code, 0, "{}", applied.stderr_text());
    applied.stdout_json()["data"].clone()
}

#[test]
fn claude_setup_dispatches_once_per_matcher_after_selector_migration() {
    for action in ["--apply", "--repair"] {
        let fixture = Fixture::new(POLICY);
        let settings = fixture.home.join(".claude/settings.json");
        fs::create_dir(settings.parent().unwrap()).unwrap();
        let current =
            nils_common::provider_entrypoint::command(true, &["dispatch", "--product", "claude"]);
        let managed = json!({"type":"command", "command":current, "timeout":60});
        let mut input = json!({"hooks":{}});
        for event in EVENTS {
            input["hooks"][event] = json!([
                {"matcher":"Bash", "hooks":[{"type":"command", "command":PRIOR_COMMAND, "timeout":60}]},
                {"matcher":"Bash", "hooks":[managed]}
            ]);
        }
        let user_group = json!({"matcher":"Edit", "hooks":[
            {"type":"command", "command":PRIOR_COMMAND.replacen("40", "41", 1), "timeout":60},
            {"type":"command", "command":"custom-hook", "timeout":60}
        ]});
        input["hooks"]["PreToolUse"]
            .as_array_mut()
            .unwrap()
            .push(user_group.clone());
        fs::write(&settings, input.to_string()).unwrap();
        Fixture::set_private(&settings);

        // Run the installed commands against a private recorder, with no host overrides.
        let recorder = fixture.root.join("agent-hook");
        fs::write(&recorder, "#!/bin/sh\necho \"$*\"\n").unwrap();
        fs::set_permissions(&recorder, fs::Permissions::from_mode(0o700)).unwrap();
        let first = setup(&fixture, action);
        let bytes = fs::read(&settings).unwrap();
        let result: Value = serde_json::from_slice(&bytes).unwrap();
        let counts = EVENTS.map(|event| {
            let mut count = 0;
            for group in result["hooks"][event].as_array().unwrap() {
                if group["matcher"] != "Bash" {
                    continue;
                }
                for hook in group["hooks"].as_array().unwrap() {
                    let output = Command::new("/bin/sh")
                        .env_clear()
                        .env("AGENT_RUNTIME_TRUSTED_CLI_ROOT", &fixture.root)
                        .args(["-c", hook["command"].as_str().unwrap()])
                        .output()
                        .unwrap();
                    assert!(output.status.success());
                    assert_eq!(output.stdout, b"dispatch --product claude\n");
                    count += 1;
                }
            }
            count
        });
        assert_eq!(counts, [1, 1, 1], "{action} dispatches for {EVENTS:?}");
        assert_eq!(first["changed"], true);
        for event in EVENTS {
            let groups = result["hooks"][event].as_array().unwrap();
            assert!(groups.contains(&json!({"matcher":"Bash","hooks":[managed]})));
        }
        assert!(
            result["hooks"]["PreToolUse"]
                .as_array()
                .unwrap()
                .contains(&user_group)
        );
        assert_eq!(setup(&fixture, action)["changed"], false);
        assert_eq!(fs::read(&settings).unwrap(), bytes);
    }
}

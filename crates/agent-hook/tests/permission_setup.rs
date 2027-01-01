mod support;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};
use std::fs;
use support::Fixture;
const PERMISSION_POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.11.14.1"
[[rules]]
id = "session.activity"
products = ["claude"]
events = ["PermissionRequest", "PreToolUse"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.activity.v1", reason_code = "activity-recorded" }
"#;
#[test]
fn permission_hook_setup_refreshes_stale_timeout_and_reports_drift() {
    let fixture = Fixture::new(PERMISSION_POLICY);
    let apply = || {
        let preview = fixture.run(
            &[
                "setup",
                "--product",
                "claude",
                "--dry-run",
                "--format",
                "json",
            ],
            None,
        );
        assert_eq!(preview.code, 0, "{}", preview.stderr_text());
        let digest = preview.stdout_json()["data"]["plan_digest"]
            .as_str()
            .unwrap()
            .to_string();
        let result = fixture.run(
            &[
                "setup",
                "--product",
                "claude",
                "--apply",
                "--expected-plan-digest",
                &digest,
                "--format",
                "json",
            ],
            None,
        );
        assert_eq!(result.code, 0, "{}", result.stderr_text());
    };
    apply();
    let path = fixture.home.join(".claude/settings.json");
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        config["hooks"]["PermissionRequest"][0]["hooks"][0]["timeout"],
        600
    );
    assert_eq!(config["hooks"]["PreToolUse"][0]["hooks"][0]["timeout"], 60);
    config["hooks"]["PermissionRequest"][0]["hooks"][0]["timeout"] = json!(60);
    fs::write(&path, config.to_string()).unwrap();
    let preview = fixture.run(
        &[
            "setup",
            "--product",
            "claude",
            "--dry-run",
            "--format",
            "json",
        ],
        None,
    );
    assert_eq!(preview.stdout_json()["data"]["status"], "drifted");
    apply();
    let config: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        config["hooks"]["PermissionRequest"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        config["hooks"]["PermissionRequest"][0]["hooks"][0]["timeout"],
        600
    );
}

const PRIOR_COMMAND: &str = include_str!("fixtures/claude-selector-4610d61d.txt");

#[test]
fn permission_request_removes_obsolete_selector_at_sixty_seconds() {
    let fixture = Fixture::new(PERMISSION_POLICY);
    let settings = fixture.home.join(".claude/settings.json");
    let args = ["setup", "--product", "claude", "--format", "json"];
    let apply = [&args[..], &["--apply"]].concat();
    assert_eq!(fixture.run(&apply, None).code, 0);
    let original = fs::read(&settings).unwrap();
    let mut input: Value = serde_json::from_slice(&original).unwrap();
    input["hooks"]["PermissionRequest"]
        .as_array_mut()
        .unwrap()
        .push(json!({"hooks":[{"type":"command","command":PRIOR_COMMAND,"timeout":60}]}));
    fs::write(&settings, input.to_string()).unwrap();

    let doctor = fixture.run(&["doctor", "--product", "claude", "--format", "json"], None);
    assert_eq!(doctor.code, 0);
    assert_eq!(doctor.stdout_json()["data"][0]["status"], "drifted");
    let preview = fixture
        .run(&[&args[..], &["--dry-run"]].concat(), None)
        .stdout_json();
    let plan = &preview["data"];
    assert_eq!(plan["apply_allowed"], false);
    assert_eq!(fixture.run(&apply, None).code, 65);
    assert_eq!(fs::read_to_string(&settings).unwrap(), input.to_string());
    let digest = plan["plan_digest"].as_str().unwrap();
    let reviewed = [&apply[..], &["--expected-plan-digest", digest]].concat();
    let result = fixture.run(&reviewed, None);
    assert_eq!(result.code, 0, "{}", result.stdout_json());
    let bytes = fs::read(&settings).unwrap();
    let output: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        output["hooks"]["PermissionRequest"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "PermissionRequest dispatch groups"
    );
    let hook = &output["hooks"]["PermissionRequest"][0]["hooks"][0];
    assert_eq!(hook["timeout"], 600);
    assert_eq!(
        hook["command"],
        nils_common::provider_entrypoint::command(true, &["dispatch", "--product", "claude"])
    );
    assert_eq!(bytes, original);
    assert_eq!(plan["would_change"], true);
    assert_eq!(
        fixture.run(&apply, None).stdout_json()["data"]["changed"],
        false
    );
    assert_eq!(fs::read(&settings).unwrap(), bytes);
}

#[test]
fn permission_migration_keeps_custom_handlers_and_unknown_timeouts() {
    let fixture = Fixture::new(PERMISSION_POLICY);
    let path = fixture.home.join(".claude/settings.json");
    let edited = PRIOR_COMMAND.replacen("40", "41", 1);
    assert_ne!(PRIOR_COMMAND, edited);
    let user = json!({"hooks":[
        {"type":"command","command":PRIOR_COMMAND,"timeout":61},
        {"type":"command","command":PRIOR_COMMAND,"timeout":10},
        {"type":"command","command":PRIOR_COMMAND,"timeout":60,"async":true},
        {"type":"command","command":edited,"timeout":60},
        {"type":"command","command":"user-hook --keep","timeout":600}
    ]});
    let input = json!({"hooks":{"PermissionRequest":[user,{"hooks":[
        {"type":"command","command":PRIOR_COMMAND,"timeout":600}
    ]}]}});
    fs::create_dir(path.parent().unwrap()).unwrap();
    fs::write(&path, input.to_string()).unwrap();
    Fixture::set_private(&path);
    let args = ["setup", "--product", "claude", "--format", "json"];
    let preview = fixture
        .run(&[&args[..], &["--dry-run"]].concat(), None)
        .stdout_json();
    let digest = preview["data"]["plan_digest"].as_str().unwrap();
    let apply = [&args[..], &["--apply", "--expected-plan-digest", digest]].concat();
    assert_eq!(fixture.run(&apply, None).code, 0);
    let output: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let groups = output["hooks"]["PermissionRequest"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0], user);
    assert_eq!(groups[1]["hooks"][0]["timeout"], 600);
}

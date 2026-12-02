mod support;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use support::Fixture;

const POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"
[[rules]]
id = "runtime.session-start"
products = ["claude"]
events = ["SessionStart"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "runtime-kit.handler.v1", handler_id = "session-start-healthcheck" }
"#;

#[test]
fn dispatch_executes_handler_with_symlinked_provider_config() {
    let fixture = Fixture::new_with_trusted_parents(POLICY);
    let shared = fixture.home.join(".claude");
    let account = fixture.root.join("account");
    fs::create_dir_all(shared.join("hooks")).unwrap();
    fs::create_dir_all(&account).unwrap();
    let handler = shared.join("hooks/session-start-healthcheck.sh");
    fs::write(
        &handler,
        "#!/bin/sh\nprintf '{\"systemMessage\":\"handler-ran\"}\\n'\n",
    )
    .unwrap();
    fs::set_permissions(&handler, fs::Permissions::from_mode(0o755)).unwrap();
    let settings = shared.join("settings.json");
    fs::write(&settings, "{}\n").unwrap();
    Fixture::set_private(&settings);
    symlink(&settings, account.join("settings.json")).unwrap();
    let account = account.to_str().unwrap();
    let result = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(r#"{"hook_event_name":"SessionStart","source":"startup"}"#),
        &[("CLAUDE_CONFIG_DIR", account)],
    );
    assert_eq!(result.code, 0, "{}", result.stdout_text());
    assert_eq!(
        result.stdout_json()["data"]["reasons"][0]["code"],
        "session-start-healthcheck"
    );
}

#[test]
fn doctor_accepts_symlinked_provider_config() {
    let fixture = Fixture::new_with_trusted_parents(POLICY);
    let shared = fixture.home.join(".claude");
    let account = fixture.root.join("account");
    fs::create_dir_all(shared.join("hooks")).unwrap();
    fs::create_dir_all(&account).unwrap();
    let handler = shared.join("hooks/session-start-healthcheck.sh");
    fs::write(&handler, "#!/bin/sh\nprintf '{}\\n'\n").unwrap();
    fs::set_permissions(&handler, fs::Permissions::from_mode(0o755)).unwrap();
    let installed = fixture.run(
        &[
            "setup",
            "--product",
            "claude",
            "--apply",
            "--format",
            "json",
        ],
        None,
    );
    assert_eq!(installed.code, 0, "{}", installed.stdout_text());
    symlink(
        shared.join("settings.json"),
        fixture.root.join("intermediate.json"),
    )
    .unwrap();
    symlink("../intermediate.json", account.join("settings.json")).unwrap();
    let result = fixture.run_with_env(
        &["doctor", "--product", "claude", "--format", "json"],
        None,
        &[("CLAUDE_CONFIG_DIR", account.to_str().unwrap())],
    );
    assert_eq!(result.code, 0, "{}", result.stdout_text());
    fs::write(shared.join("settings.json"), "{}\n").unwrap();
    let applied = fixture.run_with_env(
        &[
            "setup",
            "--product",
            "claude",
            "--apply",
            "--format",
            "json",
        ],
        None,
        &[("CLAUDE_CONFIG_DIR", account.to_str().unwrap())],
    );
    assert_eq!(applied.code, 0, "{}", applied.stdout_text());
    assert!(
        fs::symlink_metadata(account.join("settings.json"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::read_to_string(shared.join("settings.json"))
            .unwrap()
            .contains("dispatch")
    );
}

#[test]
fn doctor_rejects_unsafe_symlink_targets() {
    let fixture = Fixture::new_with_trusted_parents(POLICY);
    let account = fixture.root.join("account");
    let target = fixture.root.join("settings.json");
    fs::create_dir_all(&account).unwrap();
    fs::write(&target, "{}\n").unwrap();
    Fixture::set_private(&target);
    let link = account.join("settings.json");
    let run = || {
        fixture.run_with_env(
            &["doctor", "--product", "claude", "--format", "json"],
            None,
            &[("CLAUDE_CONFIG_DIR", account.to_str().unwrap())],
        )
    };
    symlink(&target, &link).unwrap();
    for mode in [0o620, 0o602] {
        fs::set_permissions(&target, fs::Permissions::from_mode(mode)).unwrap();
        let result = run();
        assert_eq!(
            result.stdout_json()["error"]["code"],
            "provider-config-untrusted"
        );
    }
    Fixture::set_private(&target);
    fs::set_permissions(&account, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(
        run().stdout_json()["error"]["code"],
        "provider-config-untrusted"
    );
    fs::set_permissions(&account, fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_file(&link).unwrap();
    let unsafe_dir = fixture.root.join("unsafe");
    fs::create_dir(&unsafe_dir).unwrap();
    fs::write(unsafe_dir.join("target.json"), "{}\n").unwrap();
    Fixture::set_private(&unsafe_dir.join("target.json"));
    fs::set_permissions(&unsafe_dir, fs::Permissions::from_mode(0o777)).unwrap();
    symlink(unsafe_dir.join("target.json"), &link).unwrap();
    assert_eq!(
        run().stdout_json()["error"]["code"],
        "provider-config-untrusted"
    );
    fs::remove_file(&link).unwrap();
    fs::write(&target, vec![b' '; 1024 * 1024 + 1]).unwrap();
    symlink(&target, &link).unwrap();
    assert_eq!(
        run().stdout_json()["error"]["code"],
        "provider-config-untrusted"
    );
    fs::remove_file(&link).unwrap();
    symlink(account.join("missing"), &link).unwrap();
    assert_eq!(
        run().stdout_json()["error"]["code"],
        "provider-config-untrusted"
    );
    fs::remove_file(&link).unwrap();
    symlink(&link, &link).unwrap();
    assert_eq!(
        run().stdout_json()["error"]["code"],
        "provider-config-untrusted"
    );
}

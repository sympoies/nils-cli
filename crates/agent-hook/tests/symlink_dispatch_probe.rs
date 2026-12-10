mod support;

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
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

const CODEX_POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"
[[rules]]
id = "runtime.pre-edit"
products = ["codex"]
events = ["PreToolUse"]
matcher = "Write"
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "decision.allow.v1", reason_code = "pre-edit" }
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
    fs::set_permissions(
        shared.join("settings.json"),
        fs::Permissions::from_mode(0o640),
    )
    .unwrap();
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
    assert_eq!(
        fs::metadata(shared.join("settings.json")).unwrap().mode() & 0o777,
        0o640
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
    fs::set_permissions(&account, fs::Permissions::from_mode(0o775)).unwrap();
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
    let bytes = fs::read(unsafe_dir.join("target.json")).unwrap();
    let apply = fixture.run_with_env(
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
    assert_eq!(
        apply.stdout_json()["error"]["code"],
        "provider-config-untrusted"
    );
    assert_eq!(fs::read(unsafe_dir.join("target.json")).unwrap(), bytes);
    fs::remove_file(&link).unwrap();
    let intermediate = unsafe_dir.join("intermediate");
    symlink(&target, &intermediate).unwrap();
    symlink(&intermediate, &link).unwrap();
    assert_eq!(
        run().stdout_json()["error"]["code"],
        "provider-config-untrusted"
    );
    fs::remove_file(&link).unwrap();
    symlink(&account, &link).unwrap();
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

#[test]
fn removal_preserves_shared_claude_settings_target() {
    let fixture = Fixture::new_with_trusted_parents(POLICY);
    let shared = fixture.home.join(".claude");
    let account = fixture.root.join("account");
    fs::create_dir_all(shared.join("hooks")).unwrap();
    fs::create_dir_all(&account).unwrap();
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
    let target = shared.join("settings.json");
    let link = account.join("settings.json");
    symlink(&target, &link).unwrap();
    let env = [("CLAUDE_CONFIG_DIR", account.to_str().unwrap())];
    let preview = fixture.run_with_env(
        &[
            "setup",
            "--product",
            "claude",
            "--remove",
            "--dry-run",
            "--format",
            "json",
        ],
        None,
        &env,
    );
    assert_eq!(preview.code, 0, "{}", preview.stdout_text());
    let value = preview.stdout_json();
    let digest = value["data"]["plan_digest"].as_str().unwrap();
    let removed = fixture.run_with_env(
        &[
            "setup",
            "--product",
            "claude",
            "--remove",
            "--expected-plan-digest",
            digest,
            "--format",
            "json",
        ],
        None,
        &env,
    );
    assert_eq!(removed.code, 0, "{}", removed.stdout_text());
    assert!(target.is_file());
    assert!(link.is_symlink());
    assert!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&target).unwrap())
            .unwrap()
            .is_object()
    );
}

#[test]
fn codex_removal_preserves_shared_empty_toml_target() {
    use pretty_assertions::assert_eq;
    let fixture = Fixture::new_with_trusted_parents(CODEX_POLICY);
    let codex = fixture.root.join("codex");
    fs::create_dir_all(&codex).unwrap();
    let target = fixture.root.join("shared-config.toml");
    fs::write(&target, "").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    let link = codex.join("config.toml");
    symlink(&target, &link).unwrap();
    let env = [("CODEX_HOME", codex.to_str().unwrap())];
    let installed = fixture.run_with_env(
        &["setup", "--product", "codex", "--apply", "--format", "json"],
        None,
        &env,
    );
    assert_eq!(installed.code, 0, "{}", installed.stdout_text());
    assert!(
        fs::read_to_string(&target)
            .unwrap()
            .contains("agent-hook:provider-ingress:v1"),
        "the installed block must land in the shared target"
    );
    let preview = fixture.run_with_env(
        &[
            "setup",
            "--product",
            "codex",
            "--remove",
            "--dry-run",
            "--format",
            "json",
        ],
        None,
        &env,
    );
    assert_eq!(preview.code, 0, "{}", preview.stdout_text());
    let value = preview.stdout_json();
    let digest = value["data"]["plan_digest"].as_str().unwrap();
    let removed = fixture.run_with_env(
        &[
            "setup",
            "--product",
            "codex",
            "--remove",
            "--expected-plan-digest",
            digest,
            "--format",
            "json",
        ],
        None,
        &env,
    );
    assert_eq!(removed.code, 0, "{}", removed.stdout_text());
    // An empty file is the empty TOML form, the counterpart of the `{}`
    // written for an emptied JSON target; the link and its mode survive.
    assert!(link.is_symlink());
    assert!(target.is_file());
    assert_eq!(fs::read(&target).unwrap(), Vec::<u8>::new());
    assert_eq!(
        fs::metadata(&target).unwrap().mode() & 0o777,
        0o640,
        "removal must preserve the shared target mode"
    );
}

#[test]
fn codex_migration_preserves_shared_empty_hooks_target() {
    let fixture = Fixture::new_with_trusted_parents(POLICY);
    let codex = fixture.root.join("codex");
    fs::create_dir_all(&codex).unwrap();
    let target = fixture.root.join("shared-hooks.json");
    fs::write(&target, r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"agent-session activity hook --agent codex","timeout":5}]}]}}"#).unwrap();
    Fixture::set_private(&target);
    let link = codex.join("hooks.json");
    symlink(&target, &link).unwrap();
    let env = [("CODEX_HOME", codex.to_str().unwrap())];
    let preview = fixture.run_with_env(
        &[
            "setup",
            "--product",
            "codex",
            "--dry-run",
            "--format",
            "json",
        ],
        None,
        &env,
    );
    assert_eq!(preview.code, 0, "{}", preview.stdout_text());
    let value = preview.stdout_json();
    let digest = value["data"]["plan_digest"].as_str().unwrap();
    let applied = fixture.run_with_env(
        &[
            "setup",
            "--product",
            "codex",
            "--apply",
            "--expected-plan-digest",
            digest,
            "--format",
            "json",
        ],
        None,
        &env,
    );
    assert_eq!(applied.code, 0, "{}", applied.stdout_text());
    assert!(target.is_file());
    assert!(link.is_symlink());
    assert!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&target).unwrap())
            .unwrap()
            .is_object()
    );
}

#[test]
fn foreign_owned_symlink_target_is_refused() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let fixture = Fixture::new_with_trusted_parents(POLICY);
    let account = fixture.root.join("account");
    fs::create_dir_all(&account).unwrap();
    let target = fs::canonicalize("/usr/bin/env").unwrap();
    let metadata = fs::metadata(&target).unwrap();
    assert_eq!(metadata.uid(), 0);
    assert_eq!(metadata.mode() & 0o022, 0);
    symlink(target, account.join("settings.json")).unwrap();
    let result = fixture.run_with_env(
        &["doctor", "--product", "claude", "--format", "json"],
        None,
        &[("CLAUDE_CONFIG_DIR", account.to_str().unwrap())],
    );
    assert_eq!(
        result.stdout_json()["error"]["code"],
        "provider-config-untrusted"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn foreign_owned_intermediate_link_is_refused() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let fixture = Fixture::new_with_trusted_parents(POLICY);
    let account = fixture.root.join("account");
    fs::create_dir_all(&account).unwrap();
    let target = fixture.root.join("settings.json");
    fs::write(&target, "{}\n").unwrap();
    Fixture::set_private(&target);
    assert_eq!(fs::symlink_metadata("/proc/self").unwrap().uid(), 0);
    symlink(
        "/proc/self/cwd/settings.json",
        account.join("settings.json"),
    )
    .unwrap();
    let result = fixture.run_with_env(
        &["doctor", "--product", "claude", "--format", "json"],
        None,
        &[("CLAUDE_CONFIG_DIR", account.to_str().unwrap())],
    );
    assert_eq!(
        result.stdout_json()["error"]["code"],
        "provider-config-untrusted"
    );
}

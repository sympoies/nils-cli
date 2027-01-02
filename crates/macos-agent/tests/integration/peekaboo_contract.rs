use std::path::PathBuf;

use pretty_assertions::assert_eq;

use tempfile::TempDir;

use crate::common;

#[test]
fn root_help_exposes_only_the_peekaboo_adapter_surface() {
    let harness = common::MacosAgentHarness::new();
    let cwd = TempDir::new().expect("tempdir");

    let out = harness.run(cwd.path(), &["--help"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr_text());

    let help = format!("{}{}", out.stdout_text(), out.stderr_text());
    for command in [
        "backend",
        "doctor",
        "capabilities",
        "exec",
        "mcp",
        "journal",
    ] {
        assert!(
            help.contains(command),
            "missing new adapter command: {command}"
        );
    }
    for retired in [
        "preflight",
        "input-source",
        "ax",
        "observe",
        "profile",
        "scenario",
    ] {
        assert!(
            !help.contains(&format!("\n  {retired}")),
            "retired engine command still exposed: {retired}"
        );
    }
}

#[test]
fn readme_maps_every_retired_public_surface_to_the_adapter_v2_boundary() {
    let readme =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("README.md"))
            .expect("README");
    for required in [
        "## Migrating from the native engine",
        "`preflight` → `doctor --strict`",
        "`windows`, `apps`, `window`, `input`, `input-source`, and `ax`",
        "`observe`, `debug`, `wait`, and `profile`",
        "Peekaboo v4 removed the `.peekaboo.json` runner",
        "`macos-agent.adapter.v3`",
        "exit codes",
        "nils-cli v1.22.6",
    ] {
        assert!(
            readme.contains(required),
            "missing migration contract: {required}"
        );
    }
}

#[test]
fn repository_contains_a_complete_immutable_peekaboo_lock() {
    let lock_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("peekaboo-lock.json");
    let raw = std::fs::read_to_string(&lock_path)
        .unwrap_or_else(|err| panic!("required Peekaboo lock is missing: {err}"));
    let lock: serde_json::Value = serde_json::from_str(&raw).expect("lock must be valid JSON");

    assert_eq!(lock["schema_version"], 2);
    assert_eq!(lock["repository"], "https://github.com/openclaw/Peekaboo");
    assert_eq!(lock["tag"], "v4.11.1");
    assert_eq!(lock["commit"], "587d099aebfad9b5b8764858f3b301d0fe800632");
    assert_eq!(lock["minimum_macos"], "15.0");
    assert_eq!(lock["assets"].as_array().map(Vec::len), Some(2));
    assert_eq!(lock["assets"][0]["notarization"]["policy"], "required");
    assert_eq!(lock["assets"][1]["notarization"]["policy"], "required");
    assert_eq!(
        lock["assets"][0]["runtime_libraries"],
        serde_json::json!([{
            "name":"libswiftCompatibilitySpan.dylib",
            "sha256":"158dcbbd2908621c8639f20136368c367ea38fa316ba979ee5c1903379c97c6b",
            "architectures":["arm64", "x86_64"]
        }])
    );
    assert_eq!(lock["rollback_releases"].as_array().map(Vec::len), Some(3));
    assert_eq!(lock["rollback_releases"][0]["tag"], "v4.4.0");
    assert_eq!(
        lock["rollback_releases"][0]["commit"],
        "d82dbd88832688252cbed2254af6433ed9699abd"
    );
    assert_eq!(lock["rollback_releases"][1]["tag"], "v4.8.0");
    assert_eq!(
        lock["rollback_releases"][1]["commit"],
        "4d43dc9d80cd2aa3787a27f54b76d692db1dcf8f"
    );
    assert_eq!(lock["rollback_releases"][2]["tag"], "v4.9.6");
    assert_eq!(
        lock["rollback_releases"][2]["commit"],
        "e08807d08c956471012b595a4d2bddb4dc8031ea"
    );
    for asset in lock["assets"].as_array().expect("assets") {
        assert_eq!(
            asset["architectures"],
            serde_json::json!(["arm64", "x86_64"])
        );
    }
    for (index, archive, executable) in [
        (
            0,
            "12dcda62c5120eaabef1343e52ce5f0491110c5eaf759b7b58bb88bcb8883517",
            "0f398eb4a8be3d907b82be2d4d9b1d6965f550f87e5ca2681e94824eb00f1e7f",
        ),
        (
            1,
            "01bb2b6c7ecec784c146a7b832f24549235c6aa05397e1e24205b882add697ee",
            "68ccf8d170d6fc0c22eff3fd84a2a754113fccc69592d7b0d51c8f47dd454bb2",
        ),
    ] {
        assert_eq!(lock["assets"][index]["sha256"], archive);
        assert_eq!(lock["assets"][index]["executable_sha256"], executable);
    }
    assert_eq!(
        lock["upgrade_from_releases"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(lock["upgrade_from_releases"][0]["tag"], "v3.9.3");
    assert_eq!(lock["upgrade_from_releases"][1]["tag"], "v4.2.2");
    let probe_ids = lock["required_capability_probes"]
        .as_array()
        .expect("probe array")
        .iter()
        .map(|probe| probe["id"].as_str().expect("probe id"))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        probe_ids,
        std::collections::BTreeSet::from([
            "action",
            "bridge",
            "click",
            "mcp_stdio",
            "observation",
            "permissions",
            "press",
            "tools",
            "verification",
            "version",
        ])
    );
}

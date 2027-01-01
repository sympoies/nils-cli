use super::support::{StubEnv, parse_envelope, run_forge_cli, run_forge_cli_in};
use nils_test_support::fixture::Fixture;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::fs;

#[test]
fn config_check_is_offline_and_reads_only_the_checkout() {
    let stub = StubEnv::new();
    let fixture = Fixture::new();
    let root = fixture.temp_dir().join("checkout");
    assert!(
        fixture
            .git_command(fixture.temp_dir())
            .args(["init", "-q"])
            .arg(&root)
            .status()
            .unwrap()
            .success()
    );
    let nested = root.join("src");
    fs::create_dir(&nested).unwrap();
    let global = stub.tempdir.path().join("xdg-config/forge-cli");
    fs::create_dir_all(&global).unwrap();
    for file in [
        global.join("config.toml"),
        fixture.temp_dir().join(".forge-cli.toml"),
    ] {
        fs::write(file, "[merge]\ndelete_branch = 1").unwrap();
    }
    let check = |format| {
        run_forge_cli_in(
            &stub,
            &["config", "check", "--format", format],
            Some(&nested),
        )
    };
    let missing = check("text");
    assert_eq!(missing.code, 0);
    assert!(missing.stdout.contains("No .forge-cli.toml found"));
    let file = root.join(".forge-cli.toml");
    assert!(!file.exists());
    fs::create_dir(&file).unwrap();
    let unreadable = check("json");
    assert_eq!(unreadable.code, 65);
    assert!(
        unreadable
            .stdout
            .contains("invalid-config-value:read_error:")
    );
    fs::remove_dir(&file).unwrap();
    let clean = "[review_handoff]\nsupervisors = ['role:build-captain']";
    fs::write(&file, clean).unwrap();
    let out = check("json");
    assert_eq!(out.code, 0, "{}", out.stdout);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["schema_version"], "cli.forge-cli.config.check.v1");
    assert_eq!(envelope["data"]["found"], true);
    assert!(envelope.get("warnings").is_none());
    assert_eq!(fs::read_to_string(&file).unwrap(), clean);
    fs::write(&file, "[merge]\nfuture = true").unwrap();
    let out = check("json");
    assert_eq!(out.code, 0);
    assert_eq!(
        parse_envelope(&out.stdout)["warnings"],
        json!(["unknown-config-key:merge.future"])
    );
    let effect = run_forge_cli(
        &stub,
        &[
            "operation-effect",
            "--format",
            "json",
            "--",
            "config",
            "check",
        ],
    );
    let data = &parse_envelope(&effect.stdout)["data"];
    assert_eq!(data["effect"], "read_only");
    assert_eq!(data["provider_effect"], "none");
}

#[test]
fn config_check_reports_all_warnings_without_selector_values() {
    let stub = StubEnv::new();
    let file = stub.tempdir.path().join(".forge-cli.toml");
    for (contents, warnings) in [
        (
            "[review_handoff]\nsupervisors = ['role:build-captain', 'role:bad role', 42, 'wrong:quartz', 'sha256:short']\nfuture = true",
            vec![
                "unknown-config-key:review_handoff.future",
                "invalid-config-value:review_handoff.supervisors.1:prefix=role: length=13",
                "invalid-config-value:review_handoff.supervisors.2:not_a_string",
                "invalid-config-value:review_handoff.supervisors.3:prefix=unknown length=12",
                "invalid-config-value:review_handoff.supervisors.4:prefix=sha256: length=12",
            ],
        ),
        (
            "[review_handoff]\nsupervisors = ['role:bad role' ?",
            vec!["invalid-config-value:parse_error:"],
        ),
        (
            "[merge]\ndelete_branch = 1",
            vec!["invalid-config-value:merge.delete_branch:not_a_bool"],
        ),
    ] {
        fs::write(&file, contents).unwrap();
        for format in ["text", "json"] {
            let out = run_forge_cli(&stub, &["config", "check", "--format", format]);
            let output = format!("{}{}", out.stdout, out.stderr);
            assert_eq!(out.code, 65, "{output}");
            for raw in ["build-captain", "bad role", "quartz", "short"] {
                assert!(!output.contains(raw), "{output}");
            }
            for warning in &warnings {
                assert!(output.contains(warning), "{output}");
            }
            if format == "json" {
                let envelope = parse_envelope(&out.stdout);
                assert_eq!(envelope["error"]["code"], "invalid_config_value");
                assert_eq!(
                    envelope["warnings"].as_array().unwrap().len(),
                    warnings.len()
                );
            }
        }
    }
    fs::write(&file, [0xff]).unwrap();
    let out = run_forge_cli(&stub, &["config", "check"]);
    assert_eq!(out.code, 65);
    assert!(out.stderr.contains("invalid-config-value:read_error:"));
}

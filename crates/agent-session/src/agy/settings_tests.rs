use std::fs::File;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

use pretty_assertions::assert_eq;

fn verify_settings(contents: &str) -> Result<(), crate::CliError> {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap()
        .write_all(contents.as_bytes())
        .unwrap();
    super::verify(&path)
}

fn assert_refused(contents: &str) {
    assert_eq!(
        verify_settings(contents)
            .err()
            .as_ref()
            .map(crate::CliError::code),
        Some("agy-restricted-config-unverified"),
        "{contents}"
    );
}

#[test]
fn non_object_settings_refuse() {
    for contents in ["[]", "null", r#""settings""#] {
        assert_refused(contents);
    }
}

#[test]
fn trailing_input_refuses() {
    for contents in ["{}x", "{}{}"] {
        assert_refused(contents);
    }
}

#[test]
fn non_object_permissions_refuse() {
    for contents in [
        r#"{"permissions":[]}"#,
        r#"{"permissions":[[]]}"#,
        r#"{"permissions":[["synthetic-rule"]]}"#,
        r#"{"permissions":null}"#,
    ] {
        assert_refused(contents);
    }
}

#[test]
fn empty_permissions_are_admitted() {
    for contents in [
        "{}",
        r#"{"permissions":{}}"#,
        r#"{"permissions":{"allow":[]}}"#,
    ] {
        verify_settings(contents).unwrap();
    }
}

#[test]
fn any_allow_rule_refuses() {
    assert_refused(r#"{"permissions":{"allow":["synthetic-rule"]}}"#);
}

#[test]
fn every_known_vendor_key_outside_the_list_refuses() {
    for key in [
        "trustedWorkspaces",
        "gcp",
        "model",
        "colorScheme",
        "hooks",
        "mcpServers",
        "plugins",
        "unknown",
    ] {
        let contents = serde_json::json!({ (key): "synthetic-value" }).to_string();
        assert_refused(&contents);
    }
}

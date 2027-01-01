use super::{ATTEMPT, RECEIPT, annotation, entry, local_publish, local_snapshot, pull, receipt};
use crate::support::*;
use nils_test_support::cmd::{CmdOptions, CmdOutput};
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

const V2: &str = "nils.claude-writer-receipt.v2";

fn request() -> Value {
    let mut payload = entry();
    payload["writer_receipt_schema"] = json!(V2);
    payload
}

fn digest_prefix(bytes: &[u8]) -> String {
    Sha256::digest(bytes)[..4]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn service(root: &Path, name: &str) -> String {
    let digest = digest_prefix(path_str(&root.join("accounts").join(name)).as_bytes());
    format!("Claude Code-credentials-{digest}")
}

fn fake(root: &Path, behavior: &str) -> CmdOptions {
    nils_test_support::write_exe(
        root,
        "security",
        r#"#!/bin/bash
set -eu
echo private-diagnostic >&2
echo call >> "$ROOT/calls"
if [[ "$1" == find-generic-password ]]; then
    [[ $# == 6 && "$2" == -a && "$3" == fixture && "$4" == -s && "$6" == -w ]]
    [[ "$5" == "$ALPHA" || "$5" == "$BETA" ]]
    [[ "$BEHAVIOR" != unavailable ]] || exit 1
    if [[ "$5" == "$BETA" ]]; then exit 44; fi
    if [[ ! -f "$ROOT/$5" ]]; then
        echo '{"other":"private-entry"}'
        exit 0
    fi
    case "$BEHAVIOR" in
        crash) kill -KILL "$PPID"; exit 1 ;;
        missing) exit 44 ;;
        mismatch) echo '{"claudeAiOauth":{"accessToken":"fixture-access","refreshToken":"","expiresAt":1}}'; exit 0 ;;
        unreadable) exit 1 ;;
        replace) echo '{}' > "$ROOT/accounts/alpha/.claude.json" ;;
    esac
    cat "$ROOT/$5"
    exit 0
fi
[[ $# == 1 && "$1" == -i ]]
IFS= read -r line
[[ "$BEHAVIOR" != write_error ]] || exit 1
for service in "$ALPHA" "$BETA"; do
    if [[ "$line" == "add-generic-password -U -a \"fixture\" -s \"$service\" -X "* ]]; then
        hex=${line##* }
        while [[ -n "$hex" ]]; do
            printf '%b' "\\x${hex:0:2}"
            hex=${hex:2}
        done > "$ROOT/$service"
        exit 0
    fi
done
exit 1
"#,
    );
    base_options(root)
        .with_env(
            "CLAUDE_AUTH_SECURITY_BIN",
            &path_str(&root.join("security")),
        )
        .with_env("CLAUDE_AUTH_KEYCHAIN", "on")
        .with_env("USER", "fixture")
        .with_env("BEHAVIOR", behavior)
        .with_env("ROOT", &path_str(root))
        .with_env("ALPHA", &service(root, "alpha"))
        .with_env("BETA", &service(root, "beta"))
}

fn check_private(root: &Path, output: &CmdOutput, evidence: &Value) {
    let text = format!("{}{}{}", stdout(output), stderr(output), evidence);
    let digest = digest_prefix(b"fixture-access");
    let item = service(root, "alpha");
    let beta = service(root, "beta");
    for private in [
        "fixture-",
        "private-entry",
        "private-diagnostic",
        "claudeAiOauth",
        "66697874757265",
        &digest[..8],
        &item[item.len() - 8..],
        &beta[beta.len() - 8..],
        &path_str(root),
    ] {
        assert!(
            !text.contains(private),
            "private data in publication output"
        );
    }
}

#[test]
fn verified_requires_the_written_item_and_preserves_other_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let output = local_publish(
        root,
        &local_snapshot(root, request()),
        "required",
        &fake(root, "ok"),
    );
    assert_exit(&output, 0);
    let evidence = receipt(root);
    assert_eq!(evidence["schema_version"], V2);
    assert_eq!(
        evidence["stores"],
        json!({
            "account_credentials":{"state":"verified"},
            "account_config":{"state":"verified"},
            "keychain":{"state":"verified"}
        })
    );
    assert_eq!(evidence["state"], "completed");
    assert_eq!(output.stdout_json()["result"]["writer_receipt"], evidence);
    check_private(root, &output, &evidence);
    let item: Value =
        serde_json::from_slice(&fs::read(root.join(service(root, "alpha"))).unwrap()).unwrap();
    assert!(item["other"] == "private-entry" && item["claudeAiOauth"]["refreshToken"] == "");
    assert_eq!(
        fs::read_to_string(root.join("calls"))
            .unwrap()
            .lines()
            .count(),
        3
    );
}

#[test]
fn required_failures_and_ambiguous_readbacks_never_complete() {
    for (mode, behavior, state, code) in [
        ("required", "write_error", "failed", "keychain-write-failed"),
        (
            "required",
            "unavailable",
            "unavailable",
            "keychain-unavailable",
        ),
        ("required", "missing", "failed", "keychain-readback-failed"),
        ("auto", "missing", "failed", "keychain-readback-failed"),
        ("required", "mismatch", "failed", "keychain-readback-failed"),
        (
            "required",
            "unreadable",
            "failed",
            "keychain-readback-failed",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let output = local_publish(
            root,
            &local_snapshot(root, request()),
            mode,
            &fake(root, behavior),
        );
        let evidence = receipt(root);
        check_private(root, &output, &evidence);
        assert_exit(&output, 1);
        assert_eq!(output.stdout_json()["error"]["code"], code);
        assert_eq!(evidence["state"], "in_progress");
        assert_eq!(evidence["stores"]["keychain"], json!({"state":state}));
    }
}

#[test]
fn required_cannot_bypass_a_disabled_keychain_or_the_stdin_limit() {
    for (setting, state, code) in [
        ("off", "skipped", "keychain-unavailable"),
        ("on", "failed", "keychain-item-too-large"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut payload = request();
        payload["claudeAiOauth"]["accessToken"] = json!("fixture-access".repeat(160));
        let options = fake(root, "ok").with_env("CLAUDE_AUTH_KEYCHAIN", setting);
        let output = local_publish(root, &local_snapshot(root, payload), "required", &options);
        assert_exit(&output, 1);
        let evidence = receipt(root);
        assert_eq!(output.stdout_json()["error"]["code"], code);
        assert_eq!(evidence["state"], "in_progress");
        assert_eq!(evidence["stores"]["keychain"]["state"], state);
        assert!(!root.join(service(root, "alpha")).exists());
        check_private(root, &output, &evidence);
    }
}

#[test]
fn optional_outcomes_distinguish_disabled_unavailable_and_failed() {
    for (mode, setting, behavior, state) in [
        ("off", "on", "ok", "skipped"),
        ("auto", "off", "ok", "skipped"),
        ("auto", "on", "unavailable", "unavailable"),
        ("auto", "on", "write_error", "failed"),
        #[cfg(not(target_os = "macos"))]
        ("auto", "", "ok", "not_required"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let options = fake(root, behavior).with_env("CLAUDE_AUTH_KEYCHAIN", setting);
        let output = local_publish(root, &local_snapshot(root, request()), mode, &options);
        assert_exit(&output, 0);
        let evidence = receipt(root);
        assert_eq!(evidence["stores"]["keychain"]["state"], state);
        assert_eq!(evidence["state"], "completed");
        assert_eq!(root.join("calls").exists(), behavior != "ok");
        check_private(root, &output, &evidence);
    }
}

#[test]
fn interrupted_readback_fences_previous_success_and_rechecks_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let snapshot = local_snapshot(root, request());
    assert_exit(
        &local_publish(root, &snapshot, "required", &fake(root, "ok")),
        0,
    );
    for behavior in ["crash", "replace"] {
        fs::remove_file(root.join(service(root, "alpha"))).unwrap();
        let output = local_publish(root, &snapshot, "required", &fake(root, behavior));
        assert_ne!(output.code, 0);
        let evidence = receipt(root);
        assert_eq!(evidence["state"], "in_progress");
        if behavior == "crash" {
            assert_eq!(evidence["stores"]["keychain"]["state"], "pending");
        } else {
            assert_eq!(evidence["stores"]["keychain"]["state"], "verified");
            assert_eq!(evidence["stores"]["account_config"]["state"], "failed");
        }
    }
}

#[test]
fn remote_profiles_cannot_verify_against_another_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut beta = request();
    beta["profile"] = json!("beta");
    beta["credential_generation"]["account"] = json!("beta");
    let output = pull(json!({"profiles":[request(), beta]}), true, "", root);
    assert_exit(&output, 0);
    let bin = root.join("bin");
    let options = fake(root, "ok")
        .with_path_prepend(&bin)
        .with_env("GENERATION_FIXTURE", &path_str(&root.join("export.json")));
    let output = run(
        &[
            "auth",
            "remote",
            "pull",
            "--ssh",
            "authority",
            "--all",
            "--into",
            &path_str(&root.join("accounts")),
            "--access-only",
            "--keychain",
            "required",
            "--format",
            "json",
        ],
        &options,
    );
    let profiles = &output.stdout_json()["result"]["profiles"];
    assert_eq!(
        profiles[0]["writer_receipt"]["stores"]["keychain"]["state"],
        "verified"
    );
    assert_exit(&output, 1);
    assert_eq!(profiles[1]["error"]["code"], "keychain-readback-failed");
    let failed: Value =
        serde_json::from_slice(&fs::read(root.join("accounts/beta").join(RECEIPT)).unwrap())
            .unwrap();
    assert_eq!(failed["state"], "in_progress");
    assert_eq!(failed["stores"]["keychain"]["state"], "failed");
    check_private(root, &output, &failed);
}

#[test]
fn rejects_unknown_or_unbound_receipt_requests_before_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut invalid = request();
    invalid["writer_receipt_schema"] = json!("unknown");
    assert_exit(
        &local_publish(
            root,
            &local_snapshot(root, invalid),
            "off",
            &base_options(root),
        ),
        65,
    );
    let mut unbound = request();
    unbound
        .as_object_mut()
        .unwrap()
        .remove("publication_attempt_id");
    assert_ne!(pull(json!({"profiles":[unbound]}), true, "", root).code, 0);
    assert!(!root.join("accounts").exists());
}

#[test]
fn default_receipt_bytes_and_mode_results_do_not_depend_on_readback() {
    for (mode, behavior, code, result, calls) in [
        ("off", "ok", 0, "off", 0),
        ("auto", "write_error", 0, "unavailable", 2),
        ("required", "write_error", 1, "keychain-write-failed", 2),
        ("required", "unavailable", 1, "keychain-unavailable", 1),
        ("required", "missing", 0, "written", 2),
        ("auto", "mismatch", 0, "written", 2),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let output = local_publish(
            root,
            &local_snapshot(root, entry()),
            mode,
            &fake(root, behavior),
        );
        assert_exit(&output, code);
        let body = output.stdout_json();
        if code == 0 {
            assert_eq!(body["result"]["keychain"], result);
        } else {
            assert_eq!(body["error"]["code"], result);
        }
        assert_eq!(
            fs::read_to_string(root.join("calls"))
                .unwrap_or_default()
                .lines()
                .count(),
            calls
        );
        let state = if code == 0 {
            "completed"
        } else {
            "in_progress"
        };
        let expected = format!(
            r#"{{"schema_version":"nils.claude-writer-receipt.v1","credential_generation":{},"publication_attempt_id":"{ATTEMPT}","state":"{state}","stores":{{"account_credentials":{{"state":"verified"}},"account_config":{{"state":"verified"}}}}}}"#,
            annotation()
        );
        assert!(
            fs::read(root.join("accounts/alpha").join(RECEIPT)).unwrap() == expected.as_bytes()
        );
    }
}

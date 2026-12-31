use std::fs;
use std::path::Path;

use nils_test_support::cmd::CmdOutput;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::subject_binding::{init_repo, run};

const RECORD_FILE: &str = "test-first-evidence.json";

fn ok(output: &CmdOutput, step: &str) {
    assert_eq!(
        output.code,
        0,
        "{step}: stdout={} stderr={}",
        output.stdout_text(),
        output.stderr_text()
    );
}

fn record_json(out_dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(out_dir.join(RECORD_FILE)).expect("record")).expect("json")
}

/// The record without the two fields that `record-delta` may change.
fn without_delta_fields(mut record: Value) -> Value {
    let object = record.as_object_mut().expect("record object");
    object.remove("contract_delta");
    object.remove("production_paths");
    record
}

fn verify_missing(dir: &Path, out: &str) -> Vec<String> {
    let verify = run(dir, &["verify", "--out", out, "--format", "json"]);
    if verify.code == 0 {
        return Vec::new();
    }
    let value = verify.stdout_json();
    assert_eq!(value["error"]["code"], "incomplete-evidence", "{value}");
    value["error"]["details"]["missing"]
        .as_array()
        .expect("missing list")
        .iter()
        .map(|field| field.as_str().expect("field").to_string())
        .collect()
}

#[test]
fn record_delta_appends_to_a_recorded_bug_fix_and_keeps_every_other_field() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let repo = init_repo(tmp.path(), "repo", None);
    let repo_arg = repo.to_string_lossy().to_string();
    let out_dir = tmp.path().join("evidence");
    let out = out_dir.to_string_lossy().to_string();

    for (step, args) in [
        (
            "init",
            vec![
                "init",
                "--out",
                &out,
                "--classification",
                "bug-fix",
                "--production-path",
                "src/a.rs",
                "--note",
                "found during review",
                "--invariant",
                "parser stays total",
            ],
        ),
        (
            "bind-baseline",
            vec![
                "bind-baseline",
                "--out",
                &out,
                "--project-path",
                &repo_arg,
                "--repository-id",
                "example/widget",
            ],
        ),
        (
            "record-impact",
            vec![
                "record-impact",
                "--out",
                &out,
                "--none",
                "--reason",
                "fixture has no previous owner test",
            ],
        ),
        (
            "record-failing",
            vec![
                "record-failing",
                "--out",
                &out,
                "--command",
                "cargo test parser_total",
                "--exit-code",
                "101",
                "--summary",
                "parser drops the item",
                "--expected-failure",
                "the item is missing",
                "--observed-failure",
                "assertion failed: item was dropped",
                "--test-name",
                "parser_total",
            ],
        ),
        (
            "record-final",
            vec![
                "record-final",
                "--out",
                &out,
                "--command",
                "cargo test parser_total",
                "--status",
                "pass",
                "--scope",
                "focused",
            ],
        ),
        ("record-gap", vec!["record-gap", "--out", &out, "--none"]),
    ] {
        ok(&run(tmp.path(), &args), step);
    }
    assert!(
        verify_missing(tmp.path(), &out).contains(&"changed_added_or_removed_behavior".to_string())
    );
    let before = record_json(&out_dir);

    let delta = run(
        tmp.path(),
        &[
            "record-delta",
            "--out",
            &out,
            "--changed-behavior",
            "parser keeps the item",
            "--production-path",
            "src\\b.rs",
            "--production-path",
            "src/a.rs",
            "--format",
            "json",
        ],
    );
    ok(&delta, "record-delta");
    let delta_json = delta.stdout_json();
    assert_eq!(
        delta_json["schema_version"],
        "cli.test-first-evidence.record-delta.v1"
    );
    assert_eq!(delta_json["command"], "test-first-evidence record-delta");

    let show = run(tmp.path(), &["show", "--out", &out, "--format", "json"]);
    ok(&show, "show");
    let record = show.stdout_json()["result"]["record"].clone();
    assert_eq!(
        record["failing_tests"][0]["command"],
        "cargo test parser_total"
    );
    assert_eq!(
        record["contract_delta"],
        json!({
            "changed_behaviors": ["parser keeps the item"],
            "invariants": ["parser stays total"],
        })
    );
    assert_eq!(record["production_paths"], json!(["src/a.rs", "src/b.rs"]));
    assert_eq!(without_delta_fields(record), without_delta_fields(before));
    assert!(record_json(&out_dir)["subject"]["baseline"]["commit"].is_string());

    assert_eq!(verify_missing(tmp.path(), &out), Vec::<String>::new());
    let check = run(
        tmp.path(),
        &[
            "check", "--out", &out, "--phase", "delivery", "--format", "json",
        ],
    );
    ok(&check, "check");
    assert_eq!(check.stdout_json()["result"]["allowed"], true);
}

#[test]
fn record_delta_matches_init_redaction_normalization_sorting_and_dedup() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let appended = tmp.path().join("appended");
    let appended_arg = appended.to_string_lossy().to_string();
    let direct = tmp.path().join("direct");
    let direct_arg = direct.to_string_lossy().to_string();
    let secret = "token: abcdefghijklmnop";

    ok(
        &run(
            tmp.path(),
            &[
                "init",
                "--out",
                &appended_arg,
                "--classification",
                "feature",
                "--retained-behavior",
                "zeta stays",
                "--added-behavior",
                "beta added",
                "--production-path",
                "src/z.rs",
            ],
        ),
        "init appended",
    );
    let mut delta_args = vec!["record-delta", "--out", appended_arg.as_str()];
    for (flag, value) in [
        ("--retained-behavior", " alpha stays "),
        ("--retained-behavior", "zeta stays"),
        ("--changed-behavior", secret),
        ("--removed-behavior", "old flag"),
        ("--added-behavior", "beta added"),
        ("--added-behavior", "alpha added"),
        ("--invariant", "ids are unique"),
        ("--production-path", "src\\nested\\m.rs"),
        ("--production-path", " src/a.rs "),
        ("--production-path", "src/z.rs"),
    ] {
        delta_args.extend([flag, value]);
    }
    ok(&run(tmp.path(), &delta_args), "record-delta");
    ok(&run(tmp.path(), &delta_args), "repeated record-delta");

    ok(
        &run(
            tmp.path(),
            &[
                "init",
                "--out",
                &direct_arg,
                "--classification",
                "feature",
                "--retained-behavior",
                "zeta stays",
                "--retained-behavior",
                " alpha stays ",
                "--changed-behavior",
                secret,
                "--removed-behavior",
                "old flag",
                "--added-behavior",
                "beta added",
                "--added-behavior",
                "alpha added",
                "--invariant",
                "ids are unique",
                "--production-path",
                "src/z.rs",
                "--production-path",
                "src\\nested\\m.rs",
                "--production-path",
                " src/a.rs ",
            ],
        ),
        "init direct",
    );

    let appended_record = record_json(&appended);
    let direct_record = record_json(&direct);
    assert_eq!(
        appended_record["contract_delta"],
        direct_record["contract_delta"]
    );
    assert_eq!(
        appended_record["production_paths"],
        direct_record["production_paths"]
    );
    assert_eq!(
        appended_record["contract_delta"]["retained_behaviors"],
        json!(["alpha stays", "zeta stays"])
    );
    assert_eq!(
        appended_record["production_paths"],
        json!(["src/a.rs", "src/nested/m.rs", "src/z.rs"])
    );
    let changed = appended_record["contract_delta"]["changed_behaviors"][0]
        .as_str()
        .expect("changed behavior");
    assert!(changed.contains("[REDACTED]"), "{changed}");
    assert!(!changed.contains("abcdefghijklmnop"), "{changed}");
}

#[test]
fn record_delta_refuses_missing_record_blank_entries_and_empty_calls_without_writing() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let missing = tmp.path().join("missing");
    let missing_arg = missing.to_string_lossy().to_string();

    let absent = run(
        tmp.path(),
        &[
            "record-delta",
            "--out",
            &missing_arg,
            "--added-behavior",
            "new behavior",
            "--format",
            "json",
        ],
    );
    assert_eq!(absent.code, 1, "stderr={}", absent.stderr_text());
    assert_eq!(absent.stdout_json()["error"]["code"], "missing-record");
    assert!(!missing.exists(), "refusal must not create the record");

    let out_dir = tmp.path().join("evidence");
    let out = out_dir.to_string_lossy().to_string();
    ok(
        &run(
            tmp.path(),
            &[
                "init",
                "--out",
                &out,
                "--classification",
                "feature",
                "--added-behavior",
                "first behavior",
            ],
        ),
        "init",
    );
    let before = fs::read(out_dir.join(RECORD_FILE)).expect("record");

    for (flag, expected_code) in [
        ("--retained-behavior", "blank-delta-entry"),
        ("--changed-behavior", "blank-delta-entry"),
        ("--removed-behavior", "blank-delta-entry"),
        ("--added-behavior", "blank-delta-entry"),
        ("--invariant", "blank-delta-entry"),
        ("--production-path", "blank-delta-entry"),
    ] {
        let blank = run(
            tmp.path(),
            &[
                "record-delta",
                "--out",
                &out,
                "--added-behavior",
                "valid entry",
                flag,
                "   ",
                "--format",
                "json",
            ],
        );
        assert_eq!(blank.code, 64, "flag={flag} stderr={}", blank.stderr_text());
        let error = &blank.stdout_json()["error"];
        assert_eq!(error["code"], expected_code, "flag={flag}");
        assert_eq!(error["details"]["flag"], flag);
        assert_eq!(
            fs::read(out_dir.join(RECORD_FILE)).expect("record"),
            before,
            "flag={flag}"
        );
    }

    let empty = run(
        tmp.path(),
        &["record-delta", "--out", &out, "--format", "json"],
    );
    assert_eq!(empty.code, 64, "stderr={}", empty.stderr_text());
    assert_eq!(empty.stdout_json()["error"]["code"], "missing-delta-entry");
    assert_eq!(fs::read(out_dir.join(RECORD_FILE)).expect("record"), before);
}

#[test]
fn root_help_and_completions_name_record_delta() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let help = run(tmp.path(), &["--help"]);
    ok(&help, "help");
    assert!(
        help.stdout_text().contains("record-delta"),
        "{}",
        help.stdout_text()
    );

    for shell in ["zsh", "bash"] {
        let completion = run(tmp.path(), &["completion", shell]);
        ok(&completion, shell);
        assert!(
            completion.stdout_text().contains("record-delta"),
            "shell={shell}"
        );
    }
    for asset in [
        "../../completions/zsh/_test-first-evidence",
        "../../completions/bash/test-first-evidence",
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(asset);
        let contents = fs::read_to_string(&path).expect("completion asset");
        assert!(contents.contains("record-delta"), "{}", path.display());
    }
}

#[cfg(unix)]
#[test]
fn writer_safety_failed_append_preserves_original_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().to_str().unwrap();
    ok(
        &run(
            dir.path(),
            &["init", "--out", out, "--classification", "feature"],
        ),
        "init",
    );
    let file = dir.path().join(RECORD_FILE);
    let original = fs::read(&file).unwrap();
    // Limit only the child and let write(2) return EFBIG after a partial write.
    let output = std::process::Command::new("bash")
        .args([
            "-c",
            r#"trap '' XFSZ && ulimit -f 1 && exec "$@""#,
            "limited",
        ])
        .arg(nils_test_support::bin::resolve("test-first-evidence"))
        .args([
            "record-delta",
            "--out",
            out,
            "--format",
            "json",
            "--added-behavior",
            &"x".repeat(4096),
        ])
        .output()
        .unwrap();
    let error: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(error["error"]["code"], "record-write-failed");
    assert!(fs::read(file).unwrap() == original);
}

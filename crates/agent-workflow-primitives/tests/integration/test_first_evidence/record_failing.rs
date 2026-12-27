use std::fs;

use nils_test_support::cmd::{CmdOutput, run_resolved_in_dir};
use pretty_assertions::assert_eq;

const UNCLASSIFIED: &str = "failing-test-unclassified";

const RUST_TEST: &str =
    "process_observation::survivors::macos_survivor_uses_the_executable_and_ignores_launch_text";
const RUST_MESSAGE: &str = "; no live member could be identified";
const RUST_OUTPUT: &str = "\
thread 'process_observation::survivors::macos_survivor_uses_the_executable_and_ignores_launch_text' (90626732) panicked at crates/agent-session/src/process_observation/survivors.rs:220:5:
; no live member could be identified
";

const NODE_TEST: &str = "a refusal has a code";
const NODE_SPEC_OUTPUT: &str = "\
✖ failing tests:

test at sample.test.js:3:1
✖ a refusal has a code (0.91275ms)
  AssertionError [ERR_ASSERTION]: Expected values to be strictly deep-equal:
  + actual - expected

    {
  -   code: 'not-granted',
      message: 'refused'
    }

      at TestContext.<anonymous> (sample.test.js:3:45) {
    generatedMessage: true,
    code: 'ERR_ASSERTION',
    operator: 'deepStrictEqual',
    diff: 'simple'
  }
";
const NODE_TAP_OUTPUT: &str = "\
TAP version 13
# Subtest: a refusal has a code
not ok 1 - a refusal has a code
  ---
  duration_ms: 0.949375
  type: 'test'
  location: 'sample.test.js:3:1'
  failureType: 'testCodeFailure'
  error: |-
    Expected values to be strictly deep-equal:
    + actual - expected

      {
    -   code: 'not-granted',
        message: 'refused'
      }

  code: 'ERR_ASSERTION'
  name: 'AssertionError'
  operator: 'deepStrictEqual'
  ...
1..1
# tests 1
# pass 0
# fail 1
";

/// Record one failing run in a new record. A refusal must leave the record unchanged.
fn record(exit_code: &str, test_name: &str, expected: &str, observed: &str) -> CmdOutput {
    let tmp = tempfile::TempDir::new().unwrap();
    let out = tmp.path().to_string_lossy().to_string();
    let run =
        |args: &[&str]| run_resolved_in_dir("test-first-evidence", tmp.path(), args, &[], None);
    let init = run(&["init", "--out", &out, "--classification", "bug-fix"]);
    assert_eq!(init.code, 0, "{init:?}");
    let path = tmp.path().join("test-first-evidence.json");
    let before = fs::read(&path).unwrap();

    let mut args = vec![
        "record-failing",
        "--out",
        &out,
        "--command",
        "run the focused test",
        "--exit-code",
        exit_code,
        "--summary",
        "Red before the fix",
        "--expected-failure",
        expected,
        "--observed-failure",
        observed,
        "--format",
        "json",
    ];
    if !test_name.is_empty() {
        args.extend(["--test-name", test_name]);
    }
    let result = run(&args);
    if result.code != 0 {
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    result
}

fn assert_accepted(result: &CmdOutput) {
    let envelope = result.stdout_json();
    assert_eq!(envelope["error"]["code"].as_str(), None, "{result:?}");
    assert_eq!(result.code, 0, "{result:?}");
}

fn assert_refused(result: &CmdOutput, code: &str, case: &str) {
    let envelope = result.stdout_json();
    assert_eq!(
        envelope["error"]["code"].as_str(),
        Some(code),
        "{case}: {result:?}"
    );
    assert_eq!(result.code, 65, "{case}: {result:?}");
}

#[test]
fn rust_custom_assertion_message_is_accepted_when_stated() {
    for expected in [
        RUST_MESSAGE.to_string(),
        format!("The survivor names its executable:\n{RUST_MESSAGE}"),
    ] {
        assert_accepted(&record("101", RUST_TEST, &expected, RUST_OUTPUT));
    }
}

#[test]
fn node_spec_reporter_assertion_is_accepted() {
    assert_accepted(&record(
        "1",
        NODE_TEST,
        "The refusal has a code",
        NODE_SPEC_OUTPUT,
    ));
}

#[test]
fn node_tap_reporter_assertion_is_accepted() {
    assert_accepted(&record(
        "1",
        NODE_TEST,
        "The refusal has a code",
        NODE_TAP_OUTPUT,
    ));
}

#[test]
fn passed_named_test_is_refused() {
    for passed in [
        "test lookup::finds_item ... ok",
        "test lookup::finds_item - should panic ... ok",
        "        PASS [   0.005s] (1/2) sample lookup::finds_item",
        "  TRY 2 PASS [   0.005s] (1/2) sample lookup::finds_item",
        "✔ lookup::finds_item (0.047ms)",
        "ok 2 - lookup::finds_item",
    ] {
        let observed = format!("{passed}\nassertion failed: the result of another test");
        let result = record("101", "lookup::finds_item", "An item is found", &observed);
        assert_refused(&result, UNCLASSIFIED, passed);
    }
}

#[test]
fn rust_panics_that_are_not_the_stated_assertion_are_refused() {
    let panic =
        |message: &str| format!("thread '{RUST_TEST}' (7) panicked at src/lib.rs:4:10:\n{message}");
    let output = RUST_OUTPUT.to_string();

    // Setup panics, also when the author states them as the expected failure.
    for message in [
        "called `Result::unwrap()` on an `Err` value: NotFound",
        "called Result::unwrap() on an Err value: NotFound",
        "called `Option::unwrap()` on a `None` value",
    ] {
        let result = record("101", RUST_TEST, message, &panic(message));
        assert_refused(&result, UNCLASSIFIED, message);
    }

    for (case, test_name, expected, observed) in [
        (
            "another message",
            RUST_TEST,
            RUST_MESSAGE,
            panic("open fixture: NotFound"),
        ),
        (
            "a part of the message",
            RUST_TEST,
            "no live member",
            output.clone(),
        ),
        (
            "another test",
            "survivors::other",
            RUST_MESSAGE,
            output.clone(),
        ),
        ("no test name", "", RUST_MESSAGE, output.clone()),
        (
            "the named test passed",
            RUST_TEST,
            RUST_MESSAGE,
            format!("{output}test {RUST_TEST} - should panic ... ok"),
        ),
    ] {
        let result = record("101", test_name, expected, &observed);
        assert_refused(&result, UNCLASSIFIED, case);
    }

    // Runner failures keep their own codes next to a stated message.
    for (exit_code, diagnostic, code) in [
        ("124", "", "failing-test-timeout"),
        (
            "101",
            "error[E0425]: cannot find function `lookup` in this scope",
            "failing-test-missing-symbol",
        ),
        (
            "101",
            "error[E0308]: mismatched types",
            "failing-test-compile-error",
        ),
    ] {
        let observed = format!("{output}{diagnostic}");
        let result = record(exit_code, RUST_TEST, RUST_MESSAGE, &observed);
        assert_refused(&result, code, diagnostic);
    }
}

#[test]
fn node_failures_without_an_assertion_are_refused() {
    let tap = |fields: &str| format!("not ok 1 - sample\n  ---\n{fields}\n  ...\n1..1");
    for observed in [
        "Error [ERR_MODULE_NOT_FOUND]: Cannot find module 'missing.js'".to_string(),
        "AssertionError [ERR_MODULE_NOT_FOUND]: Cannot find module 'missing.js'".to_string(),
        "note: AssertionError [ERR_ASSERTION]: in the middle of a line".to_string(),
        "SyntaxError: Unexpected token '='\n✖ sample.test.js (31.5ms)\n  'test failed'".to_string(),
        "✖ sample (52.1ms)\n  'test timed out after 50ms'".to_string(),
        tap("  error: 'test timed out after 50ms'\n  code: 'ERR_TEST_FAILURE'"),
        tap("  error: 'Cannot find module'\n  code: 'ERR_MODULE_NOT_FOUND'\n  name: 'Error'"),
        // The fields are text inside another field.
        tap(
            "  error: |-\n    code: 'ERR_ASSERTION'\n    name: 'AssertionError'\n  code: 'ERR_TEST_FAILURE'",
        ),
        // The fields belong to two different failures.
        format!(
            "{}\n{}",
            tap("  code: 'ERR_ASSERTION'\n  name: 'Error'"),
            tap("  code: 'ERR_TEST_FAILURE'\n  name: 'AssertionError'")
        ),
        // The block belongs to a test that passed.
        "ok 1 - other\n  ---\n  code: 'ERR_ASSERTION'\n  name: 'AssertionError'\n  ...".to_string(),
    ] {
        let result = record("1", "sample", "The refusal has a code", &observed);
        assert_refused(&result, UNCLASSIFIED, &observed);
    }
}

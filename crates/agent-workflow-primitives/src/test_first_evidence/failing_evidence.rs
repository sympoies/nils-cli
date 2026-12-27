use super::*;
use cli::RecordFailingArgs;

const RECORD_FAILING_SCHEMA_VERSION: &str = "cli.test-first-evidence.record-failing.v2";
const RECORD_FAILING_RECEIPT_SCHEMA_VERSION: &str = "cli.test-first-evidence.record-failing.v3";
const RECORD_FAILING_COMMAND: &str = "test-first-evidence record-failing";

pub(super) fn run_record_failing(args: RecordFailingArgs) -> i32 {
    let format = args.common.format;
    let full_record = args.output.full_record;
    match update_record_with_item(args.common.out_dir.as_path(), |record| {
        let command = required_text(Some(&args.command), "--command", "missing-failing-command")?;
        let summary = required_text(Some(&args.summary), "--summary", "missing-failing-summary")?;
        let expected_failure = required_text(
            Some(&args.expected_failure),
            "--expected-failure",
            "missing-expected-failure",
        )?;
        let observed_failure = required_text(
            Some(&args.observed_failure),
            "--observed-failure",
            "missing-observed-failure",
        )?;
        if let Some((code, message)) = invalid_failure(args.exit_code, observed_failure) {
            return Err(CliError::data(code, message, None));
        }
        let test_name = args
            .test_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if test_name.is_some_and(|name| {
            observed_failure
                .lines()
                .any(|line| is_passed_result(line, name))
        }) {
            return Err(CliError::data(
                "failing-test-unclassified",
                "the output shows that the test in --test-name passed. Supply the output of its failing run",
                None,
            ));
        }
        if !observed_failure.lines().any(is_assertion_result)
            && !has_tap_assertion(observed_failure)
            && !test_name
                .is_some_and(|name| has_stated_panic(observed_failure, name, expected_failure))
        {
            return Err(CliError::data(
                "failing-test-unclassified",
                "the output has no recognized assertion result. Supply the runner output. For a Rust assertion with a custom message, pass the full test name in --test-name and repeat the first line of the message as a line of --expected-failure. Otherwise use record-waiver with substitute validation",
                None,
            ));
        }
        let evidence = FailingEvidence {
            command: redact_text(command).value,
            exit_code: args.exit_code,
            summary: redact_text(summary).value,
            expected_failure: redact_text(expected_failure).value,
            observed_failure: redact_text(observed_failure).value,
            test_name: test_name.map(|value| redact_text(value).value),
            artifacts: normalized_paths(&args.artifact),
        };
        let duplicate = record.failing_tests.iter().any(|item| {
            item.command.trim() == evidence.command
                && item.test_name.as_deref().map(str::trim) == evidence.test_name.as_deref()
        });
        if duplicate {
            return Err(CliError::data(
                "duplicate-failing-evidence",
                "failing evidence with the same command and test name already exists",
                None,
            ));
        }
        record.failing_tests.push(evidence.clone());
        record.failing_tests.sort_by(|left, right| {
            (&left.test_name, &left.command).cmp(&(&right.test_name, &right.command))
        });
        Ok(evidence)
    }) {
        Ok((result, item)) => render_mutation_success(
            RECORD_FAILING_RECEIPT_SCHEMA_VERSION,
            RECORD_FAILING_SCHEMA_VERSION,
            RECORD_FAILING_COMMAND,
            format,
            full_record,
            &result,
            &item,
        ),
        Err(err) => render_error(
            RECORD_FAILING_SCHEMA_VERSION,
            RECORD_FAILING_COMMAND,
            format,
            err,
        ),
    }
}

// Use diagnostic lines and runner result markers. A test's name is not a result.
pub(super) fn invalid_failure(
    exit_code: i32,
    observed: &str,
) -> Option<(&'static str, &'static str)> {
    let observed = observed.to_ascii_lowercase();
    let lines = observed.lines().map(str::trim);
    let has_diagnostic = |prefixes: &[&str]| {
        lines
            .clone()
            .filter(|line| !is_assertion_result(line))
            .map(compiler_diagnostic)
            .any(|diagnostic| prefixes.iter().any(|prefix| diagnostic.starts_with(prefix)))
    };
    if exit_code == 124 || lines.clone().any(is_timeout_result) {
        Some((
            "failing-test-timeout",
            "the run timed out. Record the expected assertion failure after the test runs",
        ))
    } else if has_diagnostic(&[
        "missing symbol",
        "undefined symbol",
        "undefined reference",
        "cannot find symbol",
        "error[e0412]",
        "error[e0425]",
        "error[e0432]",
        "error[e0433]",
    ]) {
        Some((
            "failing-test-missing-symbol",
            "the run failed on a missing symbol. Make the test runnable before recording the expected assertion failure",
        ))
    } else if has_diagnostic(&[
        "compile error",
        "compiler error",
        "compilation error",
        "compilation failed",
        "error[e",
        "could not compile",
        "failed to compile",
    ]) || lines
        .clone()
        .any(|line| line.starts_with("fail ") && line.ends_with("[build failed]"))
    {
        Some((
            "failing-test-compile-error",
            "the run failed to compile. Make the test compile before recording the expected assertion failure",
        ))
    } else {
        None
    }
}

fn is_timeout_result(line: &str) -> bool {
    matches!(line, "timed out" | "test timed out" | "test timeout")
        || line.starts_with("timeout [")
        || line.starts_with("error: test timed out")
        || (line.starts_with("test ")
            && line
                .rsplit_once(" timed out after ")
                .is_some_and(|(_, duration)| {
                    duration.starts_with(|character: char| character.is_ascii_digit())
                        && !duration.contains(" ... ")
                }))
}

fn compiler_diagnostic(line: &str) -> &str {
    if let Some((position, diagnostic)) = line.split_once(": error: ")
        && position
            .rsplit(':')
            .next()
            .is_some_and(|line| line.parse::<u32>().is_ok())
    {
        return diagnostic;
    }
    line.strip_prefix("error: ").unwrap_or(line)
}

fn is_assertion_result(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("assertion failed")
        || line
            .strip_prefix("assertion `")
            .is_some_and(|assertion| assertion.contains("` failed"))
        || line.starts_with("AssertionError:")
        || line.starts_with("assertionerror:")
        || line.starts_with("AssertionError [ERR_ASSERTION]:")
        || line.starts_with("assertionerror [err_assertion]:")
}

/// Node's TAP reporter prints the error name and code as separate fields of the
/// failed test. Both must be fields of the same block, not text inside a field.
fn has_tap_assertion(observed: &str) -> bool {
    let mut after_failure = false;
    let mut block = None;
    for line in observed.lines() {
        let field = line.trim();
        let indent = line.len() - line.trim_start().len();
        if let Some((block_indent, code, name)) = &mut block {
            if indent != *block_indent {
                continue;
            }
            match field {
                "code: 'ERR_ASSERTION'" => *code = true,
                "name: 'AssertionError'" => *name = true,
                "..." => block = None,
                _ => {}
            }
            if matches!(block, Some((_, true, true))) {
                return true;
            }
        } else if after_failure && field == "---" {
            block = Some((indent, false, false));
        }
        after_failure = field.starts_with("not ok ");
    }
    false
}

/// `assert!(condition, "message")` prints only the message, as `expect` and
/// `panic!` in setup code do. The output cannot tell them apart, so the author
/// must state the message, and the panic must be in the named test.
fn has_stated_panic(observed: &str, test_name: &str, expected: &str) -> bool {
    let thread = format!("thread '{test_name}' ");
    let mut lines = observed.lines();
    while let Some(line) = lines.next() {
        if !(line.trim_start().starts_with(&thread) && line.contains(" panicked at ")) {
            continue;
        }
        let message = lines.clone().next().unwrap_or_default().trim();
        if !message.is_empty()
            && !is_unwrap_panic(message)
            && expected.lines().any(|line| line.trim() == message)
        {
            return true;
        }
    }
    false
}

fn is_unwrap_panic(message: &str) -> bool {
    let message = message.replace('`', "");
    message.starts_with("called Result::") || message.starts_with("called Option::")
}

/// The passed-test lines of libtest, nextest, and Node's TAP and spec reporters.
fn is_passed_result(line: &str, test_name: &str) -> bool {
    let line = line.trim();
    let after = |marker: &str| line.strip_prefix(marker)?.strip_prefix(test_name);
    let before = line.strip_suffix(test_name).unwrap_or_default();
    matches!(after("test "), Some(" ... ok" | " - should panic ... ok"))
        || after("✔ ").is_some_and(|rest| rest.starts_with(" ("))
        || (before.ends_with(' ')
            && (before.starts_with("PASS [")
                || (before.starts_with("TRY ") && before.contains(" PASS ["))))
        || before
            .strip_prefix("ok ")
            .and_then(|rest| rest.strip_suffix(" - "))
            .is_some_and(|number| number.parse::<u32>().is_ok())
}

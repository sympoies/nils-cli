//! Conservative test-change admission for designated GitHub review.
//! The author declares findings; only the selected independent native report
//! can confirm the declaration for this immutable comparison.

use crate::backend::{BackendCall, BackendProgram, BackendRunner};
use crate::error::ForgeError;
use crate::ops::review_state::sha256_digest;
use crate::provider::ProviderContext;
use serde::Deserialize;

mod consolidation;
mod declaration_file;
mod detector_version;
pub(crate) mod diff;
mod provenance;
pub(super) mod writer;
pub(crate) use provenance::inventory;
#[cfg(test)]
mod tests;

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct Subject {
    head: String,
    base: String,
    author: String,
    body: String,
    #[serde(default)]
    changed_files: Option<usize>,
    #[serde(skip)]
    file_declaration: Option<String>,
}

fn error(kind: &'static str, message: impl Into<String>, detail: Option<String>) -> ForgeError {
    let next_action = match kind {
        "test_changes_undeclared" => "declare_test_changes",
        "test_changes_unconfirmed" => "request_reviewer_confirmation",
        "test_changes_version_mismatch" => "repreview_test_changes",
        "test_changes_limit_exceeded" => "split_comparison_or_rename_paths",
        _ => "retry_complete_comparison",
    };
    ForgeError::validation_with_details(
        "cli.forge-cli.pr.review-handoff.v1",
        kind,
        message,
        serde_json::json!({"detail": detail, "next_action": next_action, "retryable": kind == "test_changes_incomplete"}),
    )
}

fn limit(name: &str, message: &str) -> ForgeError {
    error(
        "test_changes_limit_exceeded",
        message,
        Some(format!(
            "Limit: {name}. Recovery: split the PR into smaller comparisons; for path_bytes, rename affected paths to unambiguous printable ASCII without whitespace, quotes or pipes. See crates/forge-cli/docs/specs/test-change-admission-v1.md#limits-and-recovery. No bypass is available."
        )),
    )
}

fn incomplete() -> ForgeError {
    error(
        "test_changes_incomplete",
        "cannot inspect the complete test-change comparison; retry with complete provider evidence",
        None,
    )
}

fn api(ctx: &ProviderContext, endpoint: String, extra: &[&str]) -> BackendCall {
    let mut argv = vec!["api".into()];
    ctx.push_github_api_hostname(&mut argv);
    argv.push(endpoint.into());
    argv.extend(extra.iter().map(Into::into));
    BackendCall::new(BackendProgram::Gh, argv)
}

/// A completed comparison. `check` validates it once and admits with it, and
/// the merge gate's pre-merge recheck reuses the one its gate admitted.
#[derive(Debug)]
pub struct Comparison(Subject, String, diff::Inspection);

fn read_subject<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
) -> Result<Subject, ForgeError> {
    let repo = ctx.repo.as_deref().ok_or_else(incomplete)?;
    let call = api(
        ctx,
        format!("repos/{repo}/pulls/{number}"),
        &[
            "--jq",
            "{head: .head.sha, base: .base.sha, author: .user.login, body: (.body // \"\"), changed_files: .changed_files}",
        ],
    );
    serde_json::from_str(&runner.run(&call).map_err(|_| incomplete())?.stdout)
        .map_err(|_| incomplete())
}

/// Refuse when mutable provider metadata moved since `subject` was read.
fn unchanged<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    subject: &Subject,
) -> Result<(), ForgeError> {
    let mut fresh = read_subject(runner, ctx, number)?;
    fresh.file_declaration = subject.file_declaration.clone();
    if &fresh != subject {
        return Err(error(
            "test_changes_incomplete",
            "PR head, base, author or declaration changed during test-change admission",
            None,
        ));
    }
    Ok(())
}

/// Re-read mutable provider metadata after reading the immutable comparison.
fn comparison<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    head: &str,
) -> Result<(Subject, String, diff::Inspection), ForgeError> {
    let mut subject = read_subject(runner, ctx, number)?;
    if subject.head != head
        || !super::valid_sha(head)
        || !super::valid_sha(&subject.base)
        || subject.author.is_empty()
    {
        return Err(incomplete());
    }
    subject.file_declaration = declaration_file::load(runner, ctx, number, &subject)?;
    let (patch, inspection) = if let Some(declaration) = provenance::parse(&subject.body)? {
        provenance::comparison(runner, ctx, number, &subject, &declaration)?
    } else {
        provenance::ordinary_comparison(runner, ctx, number, &subject)?
    };
    consolidation::verify(runner, ctx, &subject, &inspection)?;
    unchanged(runner, ctx, number, &subject)?;
    Ok((subject, patch, inspection))
}

fn digest(subject: &Subject, patch: &str) -> String {
    let mut input = format!(
        "{}\n{}\n{patch}\n{}",
        subject.base,
        subject.head,
        declarations(&subject.body)
    );
    if let Some(contents) = &subject.file_declaration {
        input.push('\n');
        input.push_str(contents);
    }
    if let Some(evidence) = test_only_evidence(&subject.body) {
        input.push_str("\n## Test-only evidence\n");
        input.push_str(&evidence);
    }
    sha256_digest(input.as_bytes())
}

/// Read-only author preview: no assignment, ledger or review is required.
pub(super) fn preview<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    head: &str,
    format: nils_common::cli_contract::OutputFormat,
    emit_declaration: bool,
) -> Result<i32, ForgeError> {
    let (subject, patch, inspection) = comparison(runner, ctx, number, head)?;
    let findings = &inspection.findings;
    if emit_declaration {
        return Ok(emit(expected_declaration(findings), format));
    }
    validate_subject(&subject, findings)?;
    let digest = digest(&subject, &patch);
    let confirmation = format!(
        "Test changes confirmed: {digest} (forge-cli {})",
        env!("CARGO_PKG_VERSION")
    );
    let reproduce = test_only_evidence(&subject.body).is_some();
    let combined = combined_declarations(&subject);
    let rows = declared_rows(&combined);
    let warnings = row_warnings(&inspection, &rows);
    let coverage = consolidation::coverage(&rows, findings);
    let additions = diff::nearest::new_tests(&inspection);
    let payload = serde_json::json!({"new_tests": additions, "consolidations": coverage, "warnings": warnings, "number": number, "head_sha": head, "base_sha": subject.base, "findings": findings, "digest": digest, "confirmation": confirmation, "provenance_import": provenance::summary(&patch)});
    Ok(crate::envelope::emit_success(
        super::schema(),
        payload,
        format,
        |p| {
            if !p["provenance_import"].is_null() {
                println!(
                    "Provenance import: {} verified files; manifest {}",
                    p["provenance_import"]["verified_files"],
                    p["provenance_import"]["manifest_digest"].as_str().unwrap()
                );
            }
            for finding in p["findings"].as_array().unwrap() {
                println!(
                    "{}",
                    expected_row(
                        finding["path"].as_str().unwrap(),
                        finding["kind"].as_str().unwrap()
                    )
                );
            }
            for item in additions {
                let test = item.test;
                print!(
                    "New test {}:{} {} — nearest existing test: ",
                    test.path, test.line, test.name
                );
                if let Some(other) = item.nearest {
                    println!("{}:{} {}", other.path, other.line, other.name);
                } else {
                    println!("none");
                }
            }
            for row in coverage {
                println!("{row}");
            }
            println!("{}", p["confirmation"].as_str().unwrap());
            if reproduce {
                println!("Test-only evidence reproduced: {digest}");
            }
            for warning in p["warnings"].as_array().unwrap() {
                println!("warning: {}", warning.as_str().unwrap());
            }
        },
    ))
}

/// Validate a malformed declaration against the immutable provider comparison.
/// The comparison it needed is returned so admission does not repeat it.
pub(super) fn validate_for_check<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    head: &str,
    body: &str,
) -> Result<Option<Comparison>, ForgeError> {
    if validate_declarations(body).is_ok()
        && !declarations(body).lines().any(|line| {
            line.trim().starts_with("Declaration file:") || line.contains(" | consolidated-tests:")
        })
    {
        return Ok(None);
    }
    let (subject, patch, inspection) = comparison(runner, ctx, number, head)?;
    let findings = &inspection.findings;
    validate_subject(&subject, findings)?;
    Ok(Some(Comparison(subject, patch, inspection)))
}

/// Strip one optional Markdown list marker so a confirmation published as a
/// list item parses like the column-0 line the preview prints.
fn strip_list_marker(line: &str) -> &str {
    line.strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .unwrap_or(line)
}

/// Runs only after ordinary designated-review identity, interval and PASS checks.
/// A comparison already read for `head` is reused once its subject is
/// confirmed unchanged. The admitted comparison is returned for reuse.
pub(super) fn ensure<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    head: &str,
    review_author: &str,
    report: &str,
    validated: Option<Comparison>,
) -> Result<Comparison, ForgeError> {
    let (subject, patch, inspection) = match validated {
        Some(Comparison(subject, patch, inspection)) if subject.head == head => {
            unchanged(runner, ctx, number, &subject)?;
            (subject, patch, inspection)
        }
        _ => comparison(runner, ctx, number, head)?,
    };
    let findings = &inspection.findings;
    validate_subject(&subject, findings)?;
    let declarations = combined_declarations(&subject);
    let rows = declared_rows(&declarations);
    for row in consolidation::coverage(&rows, findings) {
        eprintln!("{row}");
    }
    let reproduce = test_only_evidence(&subject.body).is_some();
    if findings.is_empty() && provenance::summary(&patch).is_none() && !reproduce {
        warn(&row_warnings(&inspection, &rows));
        return Ok(Comparison(subject, patch, inspection));
    }
    let missing: Vec<_> = findings
        .iter()
        .filter(|f| !rows.iter().any(|row| row.covers(f)))
        .collect();
    if !missing.is_empty() {
        let files = expected_declaration(findings);
        let notes = row_warnings(&inspection, &rows)
            .iter()
            .map(|w| format!("\n{w}"))
            .collect::<String>();
        return Err(error(
            "test_changes_undeclared",
            "test changes require explicit PR-body declarations under ## Test changes",
            Some(format!(
                "Before requesting review, run `forge-cli pr review-handoff test-changes {number} --expected-head {head}` to print findings and the digest without an existing review. Add the following rows to ## Test changes with a concrete reason (at least 12 characters), then rerun that preview for the updated digest. Intentional removals/false positives may use '- allow <path> | <kind> | <reason>'; exact entries only, no globs. All entries still need independent reviewer confirmation.\n{files}{notes}"
            )),
        ));
    }
    warn(&row_warnings(&inspection, &rows));
    let digest = digest(&subject, &patch);
    let confirmation = format!(
        "Test changes confirmed: {digest} (forge-cli {})",
        env!("CARGO_PKG_VERSION")
    );
    let reproduction = format!("Test-only evidence reproduced: {digest}");
    let prefix = "Test changes confirmed: sha256:";
    let marker = format!("Test changes confirmed: {digest}");
    let mut confirmed = false;
    let mut skew = None;
    // First report line that carries the current confirmation inside other
    // text; the strict line parse skips it, so the refusal can name the
    // near miss instead of only printing the expected standalone line.
    let mut near_miss = None;
    for (index, line) in report.lines().enumerate() {
        let Some((line_digest, version)) = strip_list_marker(line.trim())
            .strip_prefix(prefix)
            .and_then(|line| line.split_once(" (forge-cli "))
            .and_then(|(digest, version)| version.strip_suffix(')').map(|v| (digest, v)))
            .filter(|(_, version)| {
                !version.is_empty()
                    && version
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || ".-+".contains(c))
            })
        else {
            if near_miss.is_none() && line.contains(&marker) {
                near_miss = Some(index + 1);
            }
            continue;
        };
        if detector_version::of_release(version) == Some(detector_version::CURRENT) {
            confirmed |= digest.strip_prefix("sha256:") == Some(line_digest);
        } else {
            skew = Some(version);
        }
    }
    if !subject.author.eq_ignore_ascii_case(review_author)
        && !confirmed
        && let Some(version) = skew
    {
        return Err(error(
            "test_changes_version_mismatch",
            format!(
                "test-change confirmation used forge-cli {version}, which has a different test-change detector than forge-cli {} (detector {}); re-preview with the current version and publish a new confirmation",
                env!("CARGO_PKG_VERSION"),
                detector_version::CURRENT
            ),
            Some(format!(
                "Run `forge-cli pr review-handoff test-changes {number} --expected-head {head}` with the current version and have the reviewer publish its confirmation."
            )),
        ));
    }
    if subject.author.eq_ignore_ascii_case(review_author)
        || !confirmed
        || (reproduce
            && !report
                .lines()
                .any(|line| strip_list_marker(line.trim()) == reproduction))
    {
        let evidence_hint = if reproduce {
            format!(
                "\n{reproduction}\nIndependently reproduce the base, added coverage, and mutation runs before confirming test-only evidence."
            )
        } else {
            String::new()
        };
        let placement_hint = "\nThe confirmation must be on its own line: only a leading `- ` or `* ` is allowed, and nothing else may be on that line.";
        let near_miss_hint = near_miss
            .filter(|_| !confirmed)
            .map(|line| {
                format!(
                    "\nFound the current digest inside other text on line {line}; publish the confirmation on its own line."
                )
            })
            .unwrap_or_default();
        return Err(error(
            "test_changes_unconfirmed",
            "the designated independent reviewer must confirm the declared test changes in the published passing report",
            Some(format!(
                "{confirmation}{evidence_hint}{placement_hint}{near_miss_hint}\nRead-only pre-review preview: `forge-cli pr review-handoff test-changes {number} --expected-head {head}`. Review every declared/allowlisted change and publish the required confirmation in the designated review report. Confirmation expires when the head, base, diff, declaration or evidence changes."
            )),
        ));
    }
    Ok(Comparison(subject, patch, inspection))
}

fn emit(declaration: String, format: nils_common::cli_contract::OutputFormat) -> i32 {
    crate::envelope::emit_success(
        super::schema(),
        serde_json::json!({"declaration": declaration}),
        format,
        |p| println!("{}", p["declaration"].as_str().unwrap()),
    )
}

fn expected_row(path: &str, kind: &str) -> String {
    format!("- {path} | {kind} | <reason>")
}

fn expected_declaration(findings: &[diff::Finding]) -> String {
    declaration_with_reason(findings, "<reason>")
}

fn declaration_with_reason(findings: &[diff::Finding], reason: &str) -> String {
    let rows = findings
        .iter()
        .map(|f| format!("- {} | {} | {reason}", f.path, f.kind))
        .collect::<Vec<_>>()
        .join("\n");
    if rows.is_empty() {
        "## Test changes\n\nNone.".to_string()
    } else {
        format!("## Test changes\n\n{rows}")
    }
}

fn combined_declarations(subject: &Subject) -> String {
    let mut body = declarations(&subject.body)
        .lines()
        .filter(|line| !line.trim().starts_with("Declaration file:"))
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(contents) = &subject.file_declaration {
        body.push('\n');
        body.push_str(contents);
    }
    body
}

fn validate_subject(subject: &Subject, findings: &[diff::Finding]) -> Result<(), ForgeError> {
    writer::bounds(&subject.body)?;
    validate_with_findings(
        &format!("## Test changes\n{}", combined_declarations(subject)),
        findings,
    )
}

fn validate_with_findings(body: &str, findings: &[diff::Finding]) -> Result<(), ForgeError> {
    validate_with(body, Some(expected_declaration(findings)))
}

pub(crate) fn validate_declarations(body: &str) -> Result<(), ForgeError> {
    writer::bounds(body)?;
    validate_with(body, None)
}

pub(crate) fn validate_body_sections(body: &str) -> Result<(), ForgeError> {
    validate_declarations(body)?;
    provenance::parse(body)?;
    Ok(())
}

/// Upper bound on how many rejected body lines the diagnostic echoes.
const MAX_QUOTED_REJECTED_LINES: usize = 5;
/// Upper bound on the echoed length of a single rejected body line, counted
/// in escaped characters at escape-sequence boundaries.
const MAX_QUOTED_REJECTED_LINE_CHARS: usize = 120;

/// Escape characters that could hide or misrender text to visible form and
/// truncate to a bounded length so provider body text cannot corrupt the
/// terminal or JSON payload. `escape_debug` passes printable characters
/// through unchanged and escapes control, bidi, zero-width and other
/// invisible characters; the visible Debug syntax characters (quote and
/// backslash) stay plain because diagnostics quote JSON bodies and paths.
/// Each character contributes its escape sequence as one whole unit, so
/// truncation never splits a sequence: when the next unit would exceed the
/// bound, the line backs off to the last complete escape and a truncation
/// marker.
fn quoted_line(line: &str) -> String {
    let mut escaped = String::with_capacity(MAX_QUOTED_REJECTED_LINE_CHARS);
    let mut len = 0;
    let mut truncated = false;
    for c in line.chars() {
        let unit: String = if matches!(c, '"' | '\'' | '\\') {
            c.to_string()
        } else {
            c.escape_debug().collect()
        };
        let unit_len = unit.chars().count();
        if len + unit_len > MAX_QUOTED_REJECTED_LINE_CHARS {
            truncated = true;
            break;
        }
        escaped.push_str(&unit);
        len += unit_len;
    }
    if truncated {
        format!("{escaped}...")
    } else {
        escaped
    }
}

/// Reject a malformed section and quote the rejected lines of the body that
/// was read from the provider for this call, so a stale edit is visible.
fn validate_with(body: &str, expected: Option<String>) -> Result<(), ForgeError> {
    let declaration = declarations(body);
    if declaration.trim() == "None." {
        return Ok(());
    }
    let offending: Vec<&str> = declaration
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("Declaration file:")
                && declared_rows(line).is_empty()
        })
        .collect();
    if offending.is_empty() {
        return Ok(());
    }
    let mut quoted: Vec<String> = offending
        .iter()
        .take(MAX_QUOTED_REJECTED_LINES)
        .map(|line| format!("  {}", quoted_line(line)))
        .collect();
    if offending.len() > MAX_QUOTED_REJECTED_LINES {
        quoted.push(format!(
            "  ... {} more rejected line(s) omitted",
            offending.len() - MAX_QUOTED_REJECTED_LINES
        ));
    }
    let quoted = quoted.join("\n");
    let mut detail = format!(
        "Rejected line(s) in the ## Test changes section of the PR body (edit the PR body, then rerun):\n{quoted}\nAccepted: an empty section or the standalone line `None.` declares no findings (neither covers an actual finding); otherwise only rows `- path | kind | reason` or `- allow <path> | <kind> | <reason>` (exact entries, no globs) with a reason of at least 12 characters. Example: `- tests/example.rs | assertion-change | The replacement covers this behavior.`"
    );
    if let Some(expected) = expected {
        detail.push_str(&format!(
            "\nDeclaration expected for this head (replace <reason>):\n{expected}"
        ));
    }
    Err(error(
        "test_changes_undeclared",
        format!(
            "invalid ## Test changes declaration; use - path | kind | reason with a reason of at least 12 characters\n{detail}"
        ),
        Some(detail),
    ))
}

fn declared_rows(declarations: &str) -> Vec<consolidation::Row<'_>> {
    declarations
        .lines()
        .filter_map(consolidation::Row::parse)
        .collect()
}

/// Declared rows that cover no finding are stale. A file-level `deleted-test`
/// row for a file whose removed tests are reported per test is the retired form.
fn row_warnings(inspection: &diff::Inspection, rows: &[consolidation::Row<'_>]) -> Vec<String> {
    let findings = &inspection.findings;
    let per_test = |path: &str| {
        findings
            .iter()
            .any(|f| f.path == path && f.kind.starts_with("deleted-test:"))
    };
    let (mut retired, mut stale) = (Vec::new(), Vec::new());
    for declaration in rows {
        let path = declaration.path;
        for kind in declaration.kinds() {
            if findings
                .iter()
                .chain(&inspection.optional)
                .any(|f| f.path == path && f.kind == kind)
            {
                continue;
            }
            let row = format!("- {path} | {kind}");
            if kind == "deleted-test" && per_test(path) {
                retired.push(row);
            } else {
                stale.push(row);
            }
        }
    }
    let mut notes = Vec::new();
    if !retired.is_empty() {
        notes.push(format!(
            "Retired file-level form: a file-level `deleted-test` row no longer covers removed tests in a file that still exists; declare one `deleted-test:<name>` row per removed test instead:\n{}",
            retired.join("\n")
        ));
    }
    if !stale.is_empty() {
        notes.push(format!(
            "Declared rows that match no finding (stale; fix the path/kind or remove them):\n{}",
            stale.join("\n")
        ));
    }
    notes
}

fn warn(warnings: &[String]) {
    for warning in warnings {
        eprintln!("warning: {warning}");
    }
}

pub(crate) fn declarations(body: &str) -> String {
    body_section(body, "## Test changes")
}

pub(crate) fn test_only_evidence(body: &str) -> Option<String> {
    let section = body_section(body, "## Test-only evidence");
    [
        "- Base command ",
        "- Added coverage command ",
        "- Mutation command ",
    ]
    .into_iter()
    .all(|prefix| {
        section.lines().any(|line| {
            line.trim()
                .strip_prefix(prefix)
                .and_then(|line| line.strip_prefix('`'))
                .and_then(|line| line.split_once('`'))
                .is_some_and(|(command, result)| {
                    !command.trim().is_empty() && !result.trim().is_empty()
                })
        })
    })
    .then_some(section)
}

/// The mark, its length and the text after it, for a line that can open or
/// close fenced code. Deeper indentation is code or belongs to a list item.
fn fence(line: &str) -> Option<(char, usize, &str)> {
    let text = line.trim_start_matches(' ');
    let mark = text.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let rest = text.trim_start_matches(mark);
    let size = text.len() - rest.len();
    (line.len() - text.len() < 4 && size >= 3).then_some((mark, size, rest))
}

/// Lines outside fenced code, with their offsets. Only the same mark closes a
/// fence, at least as long as the opening one and with nothing after it.
fn visible_lines(body: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    let mut open = None;
    body.split_inclusive('\n').filter_map(move |chunk| {
        let at = offset;
        offset += chunk.len();
        let line = chunk.trim_end_matches(['\r', '\n']);
        match (open, fence(line)) {
            (Some((mark, size)), run) => {
                if run.is_some_and(|(other, length, rest)| {
                    other == mark && length >= size && rest.trim().is_empty()
                }) {
                    open = None;
                }
                None
            }
            // A backtick later in the line makes it inline code.
            (None, Some((mark, size, rest))) if mark == '~' || !rest.contains('`') => {
                open = Some((mark, size));
                None
            }
            (None, _) => Some((at, line)),
        }
    })
}

fn body_section(body: &str, heading: &str) -> String {
    let mut active = false;
    let mut lines = Vec::new();
    for (_, line) in visible_lines(body) {
        if line.starts_with("## ") {
            active = line.trim() == heading;
        } else if active {
            lines.push(line);
        }
    }
    lines.join("\n")
}

//! Replace one live Markdown section using the same comparison as preview.
use super::{BackendRunner, ForgeError, ProviderContext, comparison, error, visible_lines};
use crate::cli::{GlobalFlags, PrEditArgs, PrReviewHandoffTestChangesArgs};
use nils_common::cli_contract::OutputFormat;

fn invalid(message: &str) -> ForgeError {
    error("test_changes_undeclared", message, Some(message.to_owned()))
}

pub(super) fn bounds(body: &str) -> Result<Option<std::ops::Range<usize>>, ForgeError> {
    let mut start = None;
    let mut end = None;
    for (offset, line) in visible_lines(body) {
        if line.trim_start().starts_with("Test changes:") {
            return Err(invalid(&format!(
                "Stray declaration line: {}",
                super::quoted_line(line)
            )));
        }
        if line.starts_with("## ") {
            if line.trim_end() == "## Test changes" {
                if start.is_some() {
                    return Err(invalid("Duplicate heading: ## Test changes"));
                }
                start = Some(offset);
            } else if start.is_some() && end.is_none() {
                end = Some(offset);
            }
        }
    }
    Ok(start.map(|at| at..end.unwrap_or(body.len())))
}

/// Replacing such a section would delete only one end of a comment.
fn cuts_comment(section: &str) -> bool {
    let (open, close) = ("<!--", "-->");
    let ends_first = section
        .find(close)
        .is_some_and(|at| section.find(open).is_none_or(|start| at < start));
    let stays_open = section
        .rfind(open)
        .is_some_and(|at| section.rfind(close).is_none_or(|end| end < at));
    ends_first || stays_open
}

pub(in crate::ops::pr_review_handoff) fn run<R: BackendRunner>(
    runner: &R,
    global: &GlobalFlags,
    ctx: &ProviderContext,
    args: &PrReviewHandoffTestChangesArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let reason = args
        .reason_file
        .as_ref()
        .map(std::fs::read_to_string)
        .transpose()
        .map_err(|_| invalid("Cannot read --reason-file as UTF-8"))?;
    let reason = reason.as_deref().map(str::trim);
    if reason.is_some_and(|text| text.chars().count() < 12 || text.contains(['\r', '\n'])) {
        return Err(invalid(
            "--reason-file must contain one reason of at least 12 characters",
        ));
    }
    let (subject, _, inspection) = comparison(runner, ctx, args.id, &args.expected_head)?;
    if args.write_body && reason.is_none() && !inspection.findings.is_empty() {
        return Err(invalid(
            "Supply --reason-file to explain the detected changes before writing",
        ));
    }
    let declaration =
        super::declaration_with_reason(&inspection.findings, reason.unwrap_or("<reason>"));
    if !args.write_body {
        return Ok(super::emit(declaration, format));
    }
    let mut body = subject.body;
    if let Some(range) = bounds(&body)? {
        if cuts_comment(&body[range.clone()]) {
            return Err(invalid(
                "An HTML comment starts or ends inside ## Test changes. Close it before the section",
            ));
        }
        let separator = if range.end == body.len() {
            "\n"
        } else {
            "\n\n"
        };
        body.replace_range(range, &format!("{declaration}{separator}"));
    } else {
        body = format!("{}\n\n{declaration}\n", body.trim_end());
    }
    if super::declarations(&body).trim() != super::declarations(&declaration).trim() {
        return Err(invalid(
            "Cannot place a live ## Test changes section in this body",
        ));
    }
    // Route through the same body, publication and dry-run checks as pr edit.
    crate::ops::pr_edit::run_with(
        runner,
        global,
        PrEditArgs {
            id: args.id,
            title: None,
            body: Some(body),
            body_file: None,
            base: None,
            add_labels: vec![],
            remove_labels: vec![],
            add_reviewers: vec![],
            private_terms: Default::default(),
            language: Default::default(),
        },
        format,
        crate::provider::git_remote_url,
    )
}

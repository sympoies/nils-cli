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

/// HTML blocks that end at a marker. Any other one ends at a blank line.
const HTML: [(&str, &str); 5] = [
    ("<!--", "-->"),
    ("<pre", "</pre>"),
    ("<script", "</script>"),
    ("<style", "</style>"),
    ("<textarea", "</textarea>"),
];

/// The line that makes a write unsafe. A heading inside an HTML block is not
/// live, and a tag inside the section can belong to an element around it.
fn html<'a>(body: &'a str, section: &std::ops::Range<usize>) -> Option<&'a str> {
    let mut block = None;
    for (offset, line) in visible_lines(body) {
        if offset >= section.end {
            break;
        }
        let text = line.trim().to_ascii_lowercase();
        let tag = text.starts_with('<');
        if offset >= section.start {
            let comment = text.starts_with("<!--") && text.ends_with("-->");
            if block.is_some() || (tag && !comment) {
                return block.map(|(opening, _)| opening).or(Some(line));
            }
        }
        if block.is_none() && tag {
            let end = HTML.iter().find(|(open, _)| text.starts_with(open));
            block = Some((line, end.map_or("", |(_, end)| *end)));
        }
        block = block.filter(|(_, end)| match *end {
            "" => !text.is_empty(),
            end => !text.contains(end),
        });
    }
    block.map(|(opening, _)| opening)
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
    let range = bounds(&body)?.unwrap_or_else(|| {
        body.truncate(body.trim_end().len());
        body.push_str("\n\n");
        body.len()..body.len()
    });
    if let Some(line) = html(&body, &range) {
        return Err(invalid(&format!(
            "Move ## Test changes out of the HTML that starts at: {}",
            super::quoted_line(line)
        )));
    }
    let separator = if range.end == body.len() {
        "\n"
    } else {
        "\n\n"
    };
    body.replace_range(range, &format!("{declaration}{separator}"));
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

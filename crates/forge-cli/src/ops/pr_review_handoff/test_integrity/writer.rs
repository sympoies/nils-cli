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

/// The first line whose HTML could make a write unsafe. HTML that starts a line
/// before the section can hide its heading, and a tag inside the section can
/// belong to an element around it. A body without either is safe to edit, so
/// this does not try to understand the HTML.
fn html<'a>(
    body: &'a str,
    section: &std::ops::Range<usize>,
    findings: &[super::diff::Finding],
) -> Option<&'a str> {
    visible_lines(body)
        .take_while(|(at, _)| *at < section.end)
        .find(|(at, line)| {
            let text = line.trim();
            let comment = text
                .strip_prefix("<!--")
                .and_then(|rest| rest.split_once("-->"))
                .is_some_and(|(_, rest)| rest.is_empty());
            if comment || !text.contains('<') {
                return false;
            }
            // The write puts the finding names back.
            text.starts_with('<')
                || *at >= section.start
                    && findings
                        .iter()
                        .fold(text.replace("<reason>", ""), |text, finding| {
                            text.replace(&finding.kind, "")
                        })
                        .contains('<')
        })
        .map(|(_, line)| line)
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
    if let Some(line) = html(&body, &range, &inspection.findings) {
        return Err(invalid(&format!(
            "Cannot edit ## Test changes safely next to this HTML: {}",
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

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn only_html_that_a_write_keeps_is_accepted() {
        let findings = [super::super::diff::Finding {
            path: "a.test.ts".into(),
            kind: "deleted-test:shows<b>".into(),
        }];
        let row = "- a.test.ts | deleted-test:shows<b> | ";
        for (before, section, refused) in [
            (
                "<!-- note -->\nText <b>bold</b>\n",
                "<!-- note -->\nNone.\n",
                None,
            ),
            ("", &*format!("{row}<reason>\n"), None),
            ("```html\n<div>\n```\n", "```html\n</div>\n```\n", None),
            (
                "",
                &*format!("{row}Use <i>\n"),
                Some(format!("{row}Use <i>")),
            ),
            (
                "",
                "None. <!-- note -->\n",
                Some("None. <!-- note -->".into()),
            ),
            (
                "<!-- a --> <div>\n",
                "None.\n",
                Some("<!-- a --> <div>".into()),
            ),
            ("  <div>\n\n", "None.\n", Some("  <div>".into())),
        ] {
            let body = format!("{before}## Test changes\n{section}## Test plan\n<div>\n");
            let range = bounds(&body).unwrap().unwrap();
            assert_eq!(html(&body, &range, &findings), refused.as_deref(), "{body}");
        }
    }
}

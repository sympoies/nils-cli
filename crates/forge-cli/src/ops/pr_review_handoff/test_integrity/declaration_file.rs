//! Read a declaration from the immutable reviewed head.
use super::{
    BackendRunner, ForgeError, ProviderContext, Subject, declarations, declared_rows, error,
    provenance, quoted_line,
};

pub(super) fn load<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    subject: &Subject,
) -> Result<Option<String>, ForgeError> {
    let section = declarations(&subject.body);
    let references: Vec<_> = section
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Declaration file:"))
        .collect();
    if references.is_empty() {
        return Ok(None);
    }
    let invalid = || {
        error(
            "test_changes_invalid_declaration_file",
            "invalid declaration file path",
            Some("Use one repository-relative file path without . or .. components.".into()),
        )
    };
    if references.len() != 1 {
        return Err(invalid());
    }
    let path = references[0].trim();
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(invalid());
    }
    let _scope =
        crate::identity::api_read_scope(&ctx.host, ctx.repo.as_deref().ok_or_else(invalid)?)?;
    let files = provenance::files(runner, ctx, number, subject, true)?;
    let file = files
        .iter()
        .find(|file| file.filename == path && file.status == "added")
        .ok_or_else(|| {
            error(
                "test_changes_invalid_declaration_file",
                "declaration file must be added in this PR",
                Some(format!(
                    "Path: {}\nA declaration file must be new in this PR; rows in an existing file were declared for earlier PRs and would revive.",
                    quoted_line(path)
                )),
            )
        })?;
    let bytes = provenance::residual::bytes(runner, ctx, path, &subject.head, Some(&file.sha))
        .map_err(|failure| {
            if failure.kind() == "test_changes_incomplete" {
                error(
                    "test_changes_declaration_file_unavailable",
                    "cannot read declaration file at the reviewed head",
                    Some(format!("Path: {}", quoted_line(path))),
                )
            } else {
                failure
            }
        })?;
    let contents = String::from_utf8(bytes).map_err(|_| {
        error(
            "test_changes_invalid_declaration_file",
            "declaration file is not UTF-8",
            Some(format!("Path: {}", quoted_line(path))),
        )
    })?;
    if let Some((line_number, line)) = contents
        .lines()
        .enumerate()
        .find(|(_, line)| !line.trim().is_empty() && declared_rows(line.trim()).is_empty())
    {
        return Err(error(
            "test_changes_invalid_declaration_file",
            "malformed declaration file row",
            Some(format!(
                "File {} line {}: {}",
                quoted_line(path),
                line_number + 1,
                quoted_line(line)
            )),
        ));
    }
    Ok(Some(contents))
}

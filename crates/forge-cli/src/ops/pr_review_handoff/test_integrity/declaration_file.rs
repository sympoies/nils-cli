//! Read a declaration from the immutable reviewed head.
use super::{
    BackendRunner, ForgeError, ProviderContext, Subject, declarations, declared_rows, error,
    provenance,
};

pub(super) fn load<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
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
    let bytes =
        provenance::residual::bytes(runner, ctx, path, &subject.head, None).map_err(|_| {
            error(
                "test_changes_declaration_file_unavailable",
                "cannot read declaration file at the reviewed head",
                Some(format!("Check that {path} is a committed regular file.")),
            )
        })?;
    let contents = String::from_utf8(bytes).map_err(|_| {
        error(
            "test_changes_invalid_declaration_file",
            "declaration file is not UTF-8",
            None,
        )
    })?;
    if contents
        .lines()
        .map(str::trim)
        .any(|line| !line.is_empty() && declared_rows(line).is_empty())
    {
        return Err(error(
            "test_changes_invalid_declaration_file",
            "malformed declaration file row",
            None,
        ));
    }
    Ok(Some(contents))
}

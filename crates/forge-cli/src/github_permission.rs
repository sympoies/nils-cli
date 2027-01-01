//! Typed error for GitHub fields the credential is not allowed to read.
//!
//! Only name a permission when GitHub documents it for this exact read.

use crate::cli::BINARY;
use crate::error::ForgeError;
use nils_common::cli_contract::schema_version_for;

/// `error.kind` for a field the credential cannot read.
pub(crate) const KIND: &str = "github_permission_denied";

// REST endpoint permissions are listed in forge-github-app-permissions-v1.md.
// A similarly named GraphQL field need not have the same requirements.
fn permission(field: &str) -> Option<&'static str> {
    match field {
        "check runs" => Some("checks: read"),
        "commit statuses" => Some("commit statuses: read"),
        "branch rules" => Some("metadata: read"),
        "workflow runs" => Some("actions: read"),
        _ => None,
    }
}

pub(crate) fn is_denied(detail: &str) -> bool {
    detail
        .to_ascii_lowercase()
        .contains("resource not accessible by integration")
}

/// The `(repository.pullRequest.mergeCommit)` style path GraphQL appends to the
/// refusal, when present.
fn denied_path(detail: &str) -> Option<&str> {
    let after = &detail[detail.to_ascii_lowercase().find("by integration")? + 14..];
    let inner = after.trim_start().strip_prefix('(')?;
    let path = &inner[..inner.find(')')?];
    (path.contains('.')
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_')))
    .then_some(path)
}

/// Permission error for `field`, which the credential cannot read.
pub(crate) fn denied(field: &str) -> ForgeError {
    let hint = match permission(field) {
        Some(grant) => format!("check the GitHub App's `{grant}` permission"),
        None => "the required GitHub App permission is unknown".to_string(),
    };
    ForgeError::validation(
        schema_version_for(BINARY, "error", 1),
        KIND,
        format!("the GitHub credential cannot read {field}; {hint}"),
        None,
    )
}

/// Convert a backend refusal into [`denied`]; any other error is returned as is.
/// `field` names the data read when the refusal carries no field path.
pub(crate) fn typed(error: ForgeError, field: &str) -> ForgeError {
    let ForgeError::BackendError {
        detail: Some(detail),
        ..
    } = &error
    else {
        return error;
    };
    if !is_denied(detail) {
        return error;
    }
    denied(denied_path(detail).unwrap_or(field))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn refused(detail: &str) -> ForgeError {
        ForgeError::backend_error("s", "gh exited with status 1", Some(detail.into()))
    }

    #[test]
    fn graphql_refusal_names_its_field_path() {
        let e = typed(
            refused(
                "GraphQL: Resource not accessible by integration (repository.pullRequest.mergeCommit)\n",
            ),
            "fallback",
        );
        assert_eq!(e.kind(), KIND);
        assert!(e.message().contains("repository.pullRequest.mergeCommit"));
    }

    #[test]
    fn rest_refusal_uses_the_caller_field() {
        let e = typed(
            refused("gh: Resource not accessible by integration (HTTP 403)"),
            "branch rules",
        );
        assert_eq!(e.kind(), KIND);
        assert!(e.message().contains("branch rules"));
    }

    #[test]
    fn other_errors_pass_through() {
        assert_eq!(typed(refused("boom"), "x").kind(), "backend_error");
    }
}

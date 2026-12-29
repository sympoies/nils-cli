//! Typed error for GitHub fields the credential is not allowed to read.
//!
//! A read-only App installation without `contents: read` is refused
//! ("Resource not accessible by integration") on private-repository fields such
//! as the merge commit, the status-check rollup and the branch protection rules
//! that define the required-check set. That is a configuration problem, not a
//! transient backend failure, and a verdict must never be inferred from the
//! data it hides. Callers convert the refusal with [`typed`] so it reaches the
//! user as `github_permission_denied` naming the field and the permission.

use crate::cli::BINARY;
use crate::error::ForgeError;
use nils_common::cli_contract::schema_version_for;

/// `error.kind` for a field the credential cannot read.
pub(crate) const KIND: &str = "github_permission_denied";

const PERMISSION_HINT: &str = "grant the GitHub App the `contents: read` permission (needed on private repositories) or use a credential that has it";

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
    (!path.is_empty() && !path.starts_with("HTTP")).then_some(path)
}

/// Permission error for `field`, which the credential cannot read.
pub(crate) fn denied(field: &str, detail: Option<String>) -> ForgeError {
    ForgeError::validation(
        schema_version_for(BINARY, "error", 1),
        KIND,
        format!("the GitHub credential cannot read {field}; {PERMISSION_HINT}"),
        detail,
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
    let field = denied_path(detail).unwrap_or(field).to_string();
    let detail = detail.trim().to_string();
    denied(&field, Some(detail))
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

//! Identity operation of a `gh api graphql` call, taken from its document.
//!
//! `gh` sends every GraphQL document as an HTTP POST, so the HTTP method says
//! nothing about whether the call reads or writes. The document does: a query is
//! an `api_read`, an ordinary mutation is an `api_write`.
use nils_common::forge_identity::Operation;

pub(super) fn document_operation(document: &str) -> Option<Operation> {
    // Field names are literal GraphQL identifiers, even behind aliases or in fragments.
    // Only the typed replacement may submit a protection mutation.
    if [
        "updateBranchProtectionRule",
        "updateRepositoryRuleset",
        "createBranchProtectionRule",
        "deleteBranchProtectionRule",
        "createRepositoryRuleset",
        "deleteRepositoryRuleset",
    ]
    .iter()
    .any(|field| document.contains(field))
    {
        return None;
    }
    match leading_keyword(document) {
        Some("mutation") => Some(Operation::ApiWrite),
        Some("query") | Some("{") => Some(Operation::ApiRead),
        _ => None,
    }
}

/// First token of the document after whitespace and `#` comments.
fn leading_keyword(document: &str) -> Option<&str> {
    let mut rest = document;
    loop {
        rest = rest.trim_start();
        match rest.strip_prefix('#') {
            Some(comment) => rest = comment.split_once('\n').map_or("", |(_, after)| after),
            None => break,
        }
    }
    if rest.starts_with('{') {
        return Some("{");
    }
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

#[cfg(test)]
mod tests {
    use super::super::{Target, api_request};
    use crate::backend::{BackendCall, BackendProgram};
    use nils_common::forge_identity::Operation;
    use pretty_assertions::assert_eq;

    fn operation_of(call: &BackendCall) -> Option<Operation> {
        let target = Target::new("github.com", "acme/widgets").unwrap();
        api_request::user_operation(call, &target, Operation::ApiWrite)
    }

    fn gh(args: &[&str]) -> BackendCall {
        BackendCall::new(BackendProgram::Gh, args.iter().copied())
    }

    fn graphql(document: &str) -> BackendCall {
        gh(&["api", "graphql", "-f", &format!("query={document}")])
    }

    #[test]
    fn a_graphql_query_is_an_api_read() {
        for document in [
            "query Q($n:Int!){repository{id}}",
            "  query{viewer{login}}",
            "{viewer{login}}",
            "# note\nquery Q{viewer{login}}",
        ] {
            assert_eq!(
                operation_of(&graphql(document)),
                Some(Operation::ApiRead),
                "{document}"
            );
        }
    }

    #[test]
    fn a_graphql_mutation_is_an_api_write() {
        for document in [
            "mutation M($id:ID!){enqueuePullRequest(input:{pullRequestId:$id}){clientMutationId}}",
            "\n  mutation{resolveReviewThread(input:{threadId:\"x\"}){clientMutationId}}",
            "# query\nmutation M{x}",
        ] {
            assert_eq!(
                operation_of(&graphql(document)),
                Some(Operation::ApiWrite),
                "{document}"
            );
        }
    }

    #[test]
    fn unclassified_calls_never_inherit_protection_scope() {
        let target = Target::new("github.com", "acme/widgets").unwrap();
        for call in [
            gh(&["api", "repos/acme/widgets/issues", "-X", "POST"]),
            gh(&["api", "graphql", "--input", "plan"]),
            graphql("mutation M { resolveReviewThread(input:$input){clientMutationId} }"),
            gh(&["unknown"]),
        ] {
            assert_eq!(
                api_request::user_operation(&call, &target, Operation::ProtectionWrite),
                None
            );
        }
    }

    #[test]
    fn rest_keeps_scope_and_unclassified_graphql_is_denied() {
        assert_eq!(
            operation_of(&gh(&["api", "repos/acme/widgets"])),
            Some(Operation::ApiWrite)
        );
        assert_eq!(operation_of(&gh(&["api", "graphql"])), None);
        assert_eq!(operation_of(&graphql("subscription S{x}")), None);
        assert_eq!(operation_of(&graphql("")), None);
    }
}

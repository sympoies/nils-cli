//! Identity operation of a `gh api graphql` call, taken from its document.
//!
//! `gh` sends every GraphQL document as an HTTP POST, so the HTTP method says
//! nothing about whether the call reads or writes. The document does: a query is
//! an `api_read`, a mutation is an `api_write`.
use crate::backend::{BackendCall, BackendProgram};
use nils_common::forge_identity::Operation;

/// The operation a GraphQL document performs, or `None` when the call is not a
/// `gh api graphql` call with a `query=` document this classifier recognises. A
/// call it cannot classify keeps the operation of its surrounding scope.
pub(super) fn operation_of(call: &BackendCall) -> Option<Operation> {
    if call.program != BackendProgram::Gh {
        return None;
    }
    let args: Vec<_> = call.argv.iter().filter_map(|arg| arg.to_str()).collect();
    if args.get(..2) != Some(&["api", "graphql"]) {
        return None;
    }
    let document = args.iter().find_map(|arg| arg.strip_prefix("query="))?;
    document_operation(document)
}

pub(super) fn document_operation(document: &str) -> Option<Operation> {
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
    use super::*;
    use pretty_assertions::assert_eq;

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
    fn other_calls_keep_the_scope_operation() {
        assert_eq!(operation_of(&gh(&["api", "repos/acme/widgets"])), None);
        assert_eq!(operation_of(&gh(&["api", "graphql"])), None);
        assert_eq!(operation_of(&graphql("subscription S{x}")), None);
        assert_eq!(operation_of(&graphql("")), None);
    }
}

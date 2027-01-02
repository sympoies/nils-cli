//! Fail closed for App credentials, even inside a command classified as a read.
use super::{BackendCall, Operation, Target, graphql_operation};

pub(super) fn classify(call: &BackendCall, target: &Target) -> Operation {
    let Some(args) = call
        .argv
        .iter()
        .map(|s| s.to_str())
        .collect::<Option<Vec<_>>>()
    else {
        return Operation::ApiWrite;
    };
    match args.as_slice() {
        ["api", rest @ ..] => api(target, rest).unwrap_or(Operation::ApiWrite),
        // auth_status::build_call pins the host. No other options (including --show-token).
        ["auth", "status", "--hostname", host] if *host == target.host => Operation::ApiRead,
        ["auth", "status"]
        | ["pr", "view" | "checks" | "list" | "diff" | "status", ..]
        | ["issue" | "repo", "view" | "list", ..]
        | ["label", "list", ..]
        | ["search", "issues" | "prs" | "repos", ..] => Operation::ApiRead,
        _ => Operation::ApiWrite,
    }
}

fn api(target: &Target, args: &[&str]) -> Option<Operation> {
    let request = super::api_request::parse(target, args)?;
    let (endpoint, method) = (request.endpoint, request.method);
    if endpoint == "graphql" {
        if request.input || method != "POST" {
            return None;
        }
        return graphql_operation::document_operation(request.query?);
    }
    if matches!(method, "GET" | "HEAD") {
        return Some(Operation::ApiRead);
    }
    if method != "POST" || crate::write_queue::replaying() {
        return None;
    }
    let path = endpoint.strip_prefix("repos/")?;
    let (repo, suffix) = path.rsplit_once("/issues/")?;
    let number = suffix.strip_suffix("/comments")?;
    (repo.eq_ignore_ascii_case(&target.repo)
        && number.bytes().all(|b| b.is_ascii_digit())
        && number.parse::<u64>().is_ok_and(|n| n > 0))
    .then_some(Operation::CommentWrite)
}

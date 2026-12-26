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
    let mut method = None;
    let mut endpoint = None;
    let mut body = false;
    let mut query = None;
    let mut input = false;
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        match arg {
            "-X" | "--method" if method.is_none() => method = Some(args.next()?),
            "--hostname" if args.next()? == target.host => {}
            "--jq" | "-q" | "--header" | "-H" => {
                args.next()?;
            }
            "--paginate" | "--slurp" | "--include" | "-i" | "--silent" => {}
            "-f" | "-F" | "--raw-field" | "--field" => {
                body = true;
                let (name, value) = args.next()?.split_once('=')?;
                if name == "query" && query.replace(value).is_some() {
                    return None;
                }
            }
            "--input" if !input => {
                args.next()?;
                input = true;
                body = true;
            }
            _ if !arg.starts_with('-') && !arg.is_empty() && endpoint.is_none() => {
                endpoint = Some(arg)
            }
            _ => return None,
        }
    }
    let endpoint = endpoint?;
    let method = method.unwrap_or(if body { "POST" } else { "GET" });
    if endpoint == "graphql" {
        if input || method != "POST" {
            return None;
        }
        return graphql_operation::document_operation(query?);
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

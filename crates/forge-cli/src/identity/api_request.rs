//! Parse the API argument forms emitted by the GitHub backend, including replay.
use super::{BackendCall, Operation, Target, graphql_operation, protection};

pub(super) struct Request<'a> {
    pub endpoint: &'a str,
    pub method: &'a str,
    pub query: Option<&'a str>,
    pub input: bool,
}

pub(super) fn parse<'a>(target: &Target, args: &[&'a str]) -> Option<Request<'a>> {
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
    Some(Request {
        endpoint,
        method,
        query,
        input,
    })
}

/// A stored job carries arguments, never the pin established by a fresh read.
/// No raw request can substitute for a guarded replacement.
pub(super) fn user_operation(
    call: &BackendCall,
    target: &Target,
    scope: Operation,
) -> Option<Operation> {
    if call.argv.first()? != "api" {
        return (scope != Operation::ProtectionWrite).then_some(scope);
    }
    let args = call.argv[1..]
        .iter()
        .map(|s| s.to_str())
        .collect::<Option<Vec<_>>>()?;
    let request = parse(target, &args)?;
    if scope == Operation::ProtectionWrite {
        return protection::is_replacement(call, target, &args).then_some(scope);
    }
    let path = request
        .endpoint
        .split(['?', '#'])
        .next()?
        .trim_start_matches('/');
    if path.eq_ignore_ascii_case("graphql") {
        if request.endpoint != "graphql" || request.method != "POST" || request.input {
            return None;
        }
        return graphql_operation::document_operation(request.query?);
    }
    if matches!(request.method, "GET" | "HEAD") {
        return Some(scope);
    }
    if scope != Operation::ApiWrite
        || !matches!(request.method, "POST" | "PUT" | "PATCH" | "DELETE")
    {
        return None;
    }
    // Repository writers emit canonical route names. Never interpret an
    // ambiguous resource as an ordinary write during replay.
    let parts: Vec<_> = path.split('/').collect();
    if parts.iter().any(|part| matches!(*part, "." | ".." | "")) {
        return None;
    }
    let resource = match parts.as_slice() {
        [root, _, _, resource, ..] if root.eq_ignore_ascii_case("repos") => *resource,
        [root, _, resource, ..]
            if root.eq_ignore_ascii_case("repositories") || root.eq_ignore_ascii_case("orgs") =>
        {
            *resource
        }
        [root, ..] => *root,
        [] => return None,
    };
    if resource.contains('%')
        || resource.eq_ignore_ascii_case("rulesets")
        || resource.eq_ignore_ascii_case("branches")
    {
        return None;
    }
    Some(Operation::ApiWrite)
}
